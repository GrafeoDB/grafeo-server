//! Grafeo Server entry point.
//!
//! Supports multiple transport modes depending on compiled features:
//! - `http`  — REST API on the configured port (default 7474)
//! - `gwp`   — GQL Wire Protocol (gRPC) on the GWP port (default 7688)
//! - `bolt`  — BoltR (Bolt v5.x) on the Bolt port (default 7687)
//! - any combination — HTTP as primary, GWP/BoltR spawned alongside

use grafeo_server::config::Config;

#[cfg(feature = "http")]
use grafeo_service::types::EnabledFeatures;
use grafeo_service::{ServiceConfig, ServiceState};
use tracing_subscriber::EnvFilter;

fn main() {
    let config = Config::parse();
    let shutdown_timeout = config.shutdown_timeout;
    let runtime = tokio::runtime::Runtime::new().expect("failed to start the async runtime");
    let code = runtime.block_on(run(config));
    // A query still running holds its database open: the stop waits for it until
    // the shutdown timeout, then a second for the databases to persist, and no
    // longer (docker kills at 10 s).
    runtime
        .shutdown_timeout(stop_time_left(shutdown_timeout).max(std::time::Duration::from_secs(1)));
    std::process::exit(code);
}

/// Runs the server until it stops; the exit code.
async fn run(config: Config) -> i32 {
    // RUST_LOG takes the place of --log-level when set; a bad --log-level is refused
    // here, since the logger it would build drops every line, the error too.
    let env_filter = match EnvFilter::try_from_default_env() {
        Ok(filter) => filter,
        Err(_) => log_filter(&config.log_level).unwrap_or_else(|e| {
            eprintln!("error: invalid --log-level '{}': {e}", config.log_level);
            std::process::exit(2);
        }),
    };

    if config.log_format.eq_ignore_ascii_case("json") {
        tracing_subscriber::fmt()
            .with_env_filter(env_filter)
            .json()
            .init();
    } else {
        use std::io::IsTerminal;
        tracing_subscriber::fmt()
            .with_env_filter(env_filter)
            .with_ansi(std::io::stdout().is_terminal())
            .init();
    }

    // A build without TLS would otherwise serve plain HTTP to an operator who
    // asked for HTTPS.
    #[cfg(not(feature = "tls"))]
    if config.tls_cert.is_some() || config.tls_key.is_some() {
        tracing::error!(
            "--tls-cert and --tls-key need a build with the `tls` feature (the `full` image); \
             this build serves only plain connections, so it does not start"
        );
        std::process::exit(2);
    }

    // Before any database opens, so a refused start leaves the data directory as it was.
    if let Err(msg) = config
        .check_exposure(config.has_credentials())
        .and_then(|()| config.check_cors_origins())
    {
        tracing::error!("{msg}");
        std::process::exit(2);
    }

    #[cfg(feature = "replication")]
    let replication_mode = {
        use grafeo_service::replication::ReplicationMode;
        match config.replication_mode.as_str() {
            "primary" => ReplicationMode::Primary,
            "replica" => {
                let url = config.primary_url.clone().unwrap_or_else(|| {
                    tracing::warn!("--replication-mode=replica requires --primary-url; defaulting to http://localhost:7474");
                    "http://localhost:7474".to_string()
                });
                ReplicationMode::Replica { primary_url: url }
            }
            _ => ReplicationMode::Standalone,
        }
    };

    let service_config = ServiceConfig {
        data_dir: config.data_dir.clone(),
        read_only: config.read_only,
        allow_external_access: config.allow_external_access,
        session_ttl: config.session_ttl,
        query_timeout: config.query_timeout,
        rate_limit: config.rate_limit,
        rate_limit_window: config.rate_limit_window,
        #[cfg(feature = "auth")]
        auth_token: config.auth_token.clone(),
        #[cfg(feature = "auth")]
        auth_user: config.auth_user.clone(),
        #[cfg(feature = "auth")]
        auth_password: config.auth_password.clone(),
        #[cfg(feature = "auth")]
        token_store_path: config.token_store_path.clone(),
        #[cfg(feature = "replication")]
        replication_mode,
        backup_dir: config.backup_dir.clone(),
        backup_retention: config.backup_retention,
        audit: config.audit.then(|| grafeo_service::audit::AuditConfig {
            log_file: config.audit_log_file.as_ref().map(std::path::PathBuf::from),
            max_size_bytes: config.audit_max_size_mb * 1024 * 1024,
            keep: config.audit_keep,
            data_changes: config.audit_data_changes,
        }),
    };

    let service = match ServiceState::try_new(&service_config) {
        Ok(service) => service,
        Err(e) => {
            tracing::error!("{e}");
            std::process::exit(2);
        }
    };

    if config.read_only && config.data_dir.is_none() {
        tracing::warn!("Read-only mode has no effect without --data-dir");
    }
    // check_exposure passed, so a host that is not loopback has credentials or this flag
    if config.allow_unauthenticated
        && !config.has_credentials()
        && config.host_ip().is_ok_and(|ip| !ip.is_loopback())
    {
        tracing::warn!(
            host = %config.host,
            "Listening without credentials (--allow-unauthenticated): anyone who can reach this \
             address can read and change every database"
        );
    }

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        persistent = config.data_dir.is_some(),
        read_only = config.read_only,
        audit = config.audit,
        "Grafeo Server starting",
    );

    // Open transactions roll back as soon as a stop is asked for: no client can
    // commit them once the listener closes. One with a request running goes
    // when that request ends.
    #[cfg(feature = "http")]
    {
        let open = service.clone();
        tokio::spawn(async move {
            stop_requested().await;
            close_sessions(&open);
        });
    }

    // Spawn session + rate-limiter cleanup task
    let cleanup_state = service.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            let removed = cleanup_state.cleanup_expired_sessions();
            if removed > 0 {
                tracing::info!(removed, "Cleaned up expired sessions");
            }
            cleanup_state.cleanup_rate_limits();
        }
    });

    // Spawn replication background task (no-op unless in Replica mode)
    #[cfg(feature = "replication")]
    grafeo_http::replication_task::start(service.clone());

    // -----------------------------------------------------------------
    // Standalone mode: GWP and/or BoltR only (no HTTP)
    // -----------------------------------------------------------------
    #[cfg(all(any(feature = "gwp", feature = "bolt"), not(feature = "http")))]
    {
        let host = config
            .host_ip()
            .unwrap_or(std::net::Ipv4Addr::LOCALHOST.into());

        #[cfg(feature = "gwp")]
        let gwp_handle = {
            let gwp_state = service.clone();
            let gwp_addr = std::net::SocketAddr::new(host, config.gwp_port);
            let mut gwp_options = build_gwp_options(&config, &service);
            gwp_options.shutdown = Some(Box::pin(stop_requested()));
            tokio::spawn(async move {
                let backend = grafeo_gwp::GrafeoBackend::new(gwp_state);
                tracing::info!(%gwp_addr, "GWP (gRPC) server ready (standalone)");
                if let Err(e) = grafeo_gwp::serve(backend, gwp_addr, gwp_options).await {
                    listener_failed("GWP", gwp_addr, &*e);
                }
            })
        };

        #[cfg(feature = "bolt")]
        let bolt_handle = {
            let bolt_state = service.clone();
            let bolt_addr = std::net::SocketAddr::new(host, config.bolt_port);
            let mut bolt_options = build_bolt_options(&config, &service);
            bolt_options.shutdown = Some(Box::pin(stop_requested()));
            tokio::spawn(async move {
                let backend =
                    grafeo_boltr::GrafeoBackend::new(bolt_state).with_advertise_addr(bolt_addr);
                tracing::info!(%bolt_addr, "BoltR server ready (standalone)");
                if let Err(e) = grafeo_boltr::serve(backend, bolt_addr, bolt_options).await {
                    listener_failed("Bolt", bolt_addr, &*e);
                }
            })
        };

        // Wait for shutdown signal, then await handles
        stop_requested().await;
        tracing::info!("Shutdown signal received");

        #[cfg(feature = "gwp")]
        join_listener("GWP", gwp_handle, config.shutdown_timeout).await;
        #[cfg(feature = "bolt")]
        join_listener("Bolt", bolt_handle, config.shutdown_timeout).await;

        shutdown_audit(&service);
        tracing::info!("Grafeo Server shut down");
        exit_code()
    }

    // -----------------------------------------------------------------
    // HTTP mode (optionally with GWP and/or BoltR alongside)
    // -----------------------------------------------------------------
    #[cfg(feature = "http")]
    {
        let addr = std::net::SocketAddr::new(
            config
                .host_ip()
                .unwrap_or(std::net::Ipv4Addr::LOCALHOST.into()),
            config.port,
        );

        let features = detect_features();

        // Parse trusted proxy IPs for X-Forwarded-For validation
        let trusted_proxies: Vec<std::net::IpAddr> = config
            .trusted_proxies
            .iter()
            .filter_map(|s| {
                s.parse::<std::net::IpAddr>()
                    .map_err(
                        |e| tracing::warn!(proxy = %s, "ignoring invalid trusted proxy IP: {e}"),
                    )
                    .ok()
            })
            .collect();

        // Host names the cross-site check trusts for `Sec-Fetch-Site:
        // same-origin`: loopback and `--host` by default, plus --trusted-hosts.
        let mut trusted_hosts = grafeo_http::state::default_trusted_hosts();
        trusted_hosts.push(config.host.clone());
        trusted_hosts.extend(config.trusted_hosts.iter().cloned());
        #[cfg(feature = "tls")]
        let scheme = if config.tls_enabled() {
            "https"
        } else {
            "http"
        };
        #[cfg(not(feature = "tls"))]
        let scheme = "http";

        let app_state = grafeo_http::AppState::with_config(
            service.clone(),
            config.cors_origins.clone(),
            features,
            trusted_proxies,
            config.max_body_size,
            config.max_batch_size,
        )
        .with_trusted_hosts(trusted_hosts, scheme);
        #[cfg(feature = "auth")]
        let app_state = app_state.with_public_metrics(config.public_metrics);

        #[cfg_attr(not(feature = "studio"), allow(unused_mut))]
        let mut app = grafeo_http::router(app_state.clone());

        // Merge Studio UI routes if enabled. Studio is composed OUTSIDE
        // grafeo_http::router(), so it does not inherit the API's middleware.
        // The cross-site layer is re-applied, so a server without credentials
        // serves the Studio only on its trusted host names as it does the API.
        // When the auth feature is on, wrap_with_auth re-applies auth here on
        // a server with a Basic login, and attaches a wrapper that sets
        // WWW-Authenticate: Basic on 401 responses so browsers show a native
        // credential prompt. A token-only server serves the Studio's files
        // without a token: the Studio asks for it before it calls the API.
        #[cfg(feature = "studio")]
        {
            let studio = grafeo_http::middleware::cross_site::wrap_with_cross_site(
                grafeo_studio::router(),
                app_state.clone(),
            );
            #[cfg(feature = "auth")]
            let studio =
                grafeo_http::middleware::studio_auth::wrap_with_auth(studio, app_state.clone());
            app = studio.merge(app);
        }

        let listener = match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => listener,
            Err(e) => {
                tracing::error!(
                    "cannot listen on {addr}: {e}; is another server using port {}? Pick another with --port",
                    addr.port()
                );
                return 1;
            }
        };
        // The address bound, so the ready line names the port `--port 0` got.
        let addr = listener.local_addr().unwrap_or(addr);

        // Before GWP and Bolt start, which read the same certificate.
        #[cfg(feature = "tls")]
        let tls_config = match config
            .tls_enabled()
            .then(|| {
                grafeo_http::tls::load_rustls_config(
                    config.tls_cert.as_deref().unwrap_or_default(),
                    config.tls_key.as_deref().unwrap_or_default(),
                )
            })
            .transpose()
        {
            Ok(tls_config) => tls_config,
            Err(e) => {
                tracing::error!("{e}");
                return 1;
            }
        };

        // GWP alongside HTTP, when asked for with --gwp
        #[cfg(feature = "gwp")]
        let gwp_handle = config.serves_gwp().then(|| {
            let gwp_state = service.clone();
            let mut gwp_options = build_gwp_options(&config, &service);
            let gwp_addr = std::net::SocketAddr::new(addr.ip(), config.gwp_port);
            gwp_options.shutdown = Some(Box::pin(stop_requested()));
            tokio::spawn(async move {
                let backend = grafeo_gwp::GrafeoBackend::new(gwp_state);
                tracing::info!(%gwp_addr, "GWP (gRPC) server ready");
                if let Err(e) = grafeo_gwp::serve(backend, gwp_addr, gwp_options).await {
                    listener_failed("GWP", gwp_addr, &*e);
                }
            })
        });

        // BoltR alongside HTTP, when asked for with --bolt
        #[cfg(feature = "bolt")]
        let bolt_handle = config.serves_bolt().then(|| {
            let bolt_state = service.clone();
            let mut bolt_options = build_bolt_options(&config, &service);
            let bolt_addr = std::net::SocketAddr::new(addr.ip(), config.bolt_port);
            bolt_options.shutdown = Some(Box::pin(stop_requested()));
            tokio::spawn(async move {
                let backend =
                    grafeo_boltr::GrafeoBackend::new(bolt_state).with_advertise_addr(bolt_addr);
                tracing::info!(%bolt_addr, "BoltR server ready");
                if let Err(e) = grafeo_boltr::serve(backend, bolt_addr, bolt_options).await {
                    listener_failed("Bolt", bolt_addr, &*e);
                }
            })
        });

        log_ready(&config, addr, scheme);

        #[cfg(feature = "tls")]
        let server = async move {
            match tls_config {
                Some(tls_config) => {
                    grafeo_http::tls::serve_tls(listener, tls_config, app, shutdown_signal()).await;
                }
                None => grafeo_http::serve(listener, app, shutdown_signal()).await,
            }
        };
        #[cfg(not(feature = "tls"))]
        let server = grafeo_http::serve(listener, app, shutdown_signal());
        within_shutdown_timeout(server, config.shutdown_timeout).await;

        #[cfg(feature = "gwp")]
        if let Some(handle) = gwp_handle {
            join_listener("GWP", handle, config.shutdown_timeout).await;
        }
        #[cfg(feature = "bolt")]
        if let Some(handle) = bolt_handle {
            join_listener("Bolt", handle, config.shutdown_timeout).await;
        }

        shutdown_audit(&service);
        tracing::info!("Grafeo Server shut down");
        exit_code()
    }

    // If no transport is enabled, just warn and exit
    #[cfg(not(any(feature = "http", feature = "gwp", feature = "bolt")))]
    {
        tracing::error!("No transport features enabled. Enable 'http', 'gwp', and/or 'bolt'.");
        1
    }
}

