//! Grafeo Service — core business logic for the Grafeo graph database server.
//!
//! This crate contains all transport-agnostic business logic:
//! database management, query execution, session tracking, metrics,
//! authentication, and schema loading.
//!
//! Transport crates (`grafeo-http`, `grafeo-gwp`, `grafeo-bolt`) depend
//! on this crate and provide protocol-specific adapters.
//!
//! **Zero transport dependencies** — no axum, no tonic, no wire-protocol code.

pub mod admin;
pub mod audit;
pub mod auth;
pub mod backup;
#[cfg(feature = "push-changefeed")]
pub mod changefeed;
#[cfg(feature = "sync")]
pub mod crdt;
pub mod database;
pub mod error;
pub mod metrics;
pub mod query;
pub mod rate_limit;
pub mod remote;
#[cfg(feature = "replication")]
pub mod replication;
pub mod schema;
pub mod search;
pub mod session;
pub mod stack;
pub mod stream;
#[cfg(feature = "sync")]
pub mod sync;
pub mod tagged;
#[cfg(feature = "auth")]
pub mod token_service;
#[cfg(feature = "auth")]
pub mod token_store;
pub mod types;
#[cfg(all(feature = "lpg", feature = "gql"))]
pub mod upsert;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use database::DatabaseManager;

use metrics::Metrics;
use rate_limit::RateLimiter;
use session::SessionRegistry;

/// Configuration subset relevant to the service layer.
///
/// Transport-specific config (ports, TLS paths, CORS origins) stays in
/// the binary crate's `Config` struct.
pub struct ServiceConfig {
    pub data_dir: Option<String>,
    pub read_only: bool,
    /// Remote statements may reach outside the database (`LOAD CSV`, the load
    /// and export procedures), for admin identities only; off by default
    /// (`--allow-external-access`).
    pub allow_external_access: bool,
    pub session_ttl: u64,
    pub query_timeout: u64,
    pub rate_limit: u64,
    pub rate_limit_window: u64,
    #[cfg(feature = "auth")]
    pub auth_token: Option<String>,
    #[cfg(feature = "auth")]
    pub auth_user: Option<String>,
    #[cfg(feature = "auth")]
    pub auth_password: Option<String>,
    #[cfg(feature = "auth")]
    pub token_store_path: Option<String>,
    #[cfg(feature = "replication")]
    pub replication_mode: replication::ReplicationMode,
    /// Directory for storing database backups.
    pub backup_dir: Option<String>,
    /// Number of backups to keep per database (retention policy).
    pub backup_retention: Option<usize>,
    /// Audit log configuration; `None` disables auditing.
    pub audit: Option<audit::AuditConfig>,
}

/// Shared service state, cloneable across all transport handlers.
///
/// Wraps all business-layer components in an `Arc`. Transport crates
/// receive this and delegate all logic to it.
#[derive(Clone)]
pub struct ServiceState {
    inner: Arc<Inner>,
}

struct Inner {
    databases: DatabaseManager,
    sessions: SessionRegistry,
    metrics: Metrics,
    rate_limiter: RateLimiter,
    session_ttl: u64,
    query_timeout: Duration,
    start_time: Instant,
    read_only: bool,
    external_access: bool,
    #[cfg(feature = "auth")]
    auth: Option<Arc<dyn auth::AuthProviderTrait>>,
    #[cfg(feature = "push-changefeed")]
    change_hub: changefeed::ChangeHub,
    #[cfg(feature = "replication")]
    replication_mode: replication::ReplicationMode,
    #[cfg(feature = "replication")]
    replication_state: Arc<replication::ReplicationState>,
    backup_dir: Option<PathBuf>,
    backup_retention: Option<usize>,
    audit: Option<Arc<audit::AuditLogger>>,
}

impl ServiceState {
    /// Creates a new service state from config.
    ///
    /// # Panics
    ///
    /// Where [`try_new`](Self::try_new) returns an error.
    pub fn new(config: &ServiceConfig) -> Self {
        Self::try_new(config).unwrap_or_else(|e| panic!("{e}"))
    }

