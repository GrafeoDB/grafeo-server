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

#[tokio::main]
async fn main() {
    let config = Config::parse();

    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(&config.log_level));

    if config.log_format == "json" {
        tracing_subscriber::fmt()
            .with_env_filter(env_filter)
            .json()
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(env_filter).init();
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

    #[cfg(feature = "auth")]
    let has_credentials = service.auth().is_some_and(|a| a.is_enabled());
    #[cfg(not(feature = "auth"))]
    let has_credentials = false;
    if let Err(msg) = config
        .check_exposure(has_credentials)
        .and_then(|()| config.check_cors_origins())
    {
        tracing::error!("{msg}");
        std::process::exit(2);
    }

    if config.read_only && config.data_dir.is_none() {
        tracing::warn!("Read-only mode has no effect without --data-dir");
    }

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        persistent = config.data_dir.is_some(),
        read_only = config.read_only,
        audit = config.audit,
        "Grafeo Server starting",
    );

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
        let host: std::net::IpAddr = config.host.parse().expect("invalid host");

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
                    tracing::error!("GWP server error: {e}");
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
                    tracing::error!("BoltR server error: {e}");
                }
            })
        };

        // Wait for shutdown signal, then await handles
        stop_requested().await;
        tracing::info!("Shutdown signal received");

        #[cfg(feature = "gwp")]
        gwp_handle.await.ok();
        #[cfg(feature = "bolt")]
        bolt_handle.await.ok();

        shutdown_audit(&service);
        tracing::info!("Grafeo Server shut down");
        return;
    }

    // -----------------------------------------------------------------
    // HTTP mode (optionally with GWP and/or BoltR alongside)
    // -----------------------------------------------------------------
    #[cfg(feature = "http")]
    {
        let addr =
            std::net::SocketAddr::new(config.host.parse().expect("invalid host"), config.port);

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
        // When the auth feature is on, wrap_with_auth re-applies auth here so
        // Studio is protected whenever credentials are configured at runtime,
        // and attaches a wrapper that sets WWW-Authenticate: Basic on 401
        // responses so browsers show a native credential prompt.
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

        let listener = tokio::net::TcpListener::bind(addr)
            .await
            .expect("failed to bind");
        // The address bound, so the ready line names the port `--port 0` got.
        let addr = listener.local_addr().unwrap_or(addr);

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
                    tracing::error!("GWP server error: {e}");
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
                    tracing::error!("BoltR server error: {e}");
                }
            })
        });

        #[cfg(feature = "tls")]
        if config.tls_enabled() {
            let tls_config = grafeo_http::tls::load_rustls_config(
                config.tls_cert.as_ref().unwrap(),
                config.tls_key.as_ref().unwrap(),
            )
            .expect("failed to load TLS configuration");

            tracing::info!(%addr, "Grafeo Server ready (HTTPS)");

            grafeo_http::tls::serve_tls(listener, tls_config, app, shutdown_signal()).await;

            drain_sessions(&service, config.shutdown_timeout).await;

            #[cfg(feature = "gwp")]
            if let Some(handle) = gwp_handle {
                handle.await.ok();
            }
            #[cfg(feature = "bolt")]
            if let Some(handle) = bolt_handle {
                handle.await.ok();
            }

            shutdown_audit(&service);
            tracing::info!("Grafeo Server shut down");
            return;
        }

        tracing::info!(%addr, "Grafeo Server ready");

        grafeo_http::serve(listener, app, shutdown_signal()).await;

        // Drain active sessions before final shutdown
        drain_sessions(&service, config.shutdown_timeout).await;

        #[cfg(feature = "gwp")]
        if let Some(handle) = gwp_handle {
            handle.await.ok();
        }
        #[cfg(feature = "bolt")]
        if let Some(handle) = bolt_handle {
            handle.await.ok();
        }

        shutdown_audit(&service);
        tracing::info!("Grafeo Server shut down");
    }

    // If no transport is enabled, just warn and exit
    #[cfg(not(any(feature = "http", feature = "gwp", feature = "bolt")))]
    {
        tracing::error!("No transport features enabled. Enable 'http', 'gwp', and/or 'bolt'.");
    }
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

/// Completes when the server is asked to stop: Ctrl+C (SIGINT), or on Unix
/// SIGTERM, which `docker stop` and Kubernetes send to the container's PID 1.
#[cfg(any(feature = "http", feature = "gwp", feature = "bolt"))]
async fn stop_requested() {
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

/// Drains active sessions before shutting down.
///
/// Waits up to `timeout_secs` for active sessions to complete, logging
/// progress every 5 seconds. Any sessions still open after the timeout
/// are force-removed (their transactions will be rolled back by drop).
/// These are HTTP transaction sessions, so only HTTP builds have them.
#[cfg(feature = "http")]
async fn drain_sessions(service: &ServiceState, timeout_secs: u64) {
    let start = std::time::Instant::now();
    let timeout = std::time::Duration::from_secs(timeout_secs);

    loop {
        let active = service.sessions().active_count();
        if active == 0 {
            tracing::info!("All sessions drained");
            break;
        }

        if start.elapsed() >= timeout {
            tracing::warn!(
                active,
                "Shutdown timeout reached, force-closing remaining sessions"
            );
            // Force cleanup: remove all expired and active sessions
            service.sessions().clear_all();
            break;
        }

        tracing::info!(
            active,
            remaining_secs = timeout.saturating_sub(start.elapsed()).as_secs(),
            "Draining active sessions"
        );
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}