/// The `--log-level` filter. A bare word must be a level: the filter reads any
/// other word as a module name, which turns every line off.
fn log_filter(level: &str) -> Result<EnvFilter, String> {
    const LEVELS: [&str; 6] = ["off", "error", "warn", "info", "debug", "trace"];
    let bare = !level.contains(['=', ',', ':']);
    if bare && !LEVELS.iter().any(|l| l.eq_ignore_ascii_case(level.trim())) {
        return Err(format!(
            "expected one of {} or a filter such as info,grafeo_http=debug",
            LEVELS.join(", ")
        ));
    }
    EnvFilter::try_new(level).map_err(|e| e.to_string())
}

/// Detects compiled feature flags at build time.
///
/// This function runs in the binary crate which has all feature flags,
/// so `cfg!()` checks work correctly. The result is passed to transport
/// crates that need to report enabled features (e.g. health endpoint).
#[cfg(feature = "http")]
fn detect_features() -> EnabledFeatures {
    let mut languages = Vec::new();
    if cfg!(feature = "gql") {
        languages.push("gql".to_string());
    }
    if cfg!(feature = "cypher") {
        languages.push("cypher".to_string());
    }
    if cfg!(feature = "sparql") {
        languages.push("sparql".to_string());
    }
    if cfg!(feature = "gremlin") {
        languages.push("gremlin".to_string());
    }
    if cfg!(feature = "graphql") {
        languages.push("graphql".to_string());
    }
    if cfg!(feature = "sql-pgq") {
        languages.push("sql-pgq".to_string());
    }

    let mut engine = Vec::new();
    if cfg!(feature = "parallel") {
        engine.push("parallel".to_string());
    }
    if cfg!(feature = "wal") {
        engine.push("wal".to_string());
    }
    if cfg!(feature = "spill") {
        engine.push("spill".to_string());
    }
    if cfg!(feature = "mmap") {
        engine.push("mmap".to_string());
    }
    if cfg!(feature = "grafeo-file") {
        engine.push("grafeo-file".to_string());
    }
    if cfg!(feature = "rdf") {
        engine.push("rdf".to_string());
    }
    if cfg!(feature = "vector-index") {
        engine.push("vector-index".to_string());
    }
    if cfg!(feature = "text-index") {
        engine.push("text-index".to_string());
    }
    if cfg!(feature = "hybrid-search") {
        engine.push("hybrid-search".to_string());
    }
    if cfg!(feature = "cdc") {
        engine.push("cdc".to_string());
    }
    if cfg!(feature = "embed") {
        engine.push("embed".to_string());
    }
    if cfg!(feature = "temporal") {
        engine.push("temporal".to_string());
    }
    if cfg!(feature = "metrics") {
        engine.push("metrics".to_string());
    }
    if cfg!(feature = "jsonl-import") {
        engine.push("jsonl-import".to_string());
    }
    if cfg!(feature = "parquet-import") {
        engine.push("parquet-import".to_string());
    }
    if cfg!(feature = "shacl") {
        engine.push("shacl".to_string());
    }
    if cfg!(feature = "ring-index") {
        engine.push("ring-index".to_string());
    }
    if cfg!(feature = "arrow-export") {
        engine.push("arrow-export".to_string());
    }
    if cfg!(feature = "spatial") {
        engine.push("spatial".to_string());
    }

    let mut server = Vec::new();
    if cfg!(feature = "auth") {
        server.push("auth".to_string());
    }
    if cfg!(feature = "tls") {
        server.push("tls".to_string());
    }
    if cfg!(feature = "owl-schema") {
        server.push("owl-schema".to_string());
    }
    if cfg!(feature = "rdfs-schema") {
        server.push("rdfs-schema".to_string());
    }
    if cfg!(feature = "json-schema") {
        server.push("json-schema".to_string());
    }
    if cfg!(feature = "gwp") {
        server.push("gwp".to_string());
    }
    if cfg!(feature = "bolt") {
        server.push("bolt".to_string());
    }

    EnabledFeatures {
        languages,
        engine,
        server,
    }
}

