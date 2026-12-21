//! Server configuration via CLI args and environment variables.

use clap::Parser;

/// Server for the Grafeo graph database.
#[derive(Parser, Debug, Clone)]
#[allow(clippy::struct_excessive_bools)] // every bool is an independent flag
#[command(name = "grafeo-server", version, about)]
pub struct Config {
    /// Bind address for every transport: an IP address, or `localhost`. Loopback
    /// by default; a non-loopback address needs credentials or
    /// --allow-unauthenticated.
    #[arg(long, default_value = "127.0.0.1", env = "GRAFEO_HOST")]
    pub host: String,

    /// Accept unauthenticated access on a non-loopback --host. Without it the
    /// server refuses to start exposed with no credentials configured.
    #[arg(long, default_value_t = false, env = "GRAFEO_ALLOW_UNAUTHENTICATED")]
    pub allow_unauthenticated: bool,

    /// Bind port.
    #[arg(long, default_value_t = 7474, env = "GRAFEO_PORT")]
    pub port: u16,

    /// Data directory for persistent storage. Omit for in-memory mode.
    #[arg(long, env = "GRAFEO_DATA_DIR")]
    pub data_dir: Option<String>,

    /// Open all databases in read-only mode.
    #[arg(long, default_value_t = false, env = "GRAFEO_READ_ONLY")]
    pub read_only: bool,

    /// Let admin clients' statements read and write files on the server
    /// (`LOAD CSV`, `grafeo.load_nodes_csv` and the other import and export
    /// procedures). Off by default: remote statements cannot reach outside
    /// the database, admins included; read-only and read-write tokens never can.
    #[arg(long, default_value_t = false, env = "GRAFEO_ALLOW_EXTERNAL_ACCESS")]
    pub allow_external_access: bool,

    /// Transaction session timeout in seconds.
    #[arg(long, default_value_t = 300, env = "GRAFEO_SESSION_TTL")]
    pub session_ttl: u64,

    /// CORS allowed origins (comma-separated). Omit to deny cross-origin requests.
    /// "*" lets every origin read; on a server with credentials it writes only
    /// with a bearer token or API key it sends itself (never with a Basic login
    /// the browser has cached), and without credentials it doesn't write. The
    /// WebSocket needs a listed origin.
    #[arg(long, env = "GRAFEO_CORS_ORIGINS", value_delimiter = ',')]
    pub cors_origins: Vec<String>,

    /// Query execution timeout in seconds (0 = disabled).
    #[arg(long, default_value_t = 30, env = "GRAFEO_QUERY_TIMEOUT")]
    pub query_timeout: u64,

    /// Bearer token / API key for authentication. If set, non-exempt endpoints
    /// require `Authorization: Bearer <token>` or `X-API-Key: <token>`.
    #[cfg(feature = "auth")]
    #[arg(long, env = "GRAFEO_AUTH_TOKEN", hide_env_values = true)]
    pub auth_token: Option<String>,

    /// Username for HTTP Basic authentication. Requires --auth-password.
    #[cfg(feature = "auth")]
    #[arg(long, env = "GRAFEO_AUTH_USER", requires = "auth_password")]
    pub auth_user: Option<String>,