    /// As [`new`](Self::new), returning the start-up errors an operator can
    /// fix (such as `--read-only` on a data directory without a database)
    /// instead of panicking.
    ///
    /// # Errors
    ///
    /// The errors of [`DatabaseManager::try_new`], and of loading the token
    /// store when one is configured (a corrupt `tokens.json` is a start-up
    /// error, not a panic).
    pub fn try_new(config: &ServiceConfig) -> Result<Self, error::ServiceError> {
        // A replication primary opens every database with change capture on,
        // so that mutations produce change events for replicas to consume.
        #[cfg(feature = "replication")]
        let databases = if config.replication_mode.is_primary() {
            DatabaseManager::try_new_with_cdc(config.data_dir.as_deref(), config.read_only)?
        } else {
            DatabaseManager::try_new(config.data_dir.as_deref(), config.read_only)?
        };
        #[cfg(not(feature = "replication"))]
        let databases = DatabaseManager::try_new(config.data_dir.as_deref(), config.read_only)?;

        Ok(Self {
            inner: Arc::new(Inner {
                databases,
                sessions: SessionRegistry::new(),
                metrics: Metrics::new(),
                rate_limiter: RateLimiter::new(
                    config.rate_limit,
                    Duration::from_secs(config.rate_limit_window),
                ),
                session_ttl: config.session_ttl,
                query_timeout: Duration::from_secs(config.query_timeout),
                start_time: Instant::now(),
                read_only: config.read_only,
                external_access: config.allow_external_access,
                #[cfg(feature = "auth")]
                auth: {
                    // Resolve token store path: explicit > {data_dir}/tokens.json > None
                    // Only auto-derive from data_dir when at least one credential
                    // is configured, so data_dir alone doesn't activate auth.
                    let has_credentials = config.auth_token.is_some() || config.auth_user.is_some();
                    let store_path = config.token_store_path.clone().or_else(|| {
                        if !has_credentials {
                            return None;
                        }
                        config.data_dir.as_ref().map(|d| {
                            PathBuf::from(d)
                                .join("tokens.json")
                                .to_string_lossy()
                                .into_owned()
                        })
                    });
                    if let Some(ref path) = store_path {
                        let store = Arc::new(token_store::TokenStore::load(path).map_err(|e| {
                            error::ServiceError::Internal(format!(
                                "failed to load token store '{path}': {e}"
                            ))
                        })?);
                        auth::AuthProvider::with_token_store(
                            config.auth_token.clone(),
                            config.auth_user.clone(),
                            config.auth_password.clone(),
                            store,
                        )
                        .map(|p| Arc::new(p) as Arc<dyn auth::AuthProviderTrait>)
                    } else {
                        auth::AuthProvider::new(
                            config.auth_token.clone(),
                            config.auth_user.clone(),
                            config.auth_password.clone(),
                        )
                        .map(|p| Arc::new(p) as Arc<dyn auth::AuthProviderTrait>)
                    }
                },
                #[cfg(feature = "push-changefeed")]
                change_hub: changefeed::ChangeHub::new(),
                #[cfg(feature = "replication")]
                replication_mode: config.replication_mode.clone(),
                #[cfg(feature = "replication")]
                replication_state: Arc::new(if let Some(ref dir) = config.data_dir {
                    replication::ReplicationState::with_persistence(std::path::PathBuf::from(dir))
                } else {
                    replication::ReplicationState::new()
                }),
                backup_dir: config.backup_dir.as_ref().map(PathBuf::from),
                backup_retention: config.backup_retention,
                audit: config
                    .audit
                    .clone()
                    .map(|cfg| {
                        audit::AuditLogger::new(cfg).map(Arc::new).map_err(|e| {
                            error::ServiceError::Internal(format!(
                                "failed to open the audit log: {e}"
                            ))
                        })
                    })
                    .transpose()?,
            }),
        })
    }

    /// Creates an in-memory service state (for tests and ephemeral use).
    pub fn new_in_memory(session_ttl: u64) -> Self {
        Self::in_memory(DatabaseManager::new(None, false), session_ttl)
    }

    /// As [`new_in_memory`](Self::new_in_memory), with every database
    /// capturing changes from its open on, as a replication primary opens
    /// them (for tests).
    #[cfg(feature = "cdc")]
    pub fn new_in_memory_with_cdc(session_ttl: u64) -> Self {
        let databases =
            DatabaseManager::try_new_with_cdc(None, false).unwrap_or_else(|e| panic!("{e}"));
        Self::in_memory(databases, session_ttl)
    }