/// Builds GWP server options from CLI config and service state.
#[cfg(feature = "gwp")]
fn build_gwp_options(config: &Config, service: &ServiceState) -> grafeo_gwp::GwpOptions {
    grafeo_gwp::GwpOptions {
        idle_timeout: Some(std::time::Duration::from_secs(config.session_ttl)),
        max_sessions: if config.gwp_max_sessions > 0 {
            Some(config.gwp_max_sessions)
        } else {
            None
        },
        #[cfg(feature = "tls")]
        tls_cert: config.tls_cert.clone(),
        #[cfg(feature = "tls")]
        tls_key: config.tls_key.clone(),
        #[cfg(feature = "auth")]
        auth_provider: service.auth().map(std::sync::Arc::clone),
        audit: service.audit().map(std::sync::Arc::clone),
        shutdown: None,
    }
}

/// Builds BoltR server options from CLI config and service state.
#[cfg(feature = "bolt")]
fn build_bolt_options(config: &Config, service: &ServiceState) -> grafeo_boltr::BoltrOptions {
    grafeo_boltr::BoltrOptions {
        idle_timeout: Some(std::time::Duration::from_secs(config.session_ttl)),
        max_sessions: if config.bolt_max_sessions > 0 {
            Some(config.bolt_max_sessions)
        } else {
            None
        },
        max_message_size: (config.bolt_max_message_size > 0)
            .then_some(config.bolt_max_message_size),
        max_unauthenticated_message_size: (config.bolt_max_unauthenticated_message_size > 0)
            .then_some(config.bolt_max_unauthenticated_message_size),
        handshake_timeout: Some(std::time::Duration::from_secs(
            config.bolt_handshake_timeout,
        )),
        #[cfg(feature = "tls")]
        tls_cert: config.tls_cert.clone(),
        #[cfg(feature = "tls")]
        tls_key: config.tls_key.clone(),
        #[cfg(feature = "auth")]
        auth_provider: service.auth().map(std::sync::Arc::clone),
        audit: service.audit().map(std::sync::Arc::clone),
        shutdown: None,
    }
}

