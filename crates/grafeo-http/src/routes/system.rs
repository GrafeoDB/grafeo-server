//! System and health endpoints.

use axum::extract::{Json, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;

use crate::state::AppState;
use crate::types::{AuthStatus, HealthResponse, ResourceDefaults, SystemResources};

/// Check server health.
///
/// Returns server status, version info, and whether persistent storage is enabled.
#[utoipa::path(
    get,
    path = "/health",
    responses(
        (status = 200, description = "Server is healthy", body = HealthResponse),
    ),
    tag = "System"
)]
pub async fn health(State(state): State<AppState>) -> impl IntoResponse {
    let dbs = state.databases();
    #[cfg(feature = "auth")]
    let (credentials, basic, token_store) = state.auth().map_or((false, false, false), |auth| {
        (true, auth.basic_enabled(), auth.token_store().is_some())
    });
    #[cfg(not(feature = "auth"))]
    let (credentials, basic, token_store) = (false, false, false);
    Json(HealthResponse {
        status: "ok".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        engine_version: env!("GRAFEO_ENGINE_VERSION").to_string(),
        persistent: dbs.data_dir().is_some(),
        read_only: dbs.is_read_only(),
        backups: state.backup_dir().is_some(),
        uptime_seconds: state.uptime_secs(),
        active_sessions: state.sessions().active_count(),
        features: state.enabled_features().clone(),
        auth: AuthStatus {
            credentials,
            basic,
            token_store,
        },
    })
}

/// Readiness probe for orchestrators (e.g., Kubernetes).
///
/// Returns 200 when the server is ready to accept requests (default database
/// is accessible). Returns 503 when the server is starting up, mid-restore,
/// or otherwise unable to serve queries.
pub async fn readiness(State(state): State<AppState>) -> impl IntoResponse {
    // Check that the default database is accessible
    let dbs = state.databases();
    if dbs.get("default").is_none() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "status": "not_ready",
                "reason": "default database not available"
            })),
        );
    }

    (
        StatusCode::OK,
        Json(serde_json::json!({
            "status": "ready"
        })),
    )
}

/// Get system resource availability.
///
/// Returns total/available memory, disk space, available database types,
/// and default values for the create database dialog.
#[utoipa::path(
    get,
    path = "/system/resources",
    responses(
        (status = 200, description = "System resource info", body = SystemResources),
    ),
    tag = "System"
)]
pub async fn system_resources(State(state): State<AppState>) -> impl IntoResponse {
    use sysinfo::System;

    // 0 where sysinfo cannot read the system (unsupported platform or an IO error).
    let total_memory_bytes = System::new_all().map_or(0, |sys| sys.total_memory());
    let allocated_memory_bytes = state.databases().total_allocated_memory() as u64;
    let max_available = total_memory_bytes.saturating_mul(80) / 100;
    let available_memory_bytes = max_available.saturating_sub(allocated_memory_bytes);

    let available_disk_bytes = state.databases().data_dir().and_then(|dir| {
        let disks = sysinfo::Disks::new_with_refreshed_list().ok()?;
        let dir_canonical = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        disks
            .iter()
            .filter(|d| dir_canonical.starts_with(d.mount_point()))
            .max_by_key(|d| d.mount_point().as_os_str().len())
            .map(|d| d.available_space())
    });

    // A server with a data directory makes a persistent database by default,
    // with its write-ahead log on.
    let persistent_available = state.databases().data_dir().is_some();

    // Available types are determined by the server features passed through AppState.
    // The binary crate populates EnabledFeatures which we could inspect,
    // but for now just report the always-available types plus schema types
    // based on the features list.
    let features = state.enabled_features();
    let mut available_types = vec!["Lpg".to_string(), "Rdf".to_string()];
    if features.server.iter().any(|s| s == "owl-schema") {
        available_types.push("OwlSchema".to_string());
    }
    if features.server.iter().any(|s| s == "rdfs-schema") {
        available_types.push("RdfsSchema".to_string());
    }
    if features.server.iter().any(|s| s == "json-schema") {
        available_types.push("JsonSchema".to_string());
    }

    let num_cpus = std::thread::available_parallelism().map_or(1, |n| n.get());

    Json(SystemResources {
        total_memory_bytes,
        allocated_memory_bytes,
        available_memory_bytes,
        available_disk_bytes,
        persistent_available,
        read_only: state.databases().is_read_only(),
        available_types,
        defaults: ResourceDefaults {
            memory_limit_bytes: 512 * 1024 * 1024,
            storage_mode: if persistent_available {
                "Persistent"
            } else {
                "InMemory"
            }
            .to_string(),
            wal_enabled: persistent_available,
            wal_durability: "batch".to_string(),
            backward_edges: true,
            threads: num_cpus,
        },
    })
}

/// Prometheus-compatible metrics endpoint.
pub async fn metrics_endpoint(State(state): State<AppState>) -> impl IntoResponse {
    let dbs = state.databases();
    let db_list = dbs.list();
    let nodes_total: usize = db_list.iter().map(|d| d.node_count).sum();
    let edges_total: usize = db_list.iter().map(|d| d.edge_count).sum();
    let engine_metrics = dbs.engine_prometheus_metrics();

    let mut body = state.metrics().render(
        db_list.len(),
        nodes_total,
        edges_total,
        state.sessions().active_count(),
        state.uptime_secs(),
        engine_metrics.as_deref(),
    );
    if let Some(audit) = state.audit() {
        use std::fmt::Write as _;
        let _ = write!(
            body,
            "# HELP grafeo_audit_events_dropped_total Audit events dropped because the audit writer was behind.\n\
             # TYPE grafeo_audit_events_dropped_total counter\n\
             grafeo_audit_events_dropped_total {}\n",
            audit.dropped_events()
        );
    }

    (
        StatusCode::OK,
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        body,
    )
}
