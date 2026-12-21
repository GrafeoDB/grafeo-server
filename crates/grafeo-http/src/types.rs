//! Request/response types for the Grafeo Server HTTP API.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub use grafeo_service::types::{
    CreateDatabaseRequest, DatabaseOptions, DatabaseSummary, DatabaseType, EnabledFeatures,
    StorageMode,
};

/// Search response wrapper.
#[derive(Serialize, ToSchema)]
pub struct SearchResponse {
    /// Search result hits ordered by relevance.
    pub hits: Vec<grafeo_service::types::SearchHit>,
}

#[derive(Deserialize, ToSchema)]
pub struct QueryRequest {
    /// The query string to execute.
    pub query: String,
    /// Optional query parameters (JSON object).
    #[serde(default)]
    pub params: Option<serde_json::Value>,
    /// Query language: "gql" (default), "cypher", "graphql", "gremlin", "sparql", "sql-pgq".
    /// Ignored by language-specific convenience endpoints.
    #[serde(default)]
    pub language: Option<String>,
    /// Target database name (defaults to "default").
    #[serde(default)]
    pub database: Option<String>,
    /// Per-query timeout in milliseconds, which may shorten the server's `--query-timeout` but not lengthen it
    /// (0 = the server's timeout).
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Serialize, ToSchema)]
pub struct QueryResponse {
    /// Column names from the result set.
    pub columns: Vec<String>,
    /// Result rows, each containing JSON-encoded values.
    pub rows: Vec<Vec<serde_json::Value>>,
    /// Time taken to execute the query in milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub execution_time_ms: Option<f64>,
    /// Number of rows scanned during query execution.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows_scanned: Option<u64>,
    /// GQLSTATUS code per ISO/IEC 39075 (e.g. "00000" for success).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gql_status: Option<String>,
    /// What the statement's writes changed. Omitted when it wrote nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counters: Option<grafeo_service::types::WriteCountersInfo>,
    /// The warnings the statement raised, each once, ordered by code; empty
    /// when it raised none.
    pub warnings: Vec<QueryWarning>,
}

/// A warning a statement raised: a completion condition of GQLSTATUS class
/// `01`, as the engine gives it.
#[derive(Serialize, ToSchema)]
pub struct QueryWarning {
    /// Its GQLSTATUS code, of class `01` (e.g. "01X01").
    pub code: String,
    /// "deprecation" for a form that still runs but is going away, "notice"
    /// for anything else; later engine releases may add kinds.
    pub kind: String,
    /// What it says, naming the replacement of a deprecated form.
    pub message: String,
}