/// Flushes and stops the audit log writer, so a graceful shutdown does not
/// abandon queued audit events.
#[cfg(any(feature = "http", feature = "gwp", feature = "bolt"))]
fn shutdown_audit(service: &ServiceState) {
    if let Some(audit) = service.audit() {
        audit.shutdown();
    }
}

/// Set when a listener fails: the others stop as on a signal, and the process exits 1.
#[cfg(any(feature = "http", feature = "gwp", feature = "bolt"))]
static LISTENER_FAILED: std::sync::LazyLock<tokio::sync::watch::Sender<bool>> =
    std::sync::LazyLock::new(|| tokio::sync::watch::Sender::new(false));

/// Logs why a GWP or Bolt listener stopped, with every cause (tonic's own
/// text is only "transport error"), and stops the server.
#[cfg(any(feature = "gwp", feature = "bolt"))]
fn listener_failed(name: &str, addr: std::net::SocketAddr, e: &dyn std::error::Error) {
    let mut reason = e.to_string();
    let mut source = e.source();
    while let Some(cause) = source {
        reason.push_str(": ");
        reason.push_str(&cause.to_string());
        source = cause.source();
    }
    tracing::error!("{name} listener on {addr} failed: {reason}; stopping the server");
    LISTENER_FAILED.send_replace(true);
}

