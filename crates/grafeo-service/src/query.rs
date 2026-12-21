//! Centralized query execution service.
//!
//! Extracted from `routes/query.rs`, `routes/helpers.rs`, and `routes/batch.rs`.
//! All transports (HTTP, GWP, Bolt) call through here instead of touching
//! the engine directly. This ensures consistent language dispatch, timeout
//! handling, and metrics recording across all protocols.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use grafeo_engine::auth::Identity;
use grafeo_engine::database::QueryResult;

use crate::audit::AuditRef;
use crate::database::DatabaseManager;
use crate::error::ServiceError;
use crate::metrics::{Language, Metrics, determine_language};
use crate::remote::{RemotePolicy, remote_session};
use crate::session::{ManagedSession, SessionRegistry};
use crate::types::BatchQuery;

/// Centralized query execution service.
///
/// Stateless method collection: all state is borrowed from `ServiceState`.
pub struct QueryService;

impl QueryService {
    /// Auto-commit query execution.
    ///
    /// Creates a fresh session, dispatches by language, runs with timeout,
    /// records metrics, and returns raw `QueryResult`. Transport crates
    /// handle value encoding (JSON, GWP, PackStream).
    #[allow(clippy::too_many_arguments)]
    pub async fn execute(
        databases: &DatabaseManager,
        metrics: &Metrics,
        db_name: &str,
        statement: &str,
        language: Option<&str>,
        params: Option<HashMap<String, grafeo_common::Value>>,
        timeout: Option<Duration>,
        policy: RemotePolicy,
        identity: Option<Identity>,
    ) -> Result<QueryResult, ServiceError> {
        Self::execute_with_audit(
            databases, metrics, db_name, statement, language, params, timeout, policy, identity,
            None,
        )
        .await
    }

    /// As [`execute`](Self::execute), also auditing the statement when it
    /// changed data (`audit` is `None` when the audit log is off). The audit
    /// write happens inside the blocking task, so a write that commits after
    /// the caller's timeout still lands in the log.
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_with_audit(
        databases: &DatabaseManager,
        metrics: &Metrics,
        db_name: &str,
        statement: &str,
        language: Option<&str>,
        params: Option<HashMap<String, grafeo_common::Value>>,
        timeout: Option<Duration>,
        policy: RemotePolicy,
        identity: Option<Identity>,
        audit: Option<AuditRef>,
    ) -> Result<QueryResult, ServiceError> {
        let entry = databases.get_available(db_name)?;

        let lang = determine_language(language)?;
        let stmt = statement.to_owned();
        let audit_db = db_name.to_owned();

        let deadline = timeout.map(|t| Instant::now() + t);
        let result = run_with_timeout(timeout, move || {
            let db = entry.db();
            let mut session = remote_session(&db, identity, policy);
            // The engine stops the query at the caller's deadline; without it, a query the caller gave up on runs on.
            session.set_query_timeout(time_left(deadline)?);
            let r = dispatch_query(&session, &stmt, lang, params.as_ref());
            if let (Some(audit), Ok(qr)) = (&audit, &r)
                && qr.counters.contains_updates()
            {
                audit.logger.data_change(
                    audit.actor.as_deref(),
                    &audit_db,
                    audit.transport,
                    &stmt,
                    &qr.counters,
                );
            }
            r
        })
        .await;

        match &result {
            Ok(qr) => {
                let dur_us = qr.execution_time_ms.map_or(0, |ms| (ms * 1000.0) as u64);
                metrics.record_query(lang, dur_us);
            }
            Err(_) => {
                metrics.record_query_error(lang);
            }
        }

        result
    }

    /// Execute a query within an existing transaction session.
    #[allow(clippy::too_many_arguments)]
    pub async fn tx_execute(
        sessions: &SessionRegistry,
        metrics: &Metrics,
        session_id: &str,
        ttl_secs: u64,
        statement: &str,
        language: Option<&str>,
        params: Option<HashMap<String, grafeo_common::Value>>,
        timeout: Option<Duration>,
        caller_token_id: Option<&str>,
    ) -> Result<QueryResult, ServiceError> {
        Self::tx_execute_with_audit(
            sessions,
            metrics,
            session_id,
            ttl_secs,
            statement,
            language,
            params,
            timeout,
            caller_token_id,
            None,
        )
        .await
    }