    /// Password for HTTP Basic authentication. Requires --auth-user.
    #[cfg(feature = "auth")]
    #[arg(
        long,
        env = "GRAFEO_AUTH_PASSWORD",
        requires = "auth_user",
        hide_env_values = true
    )]
    pub auth_password: Option<String>,

    /// Let `/metrics` answer without credentials when auth is on, for
    /// scrapers on a trusted network. Without it `/metrics` needs a token.
    #[cfg(feature = "auth")]
    #[arg(long, default_value_t = false, env = "GRAFEO_PUBLIC_METRICS")]
    pub public_metrics: bool,

    /// Path to token store JSON file for managed API keys.
    /// Default: {data_dir}/tokens.json when --data-dir is set.
    #[cfg(feature = "auth")]
    #[arg(long, env = "GRAFEO_TOKEN_STORE_PATH")]
    pub token_store_path: Option<String>,

    /// Serve the GQL Wire Protocol (gRPC) next to HTTP, on --gwp-port. A build
    /// without HTTP always serves it.
    #[cfg(feature = "gwp")]
    #[arg(long, default_value_t = false, env = "GRAFEO_GWP")]
    pub gwp: bool,

    /// GQL Wire Protocol (gRPC) port.
    #[cfg(feature = "gwp")]
    #[arg(long, default_value_t = 7688, env = "GRAFEO_GWP_PORT")]
    pub gwp_port: u16,

    /// Maximum concurrent GWP sessions. 1,000 by default; 0 = unlimited.
    #[cfg(feature = "gwp")]
    #[arg(long, default_value_t = 1000, env = "GRAFEO_GWP_MAX_SESSIONS")]
    pub gwp_max_sessions: usize,

    /// Serve Bolt v5 next to HTTP, on --bolt-port. A build without HTTP always
    /// serves it.
    #[cfg(feature = "bolt")]
    #[arg(long, default_value_t = false, env = "GRAFEO_BOLT")]
    pub bolt: bool,

    /// Bolt v5 protocol port.
    #[cfg(feature = "bolt")]
    #[arg(long, default_value_t = 7687, env = "GRAFEO_BOLT_PORT")]
    pub bolt_port: u16,

    /// Maximum concurrent Bolt sessions. 1,000 by default; 0 = unlimited.
    #[cfg(feature = "bolt")]
    #[arg(long, default_value_t = 1000, env = "GRAFEO_BOLT_MAX_SESSIONS")]
    pub bolt_max_sessions: usize,

    /// Largest Bolt message accepted, in bytes. 0 = the default (16 MiB).
    #[cfg(feature = "bolt")]
    #[arg(long, default_value_t = 0, env = "GRAFEO_BOLT_MAX_MESSAGE_SIZE")]
    pub bolt_max_message_size: usize,

    /// Largest Bolt message accepted before LOGON, in bytes. 0 = the default
    /// (64 KiB). Bounds the memory an unauthenticated client can cost.
    #[cfg(feature = "bolt")]
    #[arg(
        long,
        default_value_t = 0,
        env = "GRAFEO_BOLT_MAX_UNAUTHENTICATED_MESSAGE_SIZE"
    )]
    pub bolt_max_unauthenticated_message_size: usize,

    /// Seconds a new Bolt connection has to finish its handshake, HELLO and
    /// LOGON before it is closed. 0 turns the limit off.
    #[cfg(feature = "bolt")]
    #[arg(long, default_value_t = 30, env = "GRAFEO_BOLT_HANDSHAKE_TIMEOUT")]
    pub bolt_handshake_timeout: u64,

    /// Directory for storing database backups.
    #[arg(long, env = "GRAFEO_BACKUP_DIR")]
    pub backup_dir: Option<String>,

    /// Number of backups to retain per database (oldest are deleted).
    #[arg(long, env = "GRAFEO_BACKUP_RETENTION")]
    pub backup_retention: Option<usize>,

    /// Log level (`error`, `warn`, `info`, `debug`, `trace`) or a filter such as
    /// `info,grafeo_http=debug`. `RUST_LOG`, when set, takes its place.
    #[arg(long, default_value = "info", env = "GRAFEO_LOG_LEVEL")]
    pub log_level: String,

    /// Log format: "pretty" (human-readable) or "json" (structured).
    #[arg(
        long,
        default_value = "pretty",
        env = "GRAFEO_LOG_FORMAT",
        value_parser = ["pretty", "json"],
        ignore_case = true
    )]
    pub log_format: String,

    /// Trusted reverse-proxy IPs (comma-separated). X-Forwarded-For is only
    /// honored when the TCP peer matches one of these (rate limiting and the
    /// audit log's source IP); the rightmost untrusted entry is used.
    /// Default: none; add 127.0.0.1 to trust a local proxy.
    #[arg(long, env = "GRAFEO_TRUSTED_PROXIES", value_delimiter = ',')]
    pub trusted_proxies: Vec<String>,

    /// Additional host names this server answers on (comma-separated), beyond
    /// loopback and `--host`. A server without credentials answers only these
    /// names and IP addresses, and a Basic-auth server offers its login and
    /// takes writes from browser pages only on them, so a DNS-rebinding page
    /// gets neither a login prompt nor a write under its own name; a browser
    /// page's write also needs the host in its `Origin` here.
    /// Add every name clients use: a service or container name, a LAN host
    /// name, and behind a proxy the public name browsers open, plus the
    /// upstream name when the proxy rewrites `Host`.
    #[arg(long, env = "GRAFEO_TRUSTED_HOSTS", value_delimiter = ',')]
    pub trusted_hosts: Vec<String>,

    /// Maximum request body size in bytes (0 = use Axum default of 2 MB).
    #[arg(long, default_value_t = 2_097_152, env = "GRAFEO_MAX_BODY_SIZE")]
    pub max_body_size: usize,

    /// Maximum number of queries in a single batch request.
    #[arg(long, default_value_t = 1000, env = "GRAFEO_MAX_BATCH_SIZE")]
    pub max_batch_size: usize,

    /// Seconds a shutdown waits for requests still running before it stops
    /// anyway. Open transactions are rolled back at once. The default stays
    /// under the 10 s `docker stop` gives before it kills.
    #[arg(long, default_value_t = 8, env = "GRAFEO_SHUTDOWN_TIMEOUT")]
    pub shutdown_timeout: u64,

    /// Rate limit: max requests per window per IP. 0 = disabled.
    #[arg(long, default_value_t = 0, env = "GRAFEO_RATE_LIMIT")]
    pub rate_limit: u64,

    /// Rate limit window in seconds.
    #[arg(long, default_value_t = 60, env = "GRAFEO_RATE_LIMIT_WINDOW")]
    pub rate_limit_window: u64,

    /// Path to TLS certificate file (PEM format). Enables HTTPS, and TLS on GWP
    /// and Bolt. Needs a build with the `tls` feature (the `full` image).
    #[arg(long, env = "GRAFEO_TLS_CERT", requires = "tls_key")]
    pub tls_cert: Option<String>,

    /// Path to TLS private key file (PEM format). Requires --tls-cert.
    #[arg(long, env = "GRAFEO_TLS_KEY", requires = "tls_cert")]
    pub tls_key: Option<String>,

    /// Replication mode: "standalone" (default), "primary", or "replica".
    #[cfg(feature = "replication")]
    #[arg(long, default_value = "standalone", env = "GRAFEO_REPLICATION_MODE")]
    pub replication_mode: String,

    /// Primary base URL when running in replica mode (e.g. http://primary:7474).
    #[cfg(feature = "replication")]
    #[arg(long, env = "GRAFEO_PRIMARY_URL")]
    pub primary_url: Option<String>,

    /// Enable the audit log: JSON lines with failed authentication attempts
    /// (with source IP), refused requests and cross-site writes, token and
    /// database lifecycle events, and, with --audit-data-changes, every write
    /// statement that changed data.
    #[arg(long, default_value_t = false, env = "GRAFEO_AUDIT")]
    pub audit: bool,

    /// Audit log file; rotates at --audit-max-size-mb. Default: stdout.
    #[arg(long, env = "GRAFEO_AUDIT_LOG_FILE")]
    pub audit_log_file: Option<String>,

    /// Rotate the audit log file once it grows past this many MiB. 0 = never.
    #[arg(long, default_value_t = 100, env = "GRAFEO_AUDIT_MAX_SIZE_MB")]
    pub audit_max_size_mb: u64,

    /// Number of rotated audit log files to keep.
    #[arg(long, default_value_t = 5, env = "GRAFEO_AUDIT_KEEP")]
    pub audit_keep: u32,

    /// Also audit data changes (write statements), not just security events.
    /// Verbose: off by default. Requires --audit.
    #[arg(
        long,
        default_value_t = false,
        requires = "audit",
        env = "GRAFEO_AUDIT_DATA_CHANGES"
    )]
    pub audit_data_changes: bool,
}