/// 1 after a shutdown that a failed listener started, so a supervisor sees it.
#[cfg(any(feature = "http", feature = "gwp", feature = "bolt"))]
fn exit_code() -> i32 {
    i32::from(*LISTENER_FAILED.borrow())
}

/// When a stop was first asked for: the shutdown timeout counts from here.
static STOPPED_AT: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// What is left of `--shutdown-timeout` since the stop was asked for.
fn stop_time_left(timeout_secs: u64) -> std::time::Duration {
    let stopped = *STOPPED_AT.get_or_init(std::time::Instant::now);
    (stopped + std::time::Duration::from_secs(timeout_secs))
        .saturating_duration_since(std::time::Instant::now())
}

/// Completes when the server is asked to stop (see `signalled`), or a listener failed.
#[cfg(any(feature = "http", feature = "gwp", feature = "bolt"))]
async fn stop_requested() {
    let mut failed = LISTENER_FAILED.subscribe();
    tokio::select! {
        () = signalled() => {}
        _ = failed.wait_for(|failed| *failed) => {}
    }
    STOPPED_AT.get_or_init(std::time::Instant::now);
}

/// Waits for a GWP or Bolt listener to stop, until the shutdown timeout.
#[cfg(any(feature = "gwp", feature = "bolt"))]
async fn join_listener(name: &str, handle: tokio::task::JoinHandle<()>, timeout_secs: u64) {
    if tokio::time::timeout(stop_time_left(timeout_secs), handle)
        .await
        .is_err()
    {
        tracing::warn!(
            timeout_secs,
            "{name} requests still running at the shutdown timeout; stopping without them"
        );
    }
}