    /// As [`tx_execute`](Self::tx_execute), also auditing the statement when
    /// it changed data (`audit` is `None` when the audit log is off).
    #[allow(clippy::too_many_arguments)]
    pub async fn tx_execute_with_audit(
        sessions: &SessionRegistry,
        metrics: &Metrics,
        session_id: &str,
        ttl_secs: u64,
        statement: &str,
        language: Option<&str>,
        params: Option<HashMap<String, grafeo_common::Value>>,
        timeout: Option<Duration>,
        caller_token_id: Option<&str>,
        audit: Option<AuditRef>,
    ) -> Result<QueryResult, ServiceError> {
        // Looked up without its lock: a statement still running holds it, and
        // the wait belongs off the async runtime, inside the timeout.
        let session_arc = sessions
            .lookup(session_id)
            .ok_or(ServiceError::SessionNotFound)?;
        let caller = caller_token_id.map(str::to_owned);

        let lang = determine_language(language)?;
        let stmt = statement.to_owned();
        // Transaction writes are audited at commit time (see
        // `commit_with_audit`), not here: a rollback or a failed commit must
        // not leave a `data_change` line for writes that never persisted.
        // While data-change auditing is on, the (truncated) statement and its
        // counters are queued on the session, capped, for the commit to log.
        let collect = audit
            .as_ref()
            .is_some_and(|a| a.logger.data_changes_enabled());

        let deadline = timeout.map(|t| Instant::now() + t);
        let result = run_with_timeout(timeout, move || {
            let mut session = session_arc.lock();
            if !session.admit(ttl_secs, caller.as_deref()) {
                return Err(ServiceError::SessionNotFound);
            }
            if session.rolled_back {
                return Err(ServiceError::TransactionRolledBack);
            }
            // The time spent waiting for the session counts: a statement that got it too late does not run.
            session
                .engine_session
                .set_query_timeout(time_left(deadline)?);
            let r = dispatch_query(&session.engine_session, &stmt, lang, params.as_ref());
            if crate::session::roll_back_after_conflict(&mut session.engine_session, &r) {
                session.rolled_back = true;
            }
            if collect
                && let Ok(qr) = &r
                && qr.counters.contains_updates()
            {
                if session.pending_writes.len() < crate::audit::MAX_PENDING_WRITES {
                    session
                        .pending_writes
                        .push((crate::audit::truncate(&stmt, 500), qr.counters));
                } else {
                    session.pending_writes_dropped += 1;
                }
            }
            r
        })
        .await;

        match &result {
            Ok(qr) => {
                let dur_us = qr.execution_time_ms.map_or(0, |ms| (ms * 1000.0) as u64);
                metrics.record_query(lang, dur_us);
            }
            Err(_) => {
                metrics.record_query_error(lang);
            }
        }

        result
    }

    /// Begin a new transaction. Returns session ID.
    ///
    /// `owner_token_id` ties the session to the authenticated token so that
    /// only the same token can query/commit/rollback this transaction.
    pub async fn begin_tx(
        databases: &DatabaseManager,
        sessions: &SessionRegistry,
        db_name: &str,
        policy: RemotePolicy,
        identity: Option<Identity>,
        owner_token_id: Option<String>,
    ) -> Result<String, ServiceError> {
        let entry = databases.get_available(db_name)?;

        let db_name = db_name.to_owned();
        let session_id = tokio::task::spawn_blocking(move || {
            let db = entry.db();
            let mut engine_session = remote_session(&db, identity, policy);
            engine_session
                .begin_transaction()
                .map_err(ServiceError::from_engine)?;
            Ok::<_, ServiceError>(engine_session)
        })
        .await
        .map_err(|e| ServiceError::Internal(e.to_string()))??;

        let id = sessions.create(session_id, &db_name, owner_token_id);
        Ok(id)
    }

    /// Commit a transaction.
    ///
    /// The session leaves the registry whether the commit succeeds or not:
    /// a commit that fails (a write conflict with a concurrent transaction is
    /// [`ServiceError::TransactionConflict`], which the client retries with a
    /// new transaction) has ended the engine transaction.
    pub async fn commit(
        sessions: &SessionRegistry,
        session_id: &str,
        ttl_secs: u64,
        caller_token_id: Option<&str>,
    ) -> Result<(), ServiceError> {
        Self::commit_with_audit(sessions, session_id, ttl_secs, caller_token_id, None).await
    }