#[derive(Deserialize, ToSchema)]
pub struct TxBeginRequest {
    /// Target database name (defaults to "default").
    #[serde(default)]
    pub database: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct TransactionResponse {
    /// Unique session identifier for the transaction.
    pub session_id: String,
    /// Transaction status: "open", "committed", or "rolled_back".
    pub status: String,
}

#[derive(Serialize, ToSchema)]
pub struct HealthResponse {
    /// Server status ("ok").
    pub status: String,
    /// Server version.
    pub version: String,
    /// Grafeo engine version.
    pub engine_version: String,
    /// Whether the server is using persistent storage.
    pub persistent: bool,
    /// Whether the server is in read-only mode.
    pub read_only: bool,
    /// Whether the server keeps backups (`--backup-dir`).
    pub backups: bool,
    /// Server uptime in seconds.
    pub uptime_seconds: u64,
    /// Number of active transaction sessions across all databases.
    pub active_sessions: usize,
    /// Compiled feature flags for this build.
    pub features: EnabledFeatures,
    /// How the server checks logins.
    pub auth: AuthStatus,
}

/// How the server checks logins, so a client knows what to offer.
#[derive(Serialize, ToSchema)]
pub struct AuthStatus {
    /// Whether the server checks credentials (a token, a Basic login or a
    /// token store is configured).
    pub credentials: bool,
    /// Whether a Basic login (`--auth-user` and `--auth-password`) can
    /// succeed. With credentials but no Basic login, a client signs in with
    /// a bearer token.
    pub basic: bool,
    /// Whether the server keeps API tokens, so `/admin/tokens` manages them.
    pub token_store: bool,
}

#[derive(Serialize, ToSchema)]
pub struct SystemResources {
    /// Total system RAM in bytes.
    pub total_memory_bytes: u64,
    /// Memory already allocated to existing databases.
    pub allocated_memory_bytes: u64,
    /// Max available for a new DB (80% system RAM - allocated).
    pub available_memory_bytes: u64,
    /// Disk space available at data_dir partition (None if no data_dir).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available_disk_bytes: Option<u64>,
    /// Whether persistent storage is available (data_dir is set).
    pub persistent_available: bool,
    /// Whether the server is in read-only mode.
    pub read_only: bool,
    /// Available database types based on compiled features.
    pub available_types: Vec<String>,
    /// Default values for database options.
    pub defaults: ResourceDefaults,
}

#[derive(Serialize, ToSchema)]
pub struct ResourceDefaults {
    /// Default memory limit in bytes (512 MB).
    pub memory_limit_bytes: u64,
    /// Default storage mode: `Persistent` on a server with a data directory,
    /// else `InMemory`.
    pub storage_mode: String,
    /// Default WAL enabled state: on with persistent storage.
    pub wal_enabled: bool,
    /// Default WAL durability mode.
    pub wal_durability: String,
    /// Default backward edges setting.
    pub backward_edges: bool,
    /// Deprecated since 0.6.1, removed in 0.7.0: the CPU count, which a new
    /// database records without effect.
    #[schema(deprecated)]
    pub threads: usize,
}

#[derive(Serialize, ToSchema)]
pub struct ListDatabasesResponse {
    /// List of all databases.
    pub databases: Vec<DatabaseSummary>,
}

#[derive(Serialize, ToSchema)]
pub struct DatabaseInfoResponse {
    /// Database name.
    pub name: String,
    /// Number of nodes.
    pub node_count: usize,
    /// Number of edges.
    pub edge_count: usize,
    /// Whether the database uses persistent storage.
    pub persistent: bool,
    /// Database version string from the engine.
    pub version: String,
    /// Whether WAL is enabled.
    pub wal_enabled: bool,
    /// Database type: "lpg", "rdf", "owl-schema", "rdfs-schema", "json-schema".
    pub database_type: String,
    /// Storage mode: "in-memory" or "persistent".
    pub storage_mode: String,
    /// Configured memory limit in bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_limit_bytes: Option<usize>,
    /// Whether backward edges are enabled.
    pub backward_edges: bool,
    /// Deprecated since 0.6.1, removed in 0.7.0: the thread count the
    /// database was created with, which has no effect.
    #[schema(deprecated)]
    pub threads: usize,
}

#[derive(Serialize, ToSchema)]
pub struct DatabaseStatsResponse {
    /// Database name.
    pub name: String,
    /// Number of nodes.
    pub node_count: usize,
    /// Number of edges.
    pub edge_count: usize,
    /// Number of distinct labels.
    pub label_count: usize,
    /// Number of distinct edge types.
    pub edge_type_count: usize,
    /// Number of distinct property keys.
    pub property_key_count: usize,
    /// Number of indexes.
    pub index_count: usize,
    /// Approximate memory usage in bytes.
    pub memory_bytes: usize,
    /// Approximate disk usage in bytes (persistent only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disk_bytes: Option<usize>,
}

#[derive(Serialize, ToSchema)]
pub struct DatabaseSchemaResponse {
    /// Database name.
    pub name: String,
    /// Node labels with counts.
    pub labels: Vec<LabelInfo>,
    /// Edge types with counts.
    pub edge_types: Vec<EdgeTypeInfo>,
    /// Property key names.
    pub property_keys: Vec<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct BatchQueryRequest {
    /// Array of queries to execute sequentially in a single transaction.
    pub queries: Vec<BatchQueryItem>,
    /// Target database name (defaults to "default").
    #[serde(default)]
    pub database: Option<String>,
    /// Overall timeout in milliseconds (0 = use server default).
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Deserialize, ToSchema)]
pub struct BatchQueryItem {
    /// The query string to execute.
    pub query: String,
    /// Query language: "gql" (default), "cypher", "graphql", "gremlin", "sparql", "sql-pgq".
    #[serde(default)]
    pub language: Option<String>,
    /// Optional query parameters (JSON object).
    #[serde(default)]
    pub params: Option<serde_json::Value>,
}

#[derive(Serialize, ToSchema)]
pub struct BatchQueryResponse {
    /// Results for each query, in order.
    pub results: Vec<QueryResponse>,
    /// Total execution time in milliseconds.
    pub total_execution_time_ms: f64,
}

// ---------------------------------------------------------------------------
// WebSocket message types
// ---------------------------------------------------------------------------

/// Client-to-server WebSocket message.
#[derive(Deserialize)]
#[serde(tag = "type")]
pub enum WsClientMessage {
    /// Execute a query (auto-commit).
    #[serde(rename = "query")]
    Query {
        /// Optional client-assigned ID for correlating responses.
        #[serde(default)]
        id: Option<String>,
        /// The query request payload.
        #[serde(flatten)]
        request: QueryRequest,
    },
    /// Application-level keepalive.
    #[serde(rename = "ping")]
    Ping,
    /// Subscribe to live change events for a database.
    ///
    /// Requires the `push-changefeed` server feature. Historical events since
    /// `since` are delivered first, then live events as they are committed,
    /// with no gap and no repeat between them.
    #[cfg(feature = "push-changefeed")]
    #[serde(rename = "subscribe")]
    Subscribe {
        /// Client-assigned subscription ID, echoed in all events for this sub.
        sub_id: String,
        /// Database name to subscribe to.
        db: String,
        /// Return events with epoch >= this value. Use 0 for full history.
        #[serde(default)]
        since: u64,
    },
    /// Cancel an active subscription.
    #[cfg(feature = "push-changefeed")]
    #[serde(rename = "unsubscribe")]
    Unsubscribe {
        /// The subscription ID to cancel.
        sub_id: String,
    },
}

/// Server-to-client WebSocket message.
#[derive(Serialize)]
#[serde(tag = "type")]
pub enum WsServerMessage {
    /// Query result.
    #[serde(rename = "result")]
    Result {
        /// Echoed from the client message, if provided.
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// The query response payload.
        #[serde(flatten)]
        response: QueryResponse,
    },
    /// Query error.
    #[serde(rename = "error")]
    Error {
        /// Echoed from the client message, if provided.
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// Error code (e.g. "bad_request", "not_found", "timeout").
        error: String,
        /// Human-readable error detail.
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// Pong response to a client ping.
    #[serde(rename = "pong")]
    Pong,
    /// Subscription confirmed.
    #[cfg(feature = "push-changefeed")]
    #[serde(rename = "subscribed")]
    Subscribed {
        /// Echoed from the `subscribe` message.
        sub_id: String,
    },
    /// Subscription cancelled.
    #[cfg(feature = "push-changefeed")]
    #[serde(rename = "unsubscribed")]
    Unsubscribed {
        /// Echoed from the `unsubscribe` message.
        sub_id: String,
    },
    /// A live change event from an active subscription.
    #[cfg(feature = "push-changefeed")]
    #[serde(rename = "change")]
    Change {
        /// Identifies the subscription that produced this event.
        sub_id: String,
        /// The change event payload.
        event: Box<grafeo_service::sync::ChangeEventDto>,
    },
}

#[derive(Serialize, ToSchema)]
pub struct LabelInfo {
    /// Label name.
    pub name: String,
    /// Number of nodes with this label.
    pub count: usize,
}

#[derive(Serialize, ToSchema)]
pub struct EdgeTypeInfo {
    /// Edge type name.
    pub name: String,
    /// Number of edges with this type.
    pub count: usize,
}