/// Completes on Ctrl+C (SIGINT), or on Unix SIGTERM, which `docker stop` and
/// Kubernetes send to the container's PID 1.
#[cfg(any(feature = "http", feature = "gwp", feature = "bolt"))]
async fn signalled() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate =
            signal(SignalKind::terminate()).expect("failed to install signal handler");
        tokio::select! {
            result = tokio::signal::ctrl_c() => result.expect("failed to install signal handler"),
            _ = terminate.recv() => {}
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c()
        .await
        .expect("failed to install signal handler");
}

#[cfg(feature = "http")]
async fn shutdown_signal() {
    stop_requested().await;
    tracing::info!("Shutdown signal received");
}

/// The ready line: where to open the server and the Studio, and how it asks for credentials.
#[cfg(feature = "http")]
fn log_ready(config: &Config, addr: std::net::SocketAddr, scheme: &str) {
    // A wildcard bind is opened as localhost
    let host = match addr.ip() {
        ip if ip.is_unspecified() => "localhost".to_string(),
        std::net::IpAddr::V6(ip) => format!("[{ip}]"),
        std::net::IpAddr::V4(ip) => ip.to_string(),
    };
    let url = format!("{scheme}://{host}:{}", addr.port());
    let auth = auth_mode(config);
    #[cfg(feature = "studio")]
    tracing::info!(%addr, auth, studio = %format!("{url}/studio/"), "Grafeo Server ready at {url}");
    #[cfg(not(feature = "studio"))]
    tracing::info!(%addr, auth, "Grafeo Server ready at {url}");
}