    /// As [`commit`](Self::commit), auditing the transaction's write
    /// statements when the commit succeeds (`audit` is `None` when the audit
    /// log is off). Statements that ran in the transaction were queued on
    /// the session by `tx_execute_with_audit`; a failed commit logs nothing,
    /// since nothing persisted.
    pub async fn commit_with_audit(
        sessions: &SessionRegistry,
        session_id: &str,
        ttl_secs: u64,
        caller_token_id: Option<&str>,
        audit: Option<AuditRef>,
    ) -> Result<(), ServiceError> {
        let session_arc = sessions
            .get(session_id, ttl_secs, caller_token_id)
            .ok_or(ServiceError::SessionNotFound)?;
        let audit_session = session_arc.clone();

        let result = tokio::task::spawn_blocking(move || {
            let mut session = session_arc.lock();
            if session.rolled_back {
                return Err(ServiceError::TransactionRolledBack);
            }
            session
                .engine_session
                .commit()
                .map_err(ServiceError::from_engine)
        })
        .await
        .map_err(|e| ServiceError::Internal(e.to_string()))
        .and_then(|r| r);

        if result.is_ok()
            && let Some(audit) = audit
        {
            let (db_name, writes, dropped) = {
                let mut session = audit_session.lock();
                (
                    session.db_name.clone(),
                    std::mem::take(&mut session.pending_writes),
                    std::mem::take(&mut session.pending_writes_dropped),
                )
            };
            for (stmt, counters) in writes {
                audit.logger.data_change(
                    audit.actor.as_deref(),
                    &db_name,
                    audit.transport,
                    &stmt,
                    &counters,
                );
            }
            if dropped > 0 {
                audit.logger.log(
                    crate::audit::AuditEvent::new("data_change")
                        .actor(audit.actor.as_deref())
                        .database(&db_name)
                        .transport(audit.transport)
                        .detail(format!(
                            "{dropped} further transaction writes not recorded (queue cap)"
                        )),
                );
            }
        }

        sessions.remove(session_id);
        result
    }

    /// Rollback a transaction.
    pub async fn rollback(
        sessions: &SessionRegistry,
        session_id: &str,
        ttl_secs: u64,
        caller_token_id: Option<&str>,
    ) -> Result<(), ServiceError> {
        let session_arc = sessions
            .get(session_id, ttl_secs, caller_token_id)
            .ok_or(ServiceError::SessionNotFound)?;

        let result = tokio::task::spawn_blocking(move || {
            let mut session = session_arc.lock();
            if session.rolled_back {
                return Ok(());
            }
            session
                .engine_session
                .rollback()
                .map_err(ServiceError::from_engine)
        })
        .await
        .map_err(|e| ServiceError::Internal(e.to_string()))
        .and_then(|r| r);

        // A failed rollback ends the transaction too: the session is gone.
        sessions.remove(session_id);
        result
    }

    /// Batch execute: all queries in one implicit transaction.
    /// Rolls back on first failure.
    pub async fn batch_execute(
        databases: &DatabaseManager,
        metrics: &Metrics,
        db_name: &str,
        queries: Vec<BatchQuery>,
        timeout: Option<Duration>,
        policy: RemotePolicy,
        identity: Option<Identity>,
    ) -> Result<Vec<QueryResult>, ServiceError> {
        Self::batch_execute_with_audit(
            databases, metrics, db_name, queries, timeout, policy, identity, None,
        )
        .await
    }

    /// As [`batch_execute`](Self::batch_execute), also auditing every
    /// statement that changed data (`audit` is `None` when auditing is off).
    #[allow(clippy::too_many_arguments)]
    pub async fn batch_execute_with_audit(
        databases: &DatabaseManager,
        metrics: &Metrics,
        db_name: &str,
        queries: Vec<BatchQuery>,
        timeout: Option<Duration>,
        policy: RemotePolicy,
        identity: Option<Identity>,
        audit: Option<AuditRef>,
    ) -> Result<Vec<QueryResult>, ServiceError> {
        if queries.is_empty() {
            return Ok(vec![]);
        }

        let entry = databases.get_available(db_name)?;

        // Collect language info for post-execution metrics recording.
        // Metrics use atomics (not Clone), so we record after the blocking task.
        let languages: Vec<Language> = queries
            .iter()
            .enumerate()
            .map(|(idx, q)| {
                determine_language(q.language.as_deref()).map_err(|e| {
                    ServiceError::BadRequest(format!("query at index {idx} failed: {e}"))
                })
            })
            .collect::<Result<_, _>>()?;
        let batch_languages = languages.clone();
        // Only clone the statements when data-change auditing is on (the
        // default is off).
        let audit_statements: Option<Vec<String>> = audit.as_ref().and_then(|a| {
            a.logger.data_changes_enabled().then(|| {
                queries
                    .iter()
                    .map(|q| crate::audit::truncate(&q.statement, 500))
                    .collect()
            })
        });
        let audit_db = db_name.to_owned();

        let deadline = timeout.map(|t| Instant::now() + t);
        let results = run_with_timeout(timeout, move || {
            let db = entry.db();
            let mut session = remote_session(&db, identity, policy);
            session
                .begin_transaction()
                .map_err(ServiceError::from_engine)?;

            let mut results: Vec<QueryResult> = Vec::with_capacity(queries.len());

            for (idx, (item, lang)) in queries.iter().zip(batch_languages).enumerate() {
                // Each statement gets what is left of the batch's timeout, so the engine stops at its deadline.
                let result = time_left(deadline).and_then(|left| {
                    session.set_query_timeout(left);
                    dispatch_query(&session, &item.statement, lang, item.params.as_ref())
                });
                match result {
                    Ok(qr) => results.push(qr),
                    Err(e) => {
                        let _ = session.rollback();
                        // The statement's error keeps its kind (a refusal is a
                        // 403, a conflict retryable) and names its position.
                        return Err(e.in_batch(idx));
                    }
                }
            }

            // Past the deadline the caller has its timeout answer, so the batch must not commit.
            if let Err(e) = time_left(deadline) {
                let _ = session.rollback();
                return Err(e);
            }
            session.commit().map_err(ServiceError::from_engine)?;

            // Audit the writes inside the blocking task, after the commit: a
            // rolled-back batch is never logged.
            if let (Some(audit), Some(statements)) = (&audit, &audit_statements) {
                for (idx, qr) in results.iter().enumerate() {
                    if qr.counters.contains_updates() {
                        audit.logger.data_change(
                            audit.actor.as_deref(),
                            &audit_db,
                            audit.transport,
                            &statements[idx],
                            &qr.counters,
                        );
                    }
                }
            }

            Ok(results)
        })
        .await?;

        // Record metrics for all successful queries.
        for (lang, qr) in languages.iter().zip(results.iter()) {
            let dur_us = qr.execution_time_ms.map_or(0, |ms| (ms * 1000.0) as u64);
            metrics.record_query(*lang, dur_us);
        }

        Ok(results)
    }