    fn in_memory(databases: DatabaseManager, session_ttl: u64) -> Self {
        Self {
            inner: Arc::new(Inner {
                databases,
                sessions: SessionRegistry::new(),
                metrics: Metrics::new(),
                rate_limiter: RateLimiter::new(0, Duration::from_secs(60)),
                session_ttl,
                query_timeout: Duration::from_secs(30),
                start_time: Instant::now(),
                read_only: false,
                external_access: false,
                #[cfg(feature = "auth")]
                auth: None,
                #[cfg(feature = "push-changefeed")]
                change_hub: changefeed::ChangeHub::new(),
                #[cfg(feature = "replication")]
                replication_mode: replication::ReplicationMode::Standalone,
                #[cfg(feature = "replication")]
                replication_state: Arc::new(replication::ReplicationState::new()),
                backup_dir: None,
                backup_retention: None,
                audit: None,
            }),
        }
    }

    /// Creates an in-memory state with token authentication enabled (for tests).
    #[cfg(feature = "auth")]
    pub fn new_in_memory_with_auth(session_ttl: u64, auth_token: String) -> Self {
        Self {
            inner: Arc::new(Inner {
                databases: DatabaseManager::new(None, false),
                sessions: SessionRegistry::new(),
                metrics: Metrics::new(),
                rate_limiter: RateLimiter::new(0, Duration::from_secs(60)),
                session_ttl,
                query_timeout: Duration::from_secs(30),
                start_time: Instant::now(),
                read_only: false,
                external_access: false,
                auth: auth::AuthProvider::new(Some(auth_token), None, None)
                    .map(|p| Arc::new(p) as Arc<dyn auth::AuthProviderTrait>),
                #[cfg(feature = "push-changefeed")]
                change_hub: changefeed::ChangeHub::new(),
                #[cfg(feature = "replication")]
                replication_mode: replication::ReplicationMode::Standalone,
                #[cfg(feature = "replication")]
                replication_state: Arc::new(replication::ReplicationState::new()),
                backup_dir: None,
                backup_retention: None,
                audit: None,
            }),
        }
    }

    /// Creates an in-memory state with basic auth enabled (for tests).
    #[cfg(feature = "auth")]
    pub fn new_in_memory_with_basic_auth(session_ttl: u64, user: String, password: String) -> Self {
        Self {
            inner: Arc::new(Inner {
                databases: DatabaseManager::new(None, false),
                sessions: SessionRegistry::new(),
                metrics: Metrics::new(),
                rate_limiter: RateLimiter::new(0, Duration::from_secs(60)),
                session_ttl,
                query_timeout: Duration::from_secs(30),
                start_time: Instant::now(),
                read_only: false,
                external_access: false,
                auth: auth::AuthProvider::new(None, Some(user), Some(password))
                    .map(|p| Arc::new(p) as Arc<dyn auth::AuthProviderTrait>),
                #[cfg(feature = "push-changefeed")]
                change_hub: changefeed::ChangeHub::new(),
                #[cfg(feature = "replication")]
                replication_mode: replication::ReplicationMode::Standalone,
                #[cfg(feature = "replication")]
                replication_state: Arc::new(replication::ReplicationState::new()),
                backup_dir: None,
                backup_retention: None,
                audit: None,
            }),
        }
    }