impl Config {
    /// Parses configuration from CLI args and env vars. An empty value counts as
    /// unset: compose forwards `GRAFEO_AUTH_TOKEN=${GRAFEO_AUTH_TOKEN:-}` empty,
    /// and an empty token must not pass for a credential.
    pub fn parse() -> Self {
        use clap::{CommandFactory, FromArgMatches};
        // clap counts a set but empty variable as given, also for `requires`
        // (`GRAFEO_AUTH_PASSWORD=` alone asked for --auth-user), so such a
        // variable is no flag's source.
        let mut command = Self::command().mut_args(|arg| {
            let empty = arg
                .get_env()
                .and_then(std::env::var_os)
                .is_some_and(|value| value.to_string_lossy().trim().is_empty());
            if empty {
                arg.env(None::<&'static str>)
            } else {
                arg
            }
        });
        let mut matches = command.get_matches_mut();
        let mut config = Self::from_arg_matches_mut(&mut matches)
            .unwrap_or_else(|e| e.format(&mut command).exit());
        config.unset_empty();
        config
    }

    fn unset_empty(&mut self) {
        let mut paths = vec![
            &mut self.data_dir,
            &mut self.backup_dir,
            &mut self.tls_cert,
            &mut self.tls_key,
            &mut self.audit_log_file,
        ];
        #[cfg(feature = "auth")]
        paths.extend([
            &mut self.auth_token,
            &mut self.auth_user,
            &mut self.auth_password,
            &mut self.token_store_path,
        ]);
        for value in paths {
            if value.as_deref().is_some_and(|v| v.trim().is_empty()) {
                *value = None;
            }
        }
    }

    /// Whether credentials are configured: a token, a user and password, or a
    /// token store, whose tokens every request then needs.
    #[cfg(feature = "auth")]
    pub fn has_credentials(&self) -> bool {
        self.auth_token.is_some()
            || (self.auth_user.is_some() && self.auth_password.is_some())
            || self.token_store_path.is_some()
    }

    /// Whether credentials are configured: never, in a build without `auth`.
    #[cfg(not(feature = "auth"))]
    pub fn has_credentials(&self) -> bool {
        false
    }

    /// The `--host` address: an IP address, or `localhost` for 127.0.0.1.
    pub fn host_ip(&self) -> Result<std::net::IpAddr, String> {
        if self.host.eq_ignore_ascii_case("localhost") {
            return Ok(std::net::Ipv4Addr::LOCALHOST.into());
        }
        self.host.parse().map_err(|_| {
            format!(
                "invalid --host '{}': expected an IP address (such as 127.0.0.1 or 0.0.0.0) or localhost",
                self.host
            )
        })
    }

    /// Returns true if TLS is configured.
    pub fn tls_enabled(&self) -> bool {
        self.tls_cert.is_some() && self.tls_key.is_some()
    }

    /// Whether to open the GWP listener: always in a build without HTTP,
    /// next to HTTP only with `--gwp` (`GRAFEO_GWP=true`).
    #[cfg(feature = "gwp")]
    pub fn serves_gwp(&self) -> bool {
        !cfg!(feature = "http") || self.gwp
    }

    /// Whether to open the Bolt listener: always in a build without HTTP,
    /// next to HTTP only with `--bolt` (`GRAFEO_BOLT=true`).
    #[cfg(feature = "bolt")]
    pub fn serves_bolt(&self) -> bool {
        !cfg!(feature = "http") || self.bolt
    }

    /// Whether the server may start on `--host`: a loopback address always,
    /// any other only with credentials configured (`has_credentials`) or
    /// `--allow-unauthenticated`. The error says how to proceed.
    pub fn check_exposure(&self, has_credentials: bool) -> Result<(), String> {
        let host = self.host_ip()?;
        if host.is_loopback() || has_credentials || self.allow_unauthenticated {
            return Ok(());
        }
        let credentials = if cfg!(feature = "auth") {
            "set --auth-token (GRAFEO_AUTH_TOKEN), or --auth-user and --auth-password \
             (GRAFEO_AUTH_USER and GRAFEO_AUTH_PASSWORD)"
        } else {
            "use a build with the `auth` feature and set --auth-token"
        };
        Err(format!(
            "refusing to listen on {host} without credentials: anyone who can reach it could \
             read and change every database. To proceed, {credentials}, bind to 127.0.0.1, or \
             pass --allow-unauthenticated (GRAFEO_ALLOW_UNAUTHENTICATED=true) to accept \
             unauthenticated access"
        ))
    }

    /// Whether `--cors-origins` can be served: `*` stands alone (it means
    /// every origin, so a list next to it says two things), and each origin
    /// is a valid header value (visible ASCII). The error names the flag.
    pub fn check_cors_origins(&self) -> Result<(), String> {
        let origins = &self.cors_origins;
        if origins.len() > 1 && origins.iter().any(|o| o.trim() == "*") {
            return Err(format!(
                "invalid --cors-origins '{}': '*' allows every origin and must be the only entry; \
                 pass either '*' or a list of origins",
                origins.join(",")
            ));
        }
        if let Some(bad) = origins
            .iter()
            .find(|o| !o.bytes().all(|b| b == b'\t' || (0x20..=0x7e).contains(&b)))
        {
            return Err(format!(
                "invalid --cors-origins entry {bad:?}: an origin is visible ASCII, such as \
                 https://app.example"
            ));
        }
        Ok(())
    }
}