    /// Dispatch a query on an existing engine session by language string.
    ///
    /// For transport crates (Bolt, GWP) that manage their own engine sessions.
    /// Handles language dispatch and feature-gate validation.
    pub fn dispatch(
        session: &grafeo_engine::Session,
        statement: &str,
        language: Option<&str>,
        params: Option<&HashMap<String, grafeo_common::Value>>,
    ) -> Result<QueryResult, ServiceError> {
        let lang = determine_language(language)?;
        dispatch_query(session, statement, lang, params)
    }

    /// Provides direct access to a session Arc for transport-specific use
    /// (e.g., GWP needs to hold session state across multiple calls).
    pub fn get_session(
        sessions: &SessionRegistry,
        session_id: &str,
        ttl_secs: u64,
    ) -> Result<std::sync::Arc<parking_lot::Mutex<ManagedSession>>, ServiceError> {
        sessions
            .get(session_id, ttl_secs, None)
            .ok_or(ServiceError::SessionNotFound)
    }
}

// ---------------------------------------------------------------------------
// Language dispatch
// ---------------------------------------------------------------------------

/// Dispatch a query to the appropriate engine method based on language.
fn dispatch_query(
    session: &grafeo_engine::Session,
    statement: &str,
    language: Language,
    params: Option<&HashMap<String, grafeo_common::Value>>,
) -> Result<QueryResult, ServiceError> {
    let result = match (language, params) {
        // GQL (default)
        (Language::Gql, Some(p)) => session.execute_with_params(statement, p.clone()),
        (Language::Gql, None) => session.execute(statement),

        // Cypher
        #[cfg(feature = "cypher")]
        (Language::Cypher, Some(p)) => session.execute_cypher_with_params(statement, p.clone()),
        #[cfg(feature = "cypher")]
        (Language::Cypher, None) => session.execute_cypher(statement),
        #[cfg(not(feature = "cypher"))]
        (Language::Cypher, _) => {
            return Err(ServiceError::BadRequest(
                "cypher support not enabled in this build".to_string(),
            ));
        }

        // GraphQL
        #[cfg(feature = "graphql")]
        (Language::Graphql, Some(p)) => session.execute_graphql_with_params(statement, p.clone()),
        #[cfg(feature = "graphql")]
        (Language::Graphql, None) => session.execute_graphql(statement),
        #[cfg(not(feature = "graphql"))]
        (Language::Graphql, _) => {
            return Err(ServiceError::BadRequest(
                "graphql support not enabled in this build".to_string(),
            ));
        }

        // Gremlin
        #[cfg(feature = "gremlin")]
        (Language::Gremlin, Some(p)) => session.execute_gremlin_with_params(statement, p.clone()),
        #[cfg(feature = "gremlin")]
        (Language::Gremlin, None) => session.execute_gremlin(statement),
        #[cfg(not(feature = "gremlin"))]
        (Language::Gremlin, _) => {
            return Err(ServiceError::BadRequest(
                "gremlin support not enabled in this build".to_string(),
            ));
        }

        // SPARQL
        #[cfg(feature = "sparql")]
        (Language::Sparql, Some(p)) => session.execute_sparql_with_params(statement, p.clone()),
        #[cfg(feature = "sparql")]
        (Language::Sparql, None) => session.execute_sparql(statement),
        #[cfg(not(feature = "sparql"))]
        (Language::Sparql, _) => {
            return Err(ServiceError::BadRequest(
                "sparql support not enabled in this build".to_string(),
            ));
        }

        // SQL/PGQ
        #[cfg(feature = "sql-pgq")]
        (Language::SqlPgq, Some(p)) => session.execute_sql_with_params(statement, p.clone()),
        #[cfg(feature = "sql-pgq")]
        (Language::SqlPgq, None) => session.execute_sql(statement),
        #[cfg(not(feature = "sql-pgq"))]
        (Language::SqlPgq, _) => {
            return Err(ServiceError::BadRequest(
                "sql-pgq support not enabled in this build".to_string(),
            ));
        }
    };

    // The shared engine-error mapping: a permission error is Forbidden, a
    // write conflict TransactionConflict, a closed database Unavailable, a
    // timeout Timeout. A query's other failures stay BadRequest with their
    // message, internal kinds included, as before 0.6.
    result.map_err(|e| match ServiceError::from_engine(e) {
        ServiceError::Internal(msg) => ServiceError::BadRequest(msg),
        other => other,
    })
}