    /// Creates an in-memory state with a pre-built `AuthProvider` (for tests).
    #[cfg(feature = "auth")]
    pub fn new_in_memory_with_auth_provider(
        session_ttl: u64,
        provider: auth::AuthProvider,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                databases: DatabaseManager::new(None, false),
                sessions: SessionRegistry::new(),
                metrics: Metrics::new(),
                rate_limiter: RateLimiter::new(0, Duration::from_secs(60)),
                session_ttl,
                query_timeout: Duration::from_secs(30),
                start_time: Instant::now(),
                read_only: false,
                external_access: false,
                auth: Some(Arc::new(provider) as Arc<dyn auth::AuthProviderTrait>),
                #[cfg(feature = "push-changefeed")]
                change_hub: changefeed::ChangeHub::new(),
                #[cfg(feature = "replication")]
                replication_mode: replication::ReplicationMode::Standalone,
                #[cfg(feature = "replication")]
                replication_state: Arc::new(replication::ReplicationState::new()),
                backup_dir: None,
                backup_retention: None,
                audit: None,
            }),
        }
    }

    /// Creates an in-memory state with a custom auth provider (for custom/pluggable auth).
    #[cfg(feature = "auth")]
    pub fn with_auth_provider(
        session_ttl: u64,
        provider: Arc<dyn auth::AuthProviderTrait>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                databases: DatabaseManager::new(None, false),
                sessions: SessionRegistry::new(),
                metrics: Metrics::new(),
                rate_limiter: RateLimiter::new(0, Duration::from_secs(60)),
                session_ttl,
                query_timeout: Duration::from_secs(30),
                start_time: Instant::now(),
                read_only: false,
                external_access: false,
                auth: Some(provider),
                #[cfg(feature = "push-changefeed")]
                change_hub: changefeed::ChangeHub::new(),
                #[cfg(feature = "replication")]
                replication_mode: replication::ReplicationMode::Standalone,
                #[cfg(feature = "replication")]
                replication_state: Arc::new(replication::ReplicationState::new()),
                backup_dir: None,
                backup_retention: None,
                audit: None,
            }),
        }
    }

    /// Creates an in-memory state with read-only mode enabled (for tests).
    pub fn new_in_memory_read_only(session_ttl: u64) -> Self {
        Self {
            inner: Arc::new(Inner {
                databases: DatabaseManager::new(None, true),
                sessions: SessionRegistry::new(),
                metrics: Metrics::new(),
                rate_limiter: RateLimiter::new(0, Duration::from_secs(60)),
                session_ttl,
                query_timeout: Duration::from_secs(30),
                start_time: Instant::now(),
                read_only: true,
                external_access: false,
                #[cfg(feature = "auth")]
                auth: None,
                #[cfg(feature = "push-changefeed")]
                change_hub: changefeed::ChangeHub::new(),
                #[cfg(feature = "replication")]
                replication_mode: replication::ReplicationMode::Standalone,
                #[cfg(feature = "replication")]
                replication_state: Arc::new(replication::ReplicationState::new()),
                backup_dir: None,
                backup_retention: None,
                audit: None,
            }),
        }
    }

    /// Creates an in-memory state with rate limiting enabled (for tests).
    pub fn new_in_memory_with_rate_limit(
        session_ttl: u64,
        max_requests: u64,
        window: Duration,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                databases: DatabaseManager::new(None, false),
                sessions: SessionRegistry::new(),
                metrics: Metrics::new(),
                rate_limiter: RateLimiter::new(max_requests, window),
                session_ttl,
                query_timeout: Duration::from_secs(30),
                start_time: Instant::now(),
                read_only: false,
                external_access: false,
                #[cfg(feature = "auth")]
                auth: None,
                #[cfg(feature = "push-changefeed")]
                change_hub: changefeed::ChangeHub::new(),
                #[cfg(feature = "replication")]
                replication_mode: replication::ReplicationMode::Standalone,
                #[cfg(feature = "replication")]
                replication_state: Arc::new(replication::ReplicationState::new()),
                backup_dir: None,
                backup_retention: None,
                audit: None,
            }),
        }
    }

    // --- Accessors ---

    pub fn databases(&self) -> &DatabaseManager {
        &self.inner.databases
    }

    pub fn sessions(&self) -> &SessionRegistry {
        &self.inner.sessions
    }

    pub fn metrics(&self) -> &Metrics {
        &self.inner.metrics
    }

    pub fn rate_limiter(&self) -> &RateLimiter {
        &self.inner.rate_limiter
    }

    pub fn session_ttl(&self) -> u64 {
        self.inner.session_ttl
    }

    pub fn query_timeout(&self) -> Duration {
        self.inner.query_timeout
    }

    pub fn is_read_only(&self) -> bool {
        self.inner.read_only
    }

    pub fn uptime_secs(&self) -> u64 {
        self.inner.start_time.elapsed().as_secs()
    }

    #[cfg(feature = "push-changefeed")]
    pub fn change_hub(&self) -> &changefeed::ChangeHub {
        &self.inner.change_hub
    }

    #[cfg(feature = "auth")]
    pub fn auth(&self) -> Option<&Arc<dyn auth::AuthProviderTrait>> {
        self.inner.auth.as_ref()
    }

    /// Returns `true` if this instance is a read-only replica.
    #[cfg(feature = "replication")]
    pub fn is_replica(&self) -> bool {
        self.inner.replication_mode.is_replica()
    }

    /// Returns `true` if this instance is a read-only replica.
    #[cfg(not(feature = "replication"))]
    pub fn is_replica(&self) -> bool {
        false
    }

    /// Returns `true` if client-facing queries should be read-only.
    ///
    /// True when the server is in replica mode or global read-only mode.
    pub fn is_query_read_only(&self) -> bool {
        self.inner.read_only || self.is_replica()
    }

    /// What every remote client's engine session is limited to: read-only
    /// on a read-only server or replica, and no access outside the database
    /// unless `--allow-external-access` is set (then admins only).
    pub fn remote_policy(&self) -> remote::RemotePolicy {
        remote::RemotePolicy {
            read_only: self.is_query_read_only(),
            external_access: self.inner.external_access,
        }
    }

    /// Returns the replication mode for this instance.
    #[cfg(feature = "replication")]
    pub fn replication_mode(&self) -> &replication::ReplicationMode {
        &self.inner.replication_mode
    }

    /// Returns the shared replication state (epoch tracking, errors).
    #[cfg(feature = "replication")]
    pub fn replication_state(&self) -> &Arc<replication::ReplicationState> {
        &self.inner.replication_state
    }

    #[cfg(feature = "auth")]
    pub fn has_auth(&self) -> bool {
        self.inner.auth.as_ref().is_some_and(|a| a.is_enabled())
    }

    // --- Backup ---

    /// Returns the configured backup directory, if any.
    pub fn backup_dir(&self) -> Option<&Path> {
        self.inner.backup_dir.as_deref()
    }

    /// Returns the backup retention count, if configured.
    pub fn backup_retention(&self) -> Option<usize> {
        self.inner.backup_retention
    }

    // --- Audit ---

    /// The audit logger, when auditing is on (`--audit`).
    pub fn audit(&self) -> Option<&Arc<audit::AuditLogger>> {
        self.inner.audit.as_ref()
    }

    /// An owned audit handle for the query path; `None` when auditing is off.
    pub fn audit_ref(
        &self,
        transport: &'static str,
        actor: Option<&str>,
    ) -> Option<audit::AuditRef> {
        self.inner.audit.as_ref().map(|logger| audit::AuditRef {
            logger: Arc::clone(logger),
            actor: actor.map(str::to_string),
            transport,
        })
    }

    /// Records one audit event; a no-op when auditing is off.
    pub fn audit_event(&self, event: audit::AuditEvent) {
        if let Some(audit) = &self.inner.audit {
            audit.log(event);
        }
    }

    /// Audits a write statement that changed data. A no-op unless auditing
    /// is on and `--audit-data-changes` is set.
    pub fn audit_data_change(
        &self,
        actor: Option<&str>,
        database: &str,
        transport: &str,
        statement: &str,
        counters: &grafeo_engine::database::WriteCounters,
    ) {
        if let Some(audit) = &self.inner.audit {
            audit.data_change(actor, database, transport, statement, counters);
        }
    }

    /// Lets admin clients' statements reach outside the database, as
    /// `--allow-external-access` does. Call it before the state is shared
    /// (cloned into handlers).
    #[must_use]
    pub fn with_external_access(mut self, allowed: bool) -> Self {
        Arc::get_mut(&mut self.inner)
            .expect("with_external_access is called before the state is shared")
            .external_access = allowed;
        self
    }

    /// Enables the audit log on this state. Call it before the state is
    /// shared (cloned into handlers).
    pub fn with_audit(mut self, config: audit::AuditConfig) -> std::io::Result<Self> {
        let logger = Arc::new(audit::AuditLogger::new(config)?);
        Arc::get_mut(&mut self.inner)
            .expect("with_audit is called before the state is shared")
            .audit = Some(logger);
        Ok(self)
    }

    /// Creates an in-memory state with the audit log enabled (for tests).
    pub fn new_in_memory_with_audit(
        session_ttl: u64,
        config: audit::AuditConfig,
    ) -> std::io::Result<Self> {
        Self::new_in_memory(session_ttl).with_audit(config)
    }

    // --- Maintenance ---

    /// Clean up expired sessions. Returns count removed.
    pub fn cleanup_expired_sessions(&self) -> usize {
        self.inner.sessions.cleanup_expired(self.inner.session_ttl)
    }

    /// Clean up rate limiter entries.
    pub fn cleanup_rate_limits(&self) {
        self.inner.rate_limiter.cleanup();
    }

    // --- Convenience: effective timeout ---

    /// The timeout a query runs under: a request's `timeout_ms` may shorten
    /// the server's `--query-timeout`, never lengthen or lift it, so the
    /// operator's limit holds for every client. Absent or 0 is the server's
    /// limit; on a server with no limit the request's value applies.
    pub fn effective_timeout(&self, req_timeout_ms: Option<u64>) -> Option<Duration> {
        let global = Some(self.query_timeout()).filter(|g| !g.is_zero());
        match req_timeout_ms {
            None | Some(0) => global,
            Some(ms) => {
                let requested = Duration::from_millis(ms);
                Some(global.map_or(requested, |g| g.min(requested)))
            }
        }
    }
}