/// How the server asks for credentials, for the ready line.
#[cfg(feature = "http")]
fn auth_mode(config: &Config) -> &'static str {
    #[cfg(feature = "auth")]
    let (token, basic) = (
        config.auth_token.is_some() || config.token_store_path.is_some(),
        config.auth_user.is_some() && config.auth_password.is_some(),
    );
    #[cfg(not(feature = "auth"))]
    let (token, basic) = {
        let _ = config;
        (false, false)
    };
    match (token, basic) {
        (true, true) => "token and basic",
        (true, false) => "token",
        (false, true) => "basic",
        (false, false) => "none",
    }
}

/// Serves until the server stops; after a stop request it waits at most
/// `timeout_secs` for the requests still running.
#[cfg(feature = "http")]
async fn within_shutdown_timeout(server: impl std::future::Future<Output = ()>, timeout_secs: u64) {
    tokio::pin!(server);
    tokio::select! {
        () = &mut server => {}
        () = async {
            stop_requested().await;
            tokio::time::sleep(stop_time_left(timeout_secs)).await;
        } => {
            tracing::warn!(timeout_secs, "Requests still running at the shutdown timeout; stopping without them");
        }
    }
}

/// Rolls back the HTTP transactions still open, when a stop is asked for.
#[cfg(feature = "http")]
fn close_sessions(service: &ServiceState) {
    let open = service.sessions().active_count();
    if open > 0 {
        service.sessions().clear_all();
        tracing::info!(open, "Rolled back open transactions");
    }
}