// ---------------------------------------------------------------------------
// Timeout + spawn_blocking
// ---------------------------------------------------------------------------

/// What is left before `deadline`, as the engine's query timeout (`None`: no
/// deadline). Past it the caller has had its timeout answer, so a statement
/// that waited that long for a thread or its session is refused before it starts.
pub fn time_left(deadline: Option<Instant>) -> Result<Option<Duration>, ServiceError> {
    match deadline.map(|d| d.saturating_duration_since(Instant::now())) {
        Some(left) if left.is_zero() => Err(ServiceError::Timeout),
        left => Ok(left),
    }
}

/// Run a blocking operation with optional timeout.
///
/// Uses `tokio::task::spawn_blocking` to avoid blocking the async runtime.
pub async fn run_with_timeout<F, T>(timeout: Option<Duration>, task: F) -> Result<T, ServiceError>
where
    F: FnOnce() -> Result<T, ServiceError> + Send + 'static,
    T: Send + 'static,
{
    let handle = tokio::task::spawn_blocking(task);

    if let Some(dur) = timeout
        && !dur.is_zero()
    {
        match tokio::time::timeout(dur, handle).await {
            Ok(Ok(result)) => result,
            Ok(Err(e)) => Err(ServiceError::Internal(e.to_string())),
            Err(_) => {
                tracing::warn!("query timed out after {dur:?}");
                Err(ServiceError::Timeout)
            }
        }
    } else {
        handle
            .await
            .map_err(|e| ServiceError::Internal(e.to_string()))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ServiceState;

    fn state() -> ServiceState {
        ServiceState::new_in_memory(300)
    }

    // -----------------------------------------------------------------------
    // execute: auto-commit queries
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn execute_simple_query() {
        let s = state();
        let qr = QueryService::execute(
            s.databases(),
            s.metrics(),
            "default",
            "MATCH (n) RETURN n LIMIT 1",
            None,
            None,
            None,
            RemotePolicy::default(),
            None,
        )
        .await
        .unwrap();
        assert_ne!(qr.columns, [] as [std::string::String; 0]);
    }

    #[tokio::test]
    async fn execute_not_found_database() {
        let s = state();
        let err = QueryService::execute(
            s.databases(),
            s.metrics(),
            "nonexistent",
            "MATCH (n) RETURN n",
            None,
            None,
            None,
            RemotePolicy::default(),
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ServiceError::NotFound(_)));
    }

    #[tokio::test]
    async fn execute_syntax_error() {
        let s = state();
        let err = QueryService::execute(
            s.databases(),
            s.metrics(),
            "default",
            "THIS IS NOT VALID GQL",
            None,
            None,
            None,
            RemotePolicy::default(),
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ServiceError::BadRequest(_)));
    }

    #[tokio::test]
    async fn execute_with_params() {
        let s = state();
        let mut params = HashMap::new();
        params.insert("x".to_string(), grafeo_common::Value::Int64(42));
        let qr = QueryService::execute(
            s.databases(),
            s.metrics(),
            "default",
            "RETURN $x AS val",
            None,
            Some(params),
            None,
            RemotePolicy::default(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(qr.columns, vec!["val"]);
        assert_eq!(qr.rows().len(), 1);
    }

    #[tokio::test]
    async fn execute_with_language_dispatch() {
        let s = state();
        // GQL is always available
        let qr = QueryService::execute(
            s.databases(),
            s.metrics(),
            "default",
            "MATCH (n) RETURN n LIMIT 0",
            Some("gql"),
            None,
            None,
            RemotePolicy::default(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(qr.rows().len(), 0);
    }

    #[tokio::test]
    async fn execute_records_success_metrics() {
        let s = state();
        QueryService::execute(
            s.databases(),
            s.metrics(),
            "default",
            "MATCH (n) RETURN n LIMIT 0",
            None,
            None,
            None,
            RemotePolicy::default(),
            None,
        )
        .await
        .unwrap();
        let rendered = s.metrics().render(0, 0, 0, 0, 0, None);
        assert!(rendered.contains("grafeo_queries_total{language=\"gql\"} 1"));
    }

    #[tokio::test]
    async fn execute_records_error_metrics() {
        let s = state();
        let _ = QueryService::execute(
            s.databases(),
            s.metrics(),
            "default",
            "THIS IS NOT VALID",
            None,
            None,
            None,
            RemotePolicy::default(),
            None,
        )
        .await;
        let rendered = s.metrics().render(0, 0, 0, 0, 0, None);
        assert!(rendered.contains("grafeo_query_errors_total{language=\"gql\"} 1"));
    }

    #[tokio::test]
    async fn execute_with_timeout() {
        let s = state();
        // A query that completes instantly should succeed even with a short timeout.
        let qr = QueryService::execute(
            s.databases(),
            s.metrics(),
            "default",
            "MATCH (n) RETURN n LIMIT 0",
            None,
            None,
            Some(Duration::from_secs(10)),
            RemotePolicy::default(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(qr.rows().len(), 0);
    }

    // -----------------------------------------------------------------------
    // begin_tx / tx_execute / commit / rollback
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn begin_tx_returns_session_id() {
        let s = state();
        let id = QueryService::begin_tx(
            s.databases(),
            s.sessions(),
            "default",
            RemotePolicy::default(),
            None,
            None,
        )
        .await
        .unwrap();
        assert_ne!(id, "");
    }

    #[tokio::test]
    async fn begin_tx_not_found_database() {
        let s = state();
        let err = QueryService::begin_tx(
            s.databases(),
            s.sessions(),
            "no_such_db",
            RemotePolicy::default(),
            None,
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ServiceError::NotFound(_)));
    }

    #[tokio::test]
    async fn tx_execute_then_commit() {
        let s = state();
        let id = QueryService::begin_tx(
            s.databases(),
            s.sessions(),
            "default",
            RemotePolicy::default(),
            None,
            None,
        )
        .await
        .unwrap();

        let qr = QueryService::tx_execute(
            s.sessions(),
            s.metrics(),
            &id,
            300,
            "CREATE (n:Person {name: 'Alice'}) RETURN n.name AS name",
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(qr.rows().len(), 1);

        QueryService::commit(s.sessions(), &id, 300, None)
            .await
            .unwrap();

        // Session should be removed after commit.
        let err = QueryService::commit(s.sessions(), &id, 300, None)
            .await
            .unwrap_err();
        assert!(matches!(err, ServiceError::SessionNotFound));
    }

    #[tokio::test]
    async fn tx_execute_then_rollback() {
        let s = state();
        let id = QueryService::begin_tx(
            s.databases(),
            s.sessions(),
            "default",
            RemotePolicy::default(),
            None,
            None,
        )
        .await
        .unwrap();

        QueryService::tx_execute(
            s.sessions(),
            s.metrics(),
            &id,
            300,
            "CREATE (n:Temp {val: 1})",
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();

        QueryService::rollback(s.sessions(), &id, 300, None)
            .await
            .unwrap();

        // Session should be removed after rollback.
        let err = QueryService::rollback(s.sessions(), &id, 300, None)
            .await
            .unwrap_err();
        assert!(matches!(err, ServiceError::SessionNotFound));
    }

    /// A write conflict rolls the whole transaction back: the writes before
    /// it are gone, a later statement is refused, and a rollback ends it.
    #[tokio::test]
    async fn a_write_conflict_rolls_the_transaction_back() {
        let s = state();
        let execute = async |query: &str| {
            QueryService::execute(
                s.databases(),
                s.metrics(),
                "default",
                query,
                None,
                None,
                None,
                RemotePolicy::default(),
                None,
            )
            .await
        };
        let begin = async || {
            QueryService::begin_tx(
                s.databases(),
                s.sessions(),
                "default",
                RemotePolicy::default(),
                None,
                None,
            )
            .await
            .unwrap()
        };
        let run = async |id: &str, query: &str| {
            QueryService::tx_execute(
                s.sessions(),
                s.metrics(),
                id,
                300,
                query,
                None,
                None,
                None,
                None,
            )
            .await
        };
        execute("INSERT (:Acct {id: 1})").await.unwrap();
        let tx = begin().await;
        let writer = begin().await;
        run(&tx, "INSERT (:Marker)").await.unwrap();
        run(&writer, "MATCH (n:Acct) SET n.v = 1").await.unwrap();

        let conflict = run(&tx, "MATCH (n:Acct) SET n.v = 2").await;
        assert!(
            matches!(conflict, Err(ServiceError::TransactionConflict(_))),
            "{conflict:?}"
        );
        let refused = run(&tx, "INSERT (:Marker)").await;
        assert!(
            matches!(refused, Err(ServiceError::TransactionRolledBack)),
            "{refused:?}"
        );
        QueryService::rollback(s.sessions(), &tx, 300, None)
            .await
            .unwrap();
        assert!(!s.sessions().exists(&tx));
        QueryService::commit(s.sessions(), &writer, 300, None)
            .await
            .unwrap();
        let markers = execute("MATCH (n:Marker) RETURN count(n)").await.unwrap();
        assert_eq!(markers.rows()[0][0], grafeo_common::Value::Int64(0));
    }

    #[tokio::test]
    async fn tx_execute_session_not_found() {
        let s = state();
        let err = QueryService::tx_execute(
            s.sessions(),
            s.metrics(),
            "nonexistent-session",
            300,
            "MATCH (n) RETURN n",
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ServiceError::SessionNotFound));
    }

    #[tokio::test]
    async fn commit_session_not_found() {
        let s = state();
        let err = QueryService::commit(s.sessions(), "bad-id", 300, None)
            .await
            .unwrap_err();
        assert!(matches!(err, ServiceError::SessionNotFound));
    }

    #[tokio::test]
    async fn rollback_session_not_found() {
        let s = state();
        let err = QueryService::rollback(s.sessions(), "bad-id", 300, None)
            .await
            .unwrap_err();
        assert!(matches!(err, ServiceError::SessionNotFound));
    }

    // -----------------------------------------------------------------------
    // batch_execute
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn batch_empty_returns_empty() {
        let s = state();
        let results = QueryService::batch_execute(
            s.databases(),
            s.metrics(),
            "default",
            vec![],
            None,
            RemotePolicy::default(),
            None,
        )
        .await
        .unwrap();
        assert!(results.is_empty());
    }

    #[tokio::test]
    async fn batch_single_query() {
        let s = state();
        let results = QueryService::batch_execute(
            s.databases(),
            s.metrics(),
            "default",
            vec![BatchQuery {
                statement: "MATCH (n) RETURN n LIMIT 0".to_string(),
                language: None,
                params: None,
            }],
            None,
            RemotePolicy::default(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 1);
    }

    #[tokio::test]
    async fn batch_multiple_queries() {
        let s = state();
        let results = QueryService::batch_execute(
            s.databases(),
            s.metrics(),
            "default",
            vec![
                BatchQuery {
                    statement: "CREATE (a:A {val: 1})".to_string(),
                    language: None,
                    params: None,
                },
                BatchQuery {
                    statement: "CREATE (b:B {val: 2})".to_string(),
                    language: None,
                    params: None,
                },
                BatchQuery {
                    statement: "MATCH (n) RETURN n.val AS v".to_string(),
                    language: None,
                    params: None,
                },
            ],
            None,
            RemotePolicy::default(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(results.len(), 3);
        // The third query should see both nodes created in the same transaction.
        assert_eq!(results[2].rows().len(), 2);
    }

    #[tokio::test]
    async fn batch_partial_failure_reports_index() {
        let s = state();
        let err = QueryService::batch_execute(
            s.databases(),
            s.metrics(),
            "default",
            vec![
                BatchQuery {
                    statement: "CREATE (a:A {val: 1})".to_string(),
                    language: None,
                    params: None,
                },
                BatchQuery {
                    statement: "NOT VALID GQL AT ALL".to_string(),
                    language: None,
                    params: None,
                },
            ],
            None,
            RemotePolicy::default(),
            None,
        )
        .await
        .unwrap_err();
        // Error message should reference the failing index.
        let msg = err.to_string();
        assert!(msg.contains("index 1"), "expected index in error: {msg}");
    }

    #[tokio::test]
    async fn batch_failure_rolls_back() {
        let s = state();
        // First, create a node so we have a known starting point.
        QueryService::execute(
            s.databases(),
            s.metrics(),
            "default",
            "CREATE (n:Counter {val: 0})",
            None,
            None,
            None,
            RemotePolicy::default(),
            None,
        )
        .await
        .unwrap();

        // Batch: mutate then fail. The mutation should be rolled back.
        let _ = QueryService::batch_execute(
            s.databases(),
            s.metrics(),
            "default",
            vec![
                BatchQuery {
                    statement: "CREATE (n:Counter {val: 99})".to_string(),
                    language: None,
                    params: None,
                },
                BatchQuery {
                    statement: "INVALID SYNTAX".to_string(),
                    language: None,
                    params: None,
                },
            ],
            None,
            RemotePolicy::default(),
            None,
        )
        .await;

        // Only the original node should exist (the batch was rolled back).
        let qr = QueryService::execute(
            s.databases(),
            s.metrics(),
            "default",
            "MATCH (n:Counter) RETURN n.val AS v",
            None,
            None,
            None,
            RemotePolicy::default(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(qr.rows().len(), 1);
    }

    #[tokio::test]
    async fn batch_not_found_database() {
        let s = state();
        let err = QueryService::batch_execute(
            s.databases(),
            s.metrics(),
            "nope",
            vec![BatchQuery {
                statement: "MATCH (n) RETURN n".to_string(),
                language: None,
                params: None,
            }],
            None,
            RemotePolicy::default(),
            None,
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ServiceError::NotFound(_)));
    }

    // -----------------------------------------------------------------------
    // dispatch (sync, for transport crates)
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn dispatch_gql() {
        let s = state();
        let entry = s.databases().get("default").unwrap();
        let session = entry.db().session();
        let qr =
            QueryService::dispatch(&session, "MATCH (n) RETURN n LIMIT 0", None, None).unwrap();
        assert_eq!(qr.rows().len(), 0);
    }

    #[tokio::test]
    async fn dispatch_syntax_error() {
        let s = state();
        let entry = s.databases().get("default").unwrap();
        let session = entry.db().session();
        let err = QueryService::dispatch(&session, "TOTALLY BROKEN", None, None).unwrap_err();
        assert!(matches!(err, ServiceError::BadRequest(_)));
    }

    /// Cypher and SPARQL bind their parameters like GQL does; both used to
    /// drop them (`Missing parameter: $x`, an unbound SPARQL variable).
    #[tokio::test]
    async fn dispatch_binds_parameters_in_every_language() {
        let s = state();
        let entry = s.databases().get("default").unwrap();
        let session = entry.db().session();
        let params = HashMap::from([("x".to_string(), grafeo_common::Value::Int64(41))]);
        let cases = [
            ("gql", "RETURN $x AS x", true),
            ("cypher", "RETURN $x AS x", cfg!(feature = "cypher")),
            (
                "sparql",
                "SELECT ?x WHERE { BIND($x AS ?x) }",
                cfg!(feature = "sparql"),
            ),
        ];
        for (language, statement, _) in cases.into_iter().filter(|case| case.2) {
            let qr = QueryService::dispatch(&session, statement, Some(language), Some(&params))
                .unwrap_or_else(|e| panic!("{language}: {e}"));
            let value = match &qr.rows()[0][0] {
                grafeo_common::Value::RdfTerm(term) => term.export_value(),
                other => other.clone(),
            };
            assert_eq!(value, grafeo_common::Value::Int64(41), "{language}");
        }
    }

    // -----------------------------------------------------------------------
    // get_session
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn get_session_not_found() {
        let s = state();
        let result = QueryService::get_session(s.sessions(), "no-such-id", 300);
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn get_session_after_begin() {
        let s = state();
        let id = QueryService::begin_tx(
            s.databases(),
            s.sessions(),
            "default",
            RemotePolicy::default(),
            None,
            None,
        )
        .await
        .unwrap();
        let session = QueryService::get_session(s.sessions(), &id, 300);
        assert!(session.is_ok());
    }

    // -----------------------------------------------------------------------
    // dispatch: permission denied -> Forbidden mapping
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn execute_write_with_read_only_identity_returns_forbidden() {
        let s = state();
        // Use a read-only identity to attempt a write operation.
        let identity = Identity::new("readonly-user", [grafeo_engine::auth::Role::ReadOnly]);
        let err = QueryService::execute(
            s.databases(),
            s.metrics(),
            "default",
            "CREATE (n:Test {val: 1})",
            None,
            None,
            None,
            RemotePolicy::default(),
            Some(identity),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, ServiceError::Forbidden(_)),
            "expected Forbidden, got: {err:?}"
        );
    }

    // -----------------------------------------------------------------------
    // run_with_timeout
    // -----------------------------------------------------------------------

    #[test]
    fn a_passed_deadline_leaves_no_time() {
        assert!(matches!(time_left(None), Ok(None)));
        let left = time_left(Some(Instant::now() + Duration::from_secs(60))).unwrap();
        assert!(left.is_some_and(|l| l > Duration::from_secs(50)));
        assert!(matches!(
            time_left(Some(Instant::now())),
            Err(ServiceError::Timeout)
        ));
    }

    #[tokio::test]
    async fn run_with_timeout_no_timeout() {
        let result = run_with_timeout(None, || Ok::<_, ServiceError>(42)).await;
        assert_eq!(result.unwrap(), 42);
    }

    #[tokio::test]
    async fn run_with_timeout_zero_duration() {
        // Zero duration should behave like no timeout.
        let result = run_with_timeout(Some(Duration::ZERO), || Ok::<_, ServiceError>(42)).await;
        assert_eq!(result.unwrap(), 42);
    }

    #[tokio::test]
    async fn run_with_timeout_generous_deadline() {
        let result = run_with_timeout(Some(Duration::from_secs(10)), || {
            Ok::<_, ServiceError>("fast")
        })
        .await;
        assert_eq!(result.unwrap(), "fast");
    }

    #[tokio::test]
    async fn run_with_timeout_propagates_error() {
        let result = run_with_timeout(None, || {
            Err::<(), _>(ServiceError::BadRequest("boom".to_string()))
        })
        .await;
        assert!(matches!(result.unwrap_err(), ServiceError::BadRequest(_)));
    }
}