/// Resolve a database name from an optional request field.
pub fn resolve_db_name(database: Option<&str>) -> &str {
    database.unwrap_or("default")
}

#[cfg(test)]
mod timeout_tests {
    use super::*;

    fn server_with_query_timeout(seconds: u64) -> ServiceState {
        ServiceState::new(&ServiceConfig {
            data_dir: None,
            read_only: false,
            allow_external_access: false,
            session_ttl: 300,
            query_timeout: seconds,
            rate_limit: 0,
            rate_limit_window: 60,
            #[cfg(feature = "auth")]
            auth_token: None,
            #[cfg(feature = "auth")]
            auth_user: None,
            #[cfg(feature = "auth")]
            auth_password: None,
            #[cfg(feature = "auth")]
            token_store_path: None,
            #[cfg(feature = "replication")]
            replication_mode: replication::ReplicationMode::Standalone,
            backup_dir: None,
            backup_retention: None,
            audit: None,
        })
    }

    #[test]
    fn a_request_may_shorten_the_server_timeout_but_not_lengthen_or_lift_it() {
        let server = server_with_query_timeout(30);
        let secs = |s| Some(Duration::from_secs(s));
        assert_eq!(server.effective_timeout(None), secs(30));
        assert_eq!(server.effective_timeout(Some(0)), secs(30));
        assert_eq!(server.effective_timeout(Some(1_000)), secs(1));
        assert_eq!(server.effective_timeout(Some(60_000)), secs(30));
    }

    #[test]
    fn on_a_server_without_a_timeout_the_request_sets_it() {
        let server = server_with_query_timeout(0);
        assert_eq!(server.effective_timeout(None), None);
        assert_eq!(server.effective_timeout(Some(0)), None);
        assert_eq!(
            server.effective_timeout(Some(5_000)),
            Some(Duration::from_secs(5))
        );
    }
}

#[cfg(all(test, feature = "auth"))]
mod tests {
    use super::*;

    #[test]
    fn a_corrupt_token_store_is_a_startup_error_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.json");
        std::fs::write(&path, b"not json").unwrap();
        let config = ServiceConfig {
            data_dir: None,
            read_only: false,
            allow_external_access: false,
            session_ttl: 300,
            query_timeout: 30,
            rate_limit: 0,
            rate_limit_window: 60,
            auth_token: Some("t".to_string()),
            auth_user: None,
            auth_password: None,
            token_store_path: Some(path.to_string_lossy().into_owned()),
            #[cfg(feature = "replication")]
            replication_mode: replication::ReplicationMode::Standalone,
            backup_dir: None,
            backup_retention: None,
            audit: None,
        };
        let err = ServiceState::try_new(&config)
            .err()
            .expect("a corrupt token store must fail start-up");
        assert!(err.to_string().contains("token store"), "{err}");
    }
}
