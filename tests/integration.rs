#![cfg(feature = "http")]
//! Integration tests for the Grafeo Server HTTP API.
//!
//! Each test starts an in-memory server on an ephemeral port and uses reqwest
//! to exercise the endpoints.

use futures_util::{SinkExt, StreamExt};
use reqwest::Client;
use serde_json::{Value, json};
use std::net::SocketAddr;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite;

/// Boots an in-memory Grafeo server on an OS-assigned port.
/// Returns the base URL (e.g. "http://127.0.0.1:12345").
async fn spawn_server() -> String {
    spawn_server_from_state(grafeo_server::AppState::new_in_memory(300)).await
}

/// Boots a server from a pre-configured `AppState`.
///
/// Use this when you need to seed the database before the server starts
/// (e.g. to populate the CDC log via the direct API before testing sync).
async fn spawn_server_from_state(state: grafeo_server::AppState) -> String {
    let app = grafeo_server::router(state);

    #[cfg(feature = "studio")]
    let app = grafeo_studio::router().merge(app);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    format!("http://{addr}")
}

// ---------------------------------------------------------------------------
// Health
// ---------------------------------------------------------------------------

#[tokio::test]
async fn health_returns_ok() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "ok");
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(body["persistent"], false);
    assert!(body["uptime_seconds"].is_u64());
    assert!(body["active_sessions"].is_u64());
}

#[tokio::test]
async fn request_id_generated_when_absent() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(resp.status(), 200);

    let request_id = resp
        .headers()
        .get("x-request-id")
        .expect("missing x-request-id");
    // Should be a valid UUID v4
    let id_str = request_id.to_str().unwrap();
    assert_eq!(id_str.len(), 36); // UUID format: 8-4-4-4-12
}

#[tokio::test]
async fn request_id_preserved_when_provided() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/health"))
        .header("x-request-id", "my-custom-id-123")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let request_id = resp
        .headers()
        .get("x-request-id")
        .expect("missing x-request-id");
    assert_eq!(request_id.to_str().unwrap(), "my-custom-id-123");
}

// ---------------------------------------------------------------------------
// Auto-commit queries
// ---------------------------------------------------------------------------

#[tokio::test]
async fn query_create_and_match() {
    let base = spawn_server().await;
    let client = Client::new();

    // Create a node
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "CREATE (n:Person {name: 'Alice'}) RETURN n.name"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_ne!(
        body["columns"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );

    // Match it back
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n:Person) RETURN n.name"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    let rows = body["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][0], "Alice");
}

#[tokio::test]
async fn query_bad_syntax_returns_400() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "NOT VALID SYNTAX %%%"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "bad_request");
}

// ---------------------------------------------------------------------------
// Cypher convenience endpoint
// ---------------------------------------------------------------------------

#[tokio::test]
async fn cypher_endpoint_works() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/cypher"))
        .json(&json!({"query": "CREATE (n:Movie {title: 'The Matrix'}) RETURN n.title"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    let rows = body["rows"].as_array().unwrap();
    assert_ne!(rows.as_slice(), [] as [serde_json::Value; 0]);
}

/// `/cypher` binds `params`; it used to answer 400 `Missing parameter: $x`.
#[tokio::test]
async fn cypher_endpoint_binds_parameters() {
    let base = spawn_server().await;
    let resp = Client::new()
        .post(format!("{base}/cypher"))
        .json(&json!({"query": "RETURN $x AS x", "params": {"x": 41}}))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["rows"][0][0], 41, "{body}");
}

/// `/sparql` binds `params`; the variable used to stay unbound (null).
#[cfg(feature = "sparql")]
#[tokio::test]
async fn sparql_endpoint_binds_parameters() {
    let base = spawn_server().await;
    let resp = Client::new()
        .post(format!("{base}/sparql"))
        .json(&json!({"query": "SELECT ?x WHERE { BIND($x AS ?x) }", "params": {"x": 41}}))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["rows"][0][0]["$term"]["value"], "41", "{body}");
}

// ---------------------------------------------------------------------------
// Transaction lifecycle
// ---------------------------------------------------------------------------

#[tokio::test]
async fn transaction_commit() {
    let base = spawn_server().await;
    let client = Client::new();

    // Begin transaction
    let resp = client
        .post(format!("{base}/tx/begin"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "open");
    let session_id = body["session_id"].as_str().unwrap().to_string();

    // Create node within transaction
    let resp = client
        .post(format!("{base}/tx/query"))
        .header("X-Session-Id", &session_id)
        .json(&json!({"query": "CREATE (n:TxTest {val: 1}) RETURN n.val"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Commit
    let resp = client
        .post(format!("{base}/tx/commit"))
        .header("X-Session-Id", &session_id)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "committed");

    // Verify committed data is visible via auto-commit query
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n:TxTest) RETURN n.val"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    let rows = body["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn transaction_rollback() {
    let base = spawn_server().await;
    let client = Client::new();

    // Begin
    let resp = client
        .post(format!("{base}/tx/begin"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    let session_id = body["session_id"].as_str().unwrap().to_string();

    // Create node
    client
        .post(format!("{base}/tx/query"))
        .header("X-Session-Id", &session_id)
        .json(&json!({"query": "CREATE (n:RollbackTest {val: 99}) RETURN n.val"}))
        .send()
        .await
        .unwrap();

    // Rollback
    let resp = client
        .post(format!("{base}/tx/rollback"))
        .header("X-Session-Id", &session_id)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "rolled_back");

    // Verify data was NOT persisted
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n:RollbackTest) RETURN n.val"}))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    let rows = body["rows"].as_array().unwrap();
    assert_eq!(rows.as_slice(), [] as [serde_json::Value; 0]);
}

// ---------------------------------------------------------------------------
// Transaction error cases
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tx_query_without_session_header_returns_400() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/tx/query"))
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn tx_query_with_invalid_session_returns_404() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/tx/query"))
        .header("X-Session-Id", "nonexistent-id")
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn tx_commit_after_remove_returns_404() {
    let base = spawn_server().await;
    let client = Client::new();

    // Begin
    let resp = client
        .post(format!("{base}/tx/begin"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    let session_id = body["session_id"].as_str().unwrap().to_string();

    // Commit once
    client
        .post(format!("{base}/tx/commit"))
        .header("X-Session-Id", &session_id)
        .send()
        .await
        .unwrap();

    // Commit again - session already removed
    let resp = client
        .post(format!("{base}/tx/commit"))
        .header("X-Session-Id", &session_id)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

// ---------------------------------------------------------------------------
// Language convenience endpoints
// ---------------------------------------------------------------------------

#[tokio::test]
async fn gremlin_endpoint_works() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/gremlin"))
        .json(&json!({"query": "g.addV('Language').property('name', 'Gremlin')"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert!(body["columns"].as_array().is_some());
}

#[tokio::test]
async fn sparql_endpoint_works() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/sparql"))
        .json(&json!({"query": "SELECT ?s WHERE { ?s ?p ?o } LIMIT 1"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert!(body["columns"].as_array().is_some());
}

// ---------------------------------------------------------------------------
// OpenAPI / Swagger UI
// ---------------------------------------------------------------------------

#[tokio::test]
async fn openapi_marks_the_threads_option_deprecated() {
    let base = spawn_server().await;
    let body: Value = Client::new()
        .get(format!("{base}/api/openapi.json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    for schema in [
        "DatabaseOptions",
        "ResourceDefaults",
        "DatabaseInfoResponse",
    ] {
        assert_eq!(
            body["components"]["schemas"][schema]["properties"]["threads"]["deprecated"], true,
            "{schema}"
        );
    }
}

#[tokio::test]
async fn openapi_json_returns_valid_spec() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/api/openapi.json"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    // OpenAPI 3.1.x spec
    assert!(body["openapi"].as_str().unwrap().starts_with("3.1"));
    assert_eq!(body["info"]["title"], "Grafeo Server API");
    assert_eq!(body["info"]["version"], env!("CARGO_PKG_VERSION"));

    // Check that all expected paths are present
    let paths = body["paths"].as_object().unwrap();
    assert!(paths.contains_key("/query"));
    assert!(paths.contains_key("/cypher"));
    assert!(paths.contains_key("/graphql"));
    assert!(paths.contains_key("/gremlin"));
    assert!(paths.contains_key("/sparql"));
    assert!(paths.contains_key("/health"));
    assert!(paths.contains_key("/tx/begin"));
    assert!(paths.contains_key("/tx/query"));
    assert!(paths.contains_key("/tx/commit"));
    assert!(paths.contains_key("/tx/rollback"));
    assert!(paths.contains_key("/db"));
    assert!(paths.contains_key("/db/{name}"));
    assert!(paths.contains_key("/db/{name}/stats"));
    assert!(paths.contains_key("/db/{name}/schema"));
}

#[tokio::test]
async fn swagger_ui_serves_html() {
    let base = spawn_server().await;
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
        .unwrap();

    let resp = client
        .get(format!("{base}/api/docs/"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let content_type = resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(content_type.contains("text/html"));
}

/// Swagger UI and the OpenAPI document load without credentials, so a
/// token-only server's docs open in a browser. The document names the
/// credentials the server takes, for Swagger UI's Authorize button, and the
/// API itself stays closed.
#[cfg(feature = "auth")]
#[tokio::test]
async fn api_docs_open_without_credentials_and_name_them() {
    let client = Client::new();
    let doc = |base: String| {
        let client = client.clone();
        async move {
            let resp = client
                .get(format!("{base}/api/openapi.json"))
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), 200);
            resp.json::<Value>().await.unwrap()
        }
    };

    let token_only = spawn_server_with_auth("secret-token").await;
    let resp = client
        .get(format!("{token_only}/api/docs/"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body = doc(token_only.clone()).await;
    let schemes = &body["components"]["securitySchemes"];
    assert_eq!(schemes["bearer"]["type"], "http", "{schemes}");
    assert_eq!(schemes["bearer"]["scheme"], "bearer", "{schemes}");
    assert!(schemes.get("basic").is_none(), "{schemes}");
    assert_eq!(body["security"], json!([{"bearer": []}]));
    let resp = client.get(format!("{token_only}/db")).send().await.unwrap();
    assert_eq!(resp.status(), 401, "the API stays closed");

    let basic = spawn_server_with_basic_auth("admin", "secret").await;
    let body = doc(basic).await;
    assert_eq!(
        body["components"]["securitySchemes"]["basic"]["scheme"],
        "basic"
    );
    assert_eq!(body["security"], json!([{"bearer": []}, {"basic": []}]));

    // A server without credentials asks for none
    let body = doc(spawn_server().await).await;
    assert!(body.get("security").is_none(), "{}", body["security"]);
}

// ---------------------------------------------------------------------------
// Example query validation
// ---------------------------------------------------------------------------
// These tests ensure that example queries shown in the README and Sidebar
// actually work against the engine. If the engine's query syntax changes,
// these tests will catch it.

#[tokio::test]
async fn readme_examples_gql() {
    let base = spawn_server().await;
    let client = Client::new();

    // GQL INSERT
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:Person {name: 'Alice', age: 30})"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // GQL MATCH
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (p:Person) RETURN p.name, p.age"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"][0][0], "Alice");
    assert_eq!(body["rows"][0][1], 30);
}

#[tokio::test]
async fn readme_examples_cypher() {
    let base = spawn_server().await;
    let client = Client::new();

    // Seed data
    client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:Person {name: 'Test'})"}))
        .send()
        .await
        .unwrap();

    // Cypher count
    let resp = client
        .post(format!("{base}/cypher"))
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_ne!(
        body["rows"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
}

#[tokio::test]
async fn readme_examples_graphql() {
    let base = spawn_server().await;
    let client = Client::new();

    // Seed data
    client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:Person {name: 'Alice', age: 30})"}))
        .send()
        .await
        .unwrap();

    // GraphQL
    let resp = client
        .post(format!("{base}/graphql"))
        .json(&json!({"query": "{ Person { name age } }"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"][0][0], "Alice");
}

#[tokio::test]
async fn readme_examples_gremlin() {
    let base = spawn_server().await;
    let client = Client::new();

    // Seed data
    client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:Person {name: 'Alice'})"}))
        .send()
        .await
        .unwrap();

    // Gremlin
    let resp = client
        .post(format!("{base}/gremlin"))
        .json(&json!({"query": "g.V().hasLabel('Person').values('name')"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"][0][0], "Alice");
}

#[tokio::test]
async fn readme_examples_sparql() {
    let base = spawn_server().await;
    let client = Client::new();

    // SPARQL INSERT DATA (RDF triple store, separate from property graph)
    let resp = client
        .post(format!("{base}/sparql"))
        .json(&json!({"query": "PREFIX foaf: <http://xmlns.com/foaf/0.1/> PREFIX ex: <http://example.org/> INSERT DATA { ex:alice a foaf:Person . ex:alice foaf:name \"Alice\" }"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // SPARQL SELECT
    let resp = client
        .post(format!("{base}/sparql"))
        .json(&json!({"query": "PREFIX foaf: <http://xmlns.com/foaf/0.1/> SELECT ?name WHERE { ?p a foaf:Person . ?p foaf:name ?name }"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(
        body["rows"][0][0],
        json!({"$term": {"type": "literal", "value": "Alice"}}),
        "{body}"
    );
}

#[tokio::test]
async fn sidebar_examples() {
    let base = spawn_server().await;
    let client = Client::new();

    // Seed data
    client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:Person {name: 'Alice', age: 30})"}))
        .send()
        .await
        .unwrap();

    // "All nodes": MATCH (n) RETURN n LIMIT 25
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n) RETURN n LIMIT 25"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_ne!(
        body["rows"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );

    // "Count nodes": MATCH (n) RETURN count(n)
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert!(body["rows"][0][0].as_i64().unwrap() >= 1);

    // "Node labels": MATCH (n) RETURN DISTINCT labels(n)
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n) RETURN DISTINCT labels(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // "Find by name": MATCH (p:Person {name: 'Alice'}) RETURN p
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (p:Person {name: 'Alice'}) RETURN p"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_ne!(
        body["rows"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
    // The Cypher versions the Studio runs in a Cypher tab
    for query in [
        "CREATE (:Person {name: 'Richard Hendricks'})-[:KNOWS]->(:Person {name: 'Jared Dunn'})",
        "MATCH (n) RETURN n LIMIT 25",
        "MATCH (a)-[r]->(b) RETURN a, r, b LIMIT 25",
        "MATCH (n) RETURN count(n) AS nodes",
        "MATCH (n) RETURN DISTINCT labels(n) AS labels",
        "MATCH (p:Person {name: 'Richard Hendricks'})-[r]-(other) RETURN p, r, other",
    ] {
        let resp = client
            .post(format!("{base}/query"))
            .json(&json!({"query": query, "language": "cypher"}))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            200,
            "{query}: {}",
            resp.text().await.unwrap()
        );
    }
}

// ---------------------------------------------------------------------------
// UI redirect
// ---------------------------------------------------------------------------

#[tokio::test]
async fn root_redirects_to_studio() {
    let base = spawn_server().await;
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let resp = client.get(&base).send().await.unwrap();
    assert_eq!(resp.status(), 308); // Permanent redirect
    assert_eq!(resp.headers().get("location").unwrap(), "/studio/");
}

// ---------------------------------------------------------------------------
// Database management
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_databases_returns_default() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client.get(format!("{base}/db")).send().await.unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    let dbs = body["databases"].as_array().unwrap();
    assert_eq!(dbs.len(), 1);
    assert_eq!(dbs[0]["name"], "default");
}

#[tokio::test]
async fn create_and_delete_database() {
    let base = spawn_server().await;
    let client = Client::new();

    // Create
    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({"name": "testdb"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["name"], "testdb");
    assert_eq!(body["node_count"], 0);

    // List should show 2 databases
    let resp = client.get(format!("{base}/db")).send().await.unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["databases"].as_array().unwrap().len(), 2);

    // Delete
    let resp = client
        .delete(format!("{base}/db/testdb"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // List should show 1 database
    let resp = client.get(format!("{base}/db")).send().await.unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["databases"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn cannot_delete_default_database() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .delete(format!("{base}/db/default"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn create_duplicate_database_returns_409() {
    let base = spawn_server().await;
    let client = Client::new();

    client
        .post(format!("{base}/db"))
        .json(&json!({"name": "dup"}))
        .send()
        .await
        .unwrap();

    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({"name": "dup"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 409);
}

#[tokio::test]
async fn query_on_specific_database() {
    let base = spawn_server().await;
    let client = Client::new();

    // Create a second database
    client
        .post(format!("{base}/db"))
        .json(&json!({"name": "other"}))
        .send()
        .await
        .unwrap();

    // Insert into "other" database
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:Widget {name: 'Gear'})", "database": "other"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Query "other" database
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (w:Widget) RETURN w.name", "database": "other"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"][0][0], "Gear");

    // Default database should NOT have the widget
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (w:Widget) RETURN w.name"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(
        body["rows"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
}

#[tokio::test]
async fn database_info_stats_schema() {
    let base = spawn_server().await;
    let client = Client::new();

    // Seed some data
    client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:Person {name: 'Alice'})"}))
        .send()
        .await
        .unwrap();

    // Info
    let resp = client
        .get(format!("{base}/db/default"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["name"], "default");
    assert!(body["node_count"].as_u64().unwrap() >= 1);

    // Stats
    let resp = client
        .get(format!("{base}/db/default/stats"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert!(body["memory_bytes"].is_u64());

    // Schema
    let resp = client
        .get(format!("{base}/db/default/schema"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert!(body["labels"].as_array().is_some());
}

#[tokio::test]
async fn transaction_on_specific_database() {
    let base = spawn_server().await;
    let client = Client::new();

    // Create a second database
    client
        .post(format!("{base}/db"))
        .json(&json!({"name": "txdb"}))
        .send()
        .await
        .unwrap();

    // Begin transaction on "txdb"
    let resp = client
        .post(format!("{base}/tx/begin"))
        .json(&json!({"database": "txdb"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    let session_id = body["session_id"].as_str().unwrap().to_string();

    // Execute within transaction
    let resp = client
        .post(format!("{base}/tx/query"))
        .header("X-Session-Id", &session_id)
        .json(&json!({"query": "CREATE (n:TxItem {val: 42}) RETURN n.val"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Commit
    let resp = client
        .post(format!("{base}/tx/commit"))
        .header("X-Session-Id", &session_id)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Verify data is in "txdb"
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n:TxItem) RETURN n.val", "database": "txdb"}))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"][0][0], 42);

    // Verify data is NOT in default
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n:TxItem) RETURN n.val"}))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(
        body["rows"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
}

// ---------------------------------------------------------------------------
// Database creation options (v0.2.0)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn create_database_with_options() {
    let base = spawn_server().await;
    let client = Client::new();

    // Create with explicit type and options
    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({
            "name": "custom-db",
            "database_type": "Lpg",
            "storage_mode": "InMemory",
            "options": {
                "memory_limit_bytes": 128 * 1024 * 1024,
                "backward_edges": false,
                "wal_enabled": false
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["name"], "custom-db");
    assert_eq!(body["database_type"], "lpg");

    // Verify info endpoint reflects settings
    let resp = client
        .get(format!("{base}/db/custom-db"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["database_type"], "lpg");
    assert_eq!(body["storage_mode"], "in-memory");
    assert_eq!(body["backward_edges"], false);
}

#[tokio::test]
async fn create_rdf_database() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({
            "name": "rdf-store",
            "database_type": "Rdf"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["database_type"], "rdf");

    // SPARQL should work on an RDF database
    let resp = client
        .post(format!("{base}/sparql"))
        .json(&json!({
            "query": "SELECT ?s WHERE { ?s ?p ?o } LIMIT 1",
            "database": "rdf-store"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // List should show type badge
    let resp = client.get(format!("{base}/db")).send().await.unwrap();
    let body: Value = resp.json().await.unwrap();
    let dbs = body["databases"].as_array().unwrap();
    let rdf_db = dbs.iter().find(|d| d["name"] == "rdf-store").unwrap();
    assert_eq!(rdf_db["database_type"], "rdf");
}

#[tokio::test]
async fn persistent_rejected_without_data_dir() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({
            "name": "persist-fail",
            "storage_mode": "Persistent"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);

    let body: Value = resp.json().await.unwrap();
    assert!(body["detail"].as_str().unwrap().contains("data-dir"));
}

#[tokio::test]
async fn system_resources_endpoint() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/system/resources"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert!(body["total_memory_bytes"].as_u64().unwrap() > 0);
    assert!(body["available_memory_bytes"].as_u64().unwrap() > 0);
    assert_eq!(body["persistent_available"], false); // in-memory server

    let types = body["available_types"].as_array().unwrap();
    assert!(types.iter().any(|t| t == "Lpg"));

    // Defaults should be present
    let defaults = &body["defaults"];
    assert!(defaults["memory_limit_bytes"].as_u64().unwrap() > 0);
    assert_eq!(defaults["backward_edges"], true);
    assert!(defaults["threads"].as_u64().unwrap() > 0);
    assert_eq!(defaults["storage_mode"], "InMemory");
    assert_eq!(defaults["wal_enabled"], false);
}

/// On a server with a data directory a new database is persistent unless
/// asked otherwise: the Studio's New database dialog sends these defaults
/// as they are.
#[tokio::test]
async fn a_persistent_server_defaults_new_databases_to_persistent() {
    let (base, _data, _backups) = spawn_server_with_backup().await;
    let client = Client::new();
    let body: Value = client
        .get(format!("{base}/system/resources"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let defaults = &body["defaults"];
    assert_eq!(defaults["storage_mode"], "Persistent", "{body}");
    assert_eq!(defaults["wal_enabled"], true, "{body}");

    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({
            "name": "kept",
            "database_type": "Lpg",
            "storage_mode": defaults["storage_mode"],
            "options": {
                "memory_limit_bytes": defaults["memory_limit_bytes"],
                "wal_enabled": defaults["wal_enabled"],
                "wal_durability": defaults["wal_durability"],
                "backward_edges": defaults["backward_edges"],
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let info: Value = client
        .get(format!("{base}/db/kept"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info["storage_mode"], "persistent", "{info}");
    assert_eq!(info["persistent"], true, "{info}");
    assert_eq!(info["wal_enabled"], true, "{info}");
}

#[tokio::test]
async fn system_resources_updates_after_create_delete() {
    let base = spawn_server().await;
    let client = Client::new();

    // Get initial allocated memory
    let resp = client
        .get(format!("{base}/system/resources"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    let initial_allocated = body["allocated_memory_bytes"].as_u64().unwrap();

    // Create a new database
    client
        .post(format!("{base}/db"))
        .json(&json!({"name": "alloc-test"}))
        .send()
        .await
        .unwrap();

    // Allocated memory should increase
    let resp = client
        .get(format!("{base}/system/resources"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    let after_create = body["allocated_memory_bytes"].as_u64().unwrap();
    assert!(after_create > initial_allocated);

    // Delete the database
    client
        .delete(format!("{base}/db/alloc-test"))
        .send()
        .await
        .unwrap();

    // Allocated memory should go back down
    let resp = client
        .get(format!("{base}/system/resources"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    let after_delete = body["allocated_memory_bytes"].as_u64().unwrap();
    assert_eq!(after_delete, initial_allocated);
}

#[tokio::test]
async fn database_info_includes_new_fields() {
    let base = spawn_server().await;
    let client = Client::new();

    // Default database should have all new metadata fields
    let resp = client
        .get(format!("{base}/db/default"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["database_type"], "lpg");
    assert_eq!(body["storage_mode"], "in-memory");
    assert_eq!(body["backward_edges"], true);
    assert!(body["threads"].is_u64());
}

#[tokio::test]
async fn create_with_wal_durability_options() {
    let base = spawn_server().await;
    let client = Client::new();

    // Create with WAL durability option - creation should succeed
    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({
            "name": "wal-test",
            "options": {
                "wal_durability": "sync"
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Verify the database was created and is queryable
    let resp = client
        .get(format!("{base}/db/wal-test"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["name"], "wal-test");
}

#[tokio::test]
async fn create_with_invalid_durability_returns_400() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({
            "name": "bad-wal",
            "options": {
                "wal_durability": "invalid-mode"
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn openapi_includes_system_resources_path() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/api/openapi.json"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();

    let paths = body["paths"].as_object().unwrap();
    assert!(paths.contains_key("/system/resources"));
}

// ---------------------------------------------------------------------------
// Compression
// ---------------------------------------------------------------------------

#[tokio::test]
async fn gzip_compression_when_requested() {
    let base = spawn_server().await;
    let client = Client::builder().gzip(true).build().unwrap();

    let resp = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    // reqwest transparently decompresses; just verify the response is valid
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "ok");
}

// ---------------------------------------------------------------------------
// Metrics
// ---------------------------------------------------------------------------

#[tokio::test]
async fn metrics_endpoint_returns_prometheus_format() {
    let base = spawn_server().await;
    let client = Client::new();

    // Run a query so counters have data
    client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();

    let resp = client.get(format!("{base}/metrics")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    let ct = resp
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(ct.contains("text/plain"));

    let body = resp.text().await.unwrap();
    assert!(body.contains("grafeo_databases_total"));
    assert!(body.contains("grafeo_uptime_seconds"));
    assert!(body.contains("grafeo_active_sessions_total"));
    assert!(body.contains("grafeo_queries_total{language=\"gql\"}"));
}

// ---------------------------------------------------------------------------
// Query Timeout
// ---------------------------------------------------------------------------

#[tokio::test]
async fn query_with_timeout_ms_succeeds() {
    let base = spawn_server().await;
    let client = Client::new();

    // Large timeout: should succeed
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n) RETURN count(n)", "timeout_ms": 60000}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn query_with_timeout_zero_takes_the_server_timeout() {
    let base = spawn_server().await;
    let client = Client::new();

    // timeout_ms: 0 runs under the server's timeout
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n) RETURN count(n)", "timeout_ms": 0}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

// ---------------------------------------------------------------------------
// Authentication (feature-gated)
// ---------------------------------------------------------------------------

#[cfg(feature = "auth")]
async fn spawn_server_with_auth(token: &str) -> String {
    let state = grafeo_server::AppState::new_in_memory_with_auth(300, token.to_string());
    let app = grafeo_server::router(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    format!("http://{addr}")
}

#[cfg(feature = "auth")]
#[tokio::test]
async fn auth_required_when_configured() {
    let base = spawn_server_with_auth("secret-token").await;
    let client = Client::new();

    // No token -> 401
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);

    // Wrong token -> 401
    let resp = client
        .post(format!("{base}/query"))
        .header("Authorization", "Bearer wrong")
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);

    // Correct token -> 200
    let resp = client
        .post(format!("{base}/query"))
        .header("Authorization", "Bearer secret-token")
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[cfg(feature = "auth")]
#[tokio::test]
async fn health_exempt_from_auth() {
    let base = spawn_server_with_auth("secret-token").await;
    let client = Client::new();

    let resp = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    // A Kubernetes readiness probe sends no token either
    let resp = client.get(format!("{base}/ready")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
}

#[cfg(feature = "auth")]
#[tokio::test]
async fn metrics_need_the_token_when_auth_is_on() {
    let base = spawn_server_with_auth("secret-token").await;
    let client = Client::new();

    let resp = client.get(format!("{base}/metrics")).send().await.unwrap();
    assert_eq!(resp.status(), 401, "--public-metrics opens it");
    let resp = client
        .get(format!("{base}/metrics"))
        .bearer_auth("secret-token")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[cfg(feature = "auth")]
#[tokio::test]
async fn no_auth_when_not_configured() {
    let base = spawn_server().await;
    let client = Client::new();

    // Standard spawn_server has no auth, so it should work without token
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[cfg(feature = "auth")]
#[tokio::test]
async fn api_key_auth_works() {
    let base = spawn_server_with_auth("secret-token").await;
    let client = Client::new();

    // X-API-Key header accepted
    let resp = client
        .post(format!("{base}/query"))
        .header("X-API-Key", "secret-token")
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Wrong API key -> 401
    let resp = client
        .post(format!("{base}/query"))
        .header("X-API-Key", "wrong-key")
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);
}

#[cfg(feature = "auth")]
async fn spawn_server_with_basic_auth(user: &str, password: &str) -> String {
    let state = grafeo_server::AppState::new_in_memory_with_basic_auth(
        300,
        user.to_string(),
        password.to_string(),
    );
    let app = grafeo_server::router(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    format!("http://{addr}")
}

#[cfg(feature = "auth")]
#[tokio::test]
async fn basic_auth_works() {
    let base = spawn_server_with_basic_auth("admin", "s3cret").await;
    let client = Client::new();

    // No auth -> 401
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);

    // Correct Basic auth -> 200
    use base64::Engine as _;
    let creds = base64::engine::general_purpose::STANDARD.encode("admin:s3cret");
    let resp = client
        .post(format!("{base}/query"))
        .header("Authorization", format!("Basic {creds}"))
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[cfg(feature = "auth")]
#[tokio::test]
async fn basic_auth_wrong_password_returns_401() {
    let base = spawn_server_with_basic_auth("admin", "s3cret").await;
    let client = Client::new();

    use base64::Engine as _;
    let creds = base64::engine::general_purpose::STANDARD.encode("admin:wrong");
    let resp = client
        .post(format!("{base}/query"))
        .header("Authorization", format!("Basic {creds}"))
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 401);
}

#[cfg(feature = "auth")]
#[tokio::test]
async fn basic_auth_exempt_paths() {
    let base = spawn_server_with_basic_auth("admin", "s3cret").await;
    let client = Client::new();

    // Health is always exempt
    let resp = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(resp.status(), 200);

    // Metrics needs the credentials too (open only with --public-metrics)
    let resp = client.get(format!("{base}/metrics")).send().await.unwrap();
    assert_eq!(resp.status(), 401);
    let resp = client
        .get(format!("{base}/metrics"))
        .basic_auth("admin", Some("s3cret"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

// ---------------------------------------------------------------------------
// Batch queries
// ---------------------------------------------------------------------------

#[tokio::test]
async fn batch_query_empty() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/batch"))
        .json(&json!({"queries": []}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["results"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn batch_query_multiple_writes() {
    let base = spawn_server().await;
    let client = Client::new();

    // Batch: create two nodes, then count
    let resp = client
        .post(format!("{base}/batch"))
        .json(&json!({
            "queries": [
                {"query": "CREATE (n:BatchTest {name: 'Alice'})"},
                {"query": "CREATE (n:BatchTest {name: 'Bob'})"},
                {"query": "MATCH (n:BatchTest) RETURN count(n) AS cnt"}
            ],
            "language": "cypher"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 3);

    // The third query should see both nodes (same transaction)
    assert_eq!(results[2]["rows"][0][0], 2);
}

#[tokio::test]
async fn batch_query_rolls_back_on_error() {
    let base = spawn_server().await;
    let client = Client::new();

    // First: create a node via normal query
    client
        .post(format!("{base}/query"))
        .json(&json!({"query": "CREATE (n:Survivor {id: 1})"}))
        .send()
        .await
        .unwrap();

    // Batch: create a node, then fail with bad syntax
    let resp = client
        .post(format!("{base}/batch"))
        .json(&json!({
            "queries": [
                {"query": "CREATE (n:Ghost {id: 99})"},
                {"query": "THIS IS NOT VALID SYNTAX"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    let body: Value = resp.json().await.unwrap();
    assert!(body["detail"].as_str().unwrap().contains("index 1"));

    // Ghost node should not exist (rolled back)
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n:Ghost) RETURN count(n) AS cnt"}))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"][0][0], 0);
}

#[tokio::test]
async fn batch_query_on_specific_database() {
    let base = spawn_server().await;
    let client = Client::new();

    // Create a database
    client
        .post(format!("{base}/db"))
        .json(&json!({"name": "batch_test_db"}))
        .send()
        .await
        .unwrap();

    // Batch on that database
    let resp = client
        .post(format!("{base}/batch"))
        .json(&json!({
            "queries": [
                {"query": "CREATE (n:X {val: 42})"},
                {"query": "MATCH (n:X) RETURN n.val AS v"}
            ],
            "database": "batch_test_db"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["results"][1]["rows"][0][0], 42);
}

// ---------------------------------------------------------------------------
// Rate limiting
// ---------------------------------------------------------------------------

async fn spawn_server_with_rate_limit(max_requests: u64) -> String {
    let state = grafeo_server::AppState::new_in_memory_with_rate_limit(
        300,
        max_requests,
        std::time::Duration::from_secs(60),
    );
    let app = grafeo_server::router(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    format!("http://{addr}")
}

#[tokio::test]
async fn rate_limit_returns_429_when_exceeded() {
    let base = spawn_server_with_rate_limit(3).await;
    let client = Client::new();

    // First 3 requests should succeed
    for _ in 0..3 {
        let resp = client.get(format!("{base}/health")).send().await.unwrap();
        assert_eq!(resp.status(), 200);
    }

    // 4th request should be rate-limited
    let resp = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(resp.status(), 429);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "too_many_requests");
}

#[tokio::test]
async fn rate_limit_disabled_when_zero() {
    // Default spawn_server has rate_limit = 0 (disabled)
    let base = spawn_server().await;
    let client = Client::new();

    // Many requests should all succeed
    for _ in 0..20 {
        let resp = client.get(format!("{base}/health")).send().await.unwrap();
        assert_eq!(resp.status(), 200);
    }
}

// ---------------------------------------------------------------------------
// WebSocket
// ---------------------------------------------------------------------------

#[tokio::test]
async fn websocket_query() {
    let base = spawn_server().await;
    let ws_url = base.replace("http://", "ws://") + "/ws";

    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url)
        .await
        .expect("WebSocket connect failed");

    // Send a query
    let msg = json!({
        "type": "query",
        "id": "q1",
        "query": "MATCH (n) RETURN count(n)"
    });
    ws.send(tungstenite::Message::Text(msg.to_string().into()))
        .await
        .unwrap();

    // Receive result
    let reply = ws.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "result");
    assert_eq!(body["id"], "q1");
    assert!(body["columns"].is_array());
    assert!(body["rows"].is_array());
}

#[tokio::test]
async fn websocket_ping_pong() {
    let base = spawn_server().await;
    let ws_url = base.replace("http://", "ws://") + "/ws";

    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    ws.send(tungstenite::Message::Text(
        json!({"type": "ping"}).to_string().into(),
    ))
    .await
    .unwrap();

    let reply = ws.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "pong");
}

#[tokio::test]
async fn websocket_bad_message() {
    let base = spawn_server().await;
    let ws_url = base.replace("http://", "ws://") + "/ws";

    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    ws.send(tungstenite::Message::Text("not json".into()))
        .await
        .unwrap();

    let reply = ws.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "error");
    assert_eq!(body["error"], "bad_request");
}

#[cfg(feature = "auth")]
#[tokio::test]
async fn websocket_auth_required() {
    let base = spawn_server_with_auth("secret-token").await;
    let ws_url = base.replace("http://", "ws://") + "/ws";

    // Without auth header → upgrade should fail with 401
    let result = tokio_tungstenite::connect_async(&ws_url).await;
    assert!(result.is_err());
}

// ---------------------------------------------------------------------------
// CALL Procedures (v0.2.4)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn call_procedures_list_via_gql() {
    let base = spawn_server().await;
    let client = Client::new();

    // List all available procedures
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "CALL grafeo.procedures() YIELD name, description"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    let columns = body["columns"].as_array().unwrap();
    assert!(columns.iter().any(|c| c == "name"));
    assert!(columns.iter().any(|c| c == "description"));

    let rows = body["rows"].as_array().unwrap();
    assert!(!rows.is_empty(), "should list at least one procedure");

    // Verify known algorithms are present
    let names: Vec<&str> = rows.iter().filter_map(|r| r[0].as_str()).collect();
    assert!(
        names.contains(&"grafeo.pagerank"),
        "pagerank should be registered"
    );
    assert!(names.contains(&"grafeo.bfs"), "bfs should be registered");
    assert!(
        names.contains(&"grafeo.connected_components"),
        "wcc should be registered"
    );
}

#[tokio::test]
async fn call_pagerank_via_gql() {
    let base = spawn_server().await;
    let client = Client::new();

    // Seed a small graph via Cypher
    client
        .post(format!("{base}/cypher"))
        .json(&json!({"query": "CREATE (:Page {name: 'A'})-[:LINKS_TO]->(:Page {name: 'B'})-[:LINKS_TO]->(:Page {name: 'C'})"}))
        .send()
        .await
        .unwrap();

    // Run PageRank via CALL (GQL)
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "CALL grafeo.pagerank({damping: 0.85, max_iterations: 20}) YIELD node_id, score"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    let columns = body["columns"].as_array().unwrap();
    assert!(columns.iter().any(|c| c == "node_id"));
    assert!(columns.iter().any(|c| c == "score"));

    let rows = body["rows"].as_array().unwrap();
    assert!(
        !rows.is_empty(),
        "pagerank should return results for seeded graph"
    );
}

#[tokio::test]
async fn call_connected_components_via_cypher() {
    let base = spawn_server().await;
    let client = Client::new();

    // Seed graph with two components
    client
        .post(format!("{base}/cypher"))
        .json(&json!({"query": "CREATE (:Node {name: 'A'})-[:EDGE]->(:Node {name: 'B'})"}))
        .send()
        .await
        .unwrap();
    client
        .post(format!("{base}/cypher"))
        .json(&json!({"query": "CREATE (:Node {name: 'C'})"}))
        .send()
        .await
        .unwrap();

    // Run WCC via CALL (Cypher)
    let resp = client
        .post(format!("{base}/cypher"))
        .json(&json!({"query": "CALL grafeo.connected_components() YIELD node_id, component_id"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    let columns = body["columns"].as_array().unwrap();
    assert!(columns.iter().any(|c| c == "node_id"));
    assert!(columns.iter().any(|c| c == "component_id"));

    let rows = body["rows"].as_array().unwrap();
    assert!(rows.len() >= 3, "should return a row per node");
}

#[tokio::test]
async fn call_unknown_procedure_returns_400() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "CALL grafeo.nonexistent_algorithm() YIELD x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

// ---------------------------------------------------------------------------
// SQL/PGQ endpoint (v0.2.4)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sql_endpoint_call_procedures() {
    let base = spawn_server().await;
    let client = Client::new();

    // List procedures via SQL/PGQ endpoint
    let resp = client
        .post(format!("{base}/sql"))
        .json(&json!({"query": "CALL grafeo.procedures() YIELD name, description"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    let rows = body["rows"].as_array().unwrap();
    assert_ne!(rows.as_slice(), [] as [serde_json::Value; 0]);
}

#[tokio::test]
async fn sql_pgq_via_query_language_field() {
    let base = spawn_server().await;
    let client = Client::new();

    // Use the /query endpoint with language: "sql-pgq"
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({
            "query": "CALL grafeo.procedures() YIELD name, description",
            "language": "sql-pgq"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_ne!(
        body["rows"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
}

#[tokio::test]
async fn openapi_includes_sql_path() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/api/openapi.json"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();

    let paths = body["paths"].as_object().unwrap();
    assert!(paths.contains_key("/sql"));
}

#[tokio::test]
async fn metrics_tracks_sql_pgq() {
    let base = spawn_server().await;
    let client = Client::new();

    // Run a SQL/PGQ query
    client
        .post(format!("{base}/sql"))
        .json(&json!({"query": "CALL grafeo.procedures() YIELD name"}))
        .send()
        .await
        .unwrap();

    // Check metrics include sql-pgq counter
    let resp = client.get(format!("{base}/metrics")).send().await.unwrap();
    let body = resp.text().await.unwrap();
    assert!(body.contains("language=\"sql-pgq\""));
}

// ---------------------------------------------------------------------------
// GQL Wire Protocol (v0.3.0)
// ---------------------------------------------------------------------------

/// Boots an in-memory Grafeo server with both HTTP and GWP (gRPC) ports.
/// Returns `(http_base_url, gwp_endpoint)`.
#[cfg(feature = "gwp")]
async fn spawn_server_with_gwp() -> (String, String) {
    use grafeo_service::types::EnabledFeatures;

    let service = grafeo_service::ServiceState::new_in_memory(300);
    let features = EnabledFeatures {
        languages: vec![],
        engine: vec![],
        server: vec!["gwp".to_string()],
    };
    let state = grafeo_server::AppState::new(service, vec![], features);
    let app = grafeo_server::router(state.clone());

    // HTTP
    let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr: SocketAddr = http_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            http_listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    // GWP (gRPC)
    let gwp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gwp_addr: SocketAddr = gwp_listener.local_addr().unwrap();
    // Drop the listener so tonic can bind the same port
    drop(gwp_listener);
    let backend = grafeo_gwp::GrafeoBackend::new(state.service().clone());
    tokio::spawn(async move {
        gwp::server::GqlServer::start(backend, gwp_addr)
            .await
            .unwrap();
    });
    // Give the gRPC server a moment to bind
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    (format!("http://{http_addr}"), format!("http://{gwp_addr}"))
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_session_create_and_close() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;

    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .expect("GWP connect failed");

    let session = conn
        .create_session()
        .await
        .expect("GWP create_session failed");

    let session_id = session.session_id().to_owned();
    assert!(!session_id.is_empty(), "session ID should not be empty");

    session.close().await.expect("GWP close_session failed");
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_execute_query() {
    let (http, gwp_endpoint) = spawn_server_with_gwp().await;
    let http_client = Client::new();

    // Seed data via HTTP (Cypher CREATE)
    let resp = http_client
        .post(format!("{http}/cypher"))
        .json(&json!({"query": "CREATE (:GwpTest {name: 'Alice'})-[:KNOWS]->(:GwpTest {name: 'Bob'})"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Query via GWP
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();

    let mut cursor = session
        .execute(
            "MATCH (n:GwpTest) RETURN n.name ORDER BY n.name",
            std::collections::HashMap::new(),
        )
        .await
        .expect("GWP execute failed");

    let columns = cursor.column_names().await.unwrap();
    assert!(!columns.is_empty(), "should have column names");

    let rows = cursor.collect_rows().await.unwrap();
    assert_eq!(rows.len(), 2, "should find 2 GwpTest nodes");

    session.close().await.unwrap();
}

#[cfg(all(feature = "gwp", feature = "text-index"))]
#[tokio::test]
async fn gwp_call_grafeo_search_text() {
    let (http, gwp_endpoint) = spawn_server_with_gwp().await;
    let http_client = Client::new();

    // Seed text-indexable data via HTTP (same pattern as gwp_execute_query).
    let resp = http_client
        .post(format!("{http}/cypher"))
        .json(&json!({
            "query": "CREATE (:Doc {body: 'the quick brown fox'}), (:Doc {body: 'lazy dog naps'})"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "{}", resp.text().await.unwrap());

    // Create a text index via HTTP (no GWP admin path for this in scope).
    let idx = http_client
        .post(format!("{http}/admin/default/index"))
        .json(&json!({ "type": "text", "label": "Doc", "property": "body" }))
        .send()
        .await
        .unwrap();
    assert_eq!(idx.status(), 200, "{}", idx.text().await.unwrap());

    // Execute the search procedure via GWP.
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();

    let mut cursor = session
        .execute(
            "CALL grafeo.search.text('Doc', 'body', 'fox') YIELD node_id, score RETURN node_id, score",
            std::collections::HashMap::new(),
        )
        .await
        .expect("GWP execute of search.text failed");

    let rows = cursor.collect_rows().await.unwrap();
    assert!(!rows.is_empty(), "expected at least one match for 'fox'");

    session.close().await.unwrap();
}

/// Serves `service` over GWP alone; returns its endpoint.
#[cfg(feature = "gwp")]
async fn serve_gwp(service: grafeo_service::ServiceState) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    drop(listener);
    let backend = grafeo_gwp::GrafeoBackend::new(service);
    tokio::spawn(async move {
        gwp::server::GqlServer::start(backend, addr).await.unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    format!("http://{addr}")
}

/// A GWP search error answers with the gRPC status of its kind, as
/// `/search/*` answers with the HTTP status of its kind; every one was
/// `NOT_FOUND`, a database being restored included.
#[cfg(all(feature = "gwp", feature = "vector-index"))]
#[tokio::test]
async fn gwp_search_errors_keep_their_status() {
    let service = grafeo_service::ServiceState::new_in_memory(300);
    let endpoint = serve_gwp(service.clone()).await;
    let conn = gwp::client::GqlConnection::connect(&endpoint)
        .await
        .unwrap();
    let mut search = conn.create_search_client();
    let mut code_of = async |graph: &str| {
        let params =
            gwp::server::VectorSearchParams::new(graph, "Doc", "embedding", vec![0.1, 0.2], 3);
        match search.vector_search(params).await {
            Err(gwp::error::GqlError::Grpc(status)) => status.code(),
            other => panic!("{graph}: {other:?}"),
        }
    };

    assert_eq!(code_of("nowhere").await, tonic::Code::NotFound);
    // No vector index on Doc.embedding: the engine refuses the request.
    assert_eq!(code_of("default").await, tonic::Code::InvalidArgument);
    let default = service.databases().get("default").unwrap();
    assert!(default.set_restoring());
    assert_eq!(code_of("default").await, tonic::Code::Unavailable);
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_transaction_commit() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;

    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();

    // Begin transaction, create a node, commit
    let mut tx = session.begin_transaction().await.unwrap();
    let mut cursor = tx
        .execute(
            "CREATE (:TxTest {val: 42})",
            std::collections::HashMap::new(),
        )
        .await
        .unwrap();
    let _ = cursor.collect_rows().await.unwrap();
    tx.commit().await.unwrap();

    // Verify committed data is visible
    let mut cursor = session
        .execute(
            "MATCH (n:TxTest) RETURN n.val",
            std::collections::HashMap::new(),
        )
        .await
        .unwrap();
    let rows = cursor.collect_rows().await.unwrap();
    assert_eq!(rows.len(), 1, "committed node should be visible");

    session.close().await.unwrap();
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_health_reports_gwp_feature() {
    let (http, _gwp) = spawn_server_with_gwp().await;
    let client = Client::new();

    let resp = client.get(format!("{http}/health")).send().await.unwrap();
    let body: Value = resp.json().await.unwrap();

    let server_features = body["features"]["server"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect::<Vec<_>>();
    assert!(
        server_features.contains(&"gwp"),
        "health should report gwp feature; got: {server_features:?}"
    );
}

// ---------------------------------------------------------------------------
// GWP Database Lifecycle (v0.4.1)
// ---------------------------------------------------------------------------

/// Opens a GWP connection and a session on it.
#[cfg(feature = "gwp")]
async fn gwp_session(endpoint: &str) -> (gwp::client::GqlConnection, gwp::client::GqlSession) {
    let conn = gwp::client::GqlConnection::connect(endpoint).await.unwrap();
    let session = conn.create_session().await.unwrap();
    (conn, session)
}

/// The names of a catalog listing.
#[cfg(feature = "gwp")]
fn graph_names(graphs: &[gwp::server::GraphInfo]) -> Vec<String> {
    graphs.iter().map(|g| g.name.clone()).collect()
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_catalog_lists_the_graphs_of_the_database() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let (conn, mut session) = gwp_session(&gwp_endpoint).await;
    let mut catalog = conn.create_catalog_client();

    assert!(
        catalog.list_graphs("default").await.unwrap().is_empty(),
        "no named graphs yet"
    );
    session
        .execute_simple("CREATE GRAPH made_by_gql")
        .await
        .unwrap();
    assert_eq!(
        graph_names(&catalog.list_graphs("default").await.unwrap()),
        vec!["made_by_gql"],
        "the catalog and GQL statements share one namespace"
    );
    session.close().await.unwrap();
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_catalog_create_and_drop_graph() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let (conn, mut session) = gwp_session(&gwp_endpoint).await;
    let mut catalog = conn.create_catalog_client();

    let info = catalog
        .create_graph(gwp_graph("g1", false, false))
        .await
        .unwrap();
    assert_eq!(info.name, "g1");
    assert_eq!(info.node_count, 0);
    assert_eq!(info.graph_type, "lpg", "the graph has its database's model");

    session.set_graph("g1").await.unwrap();
    session.execute_simple("INSERT (:InG1)").await.unwrap();
    let info = catalog.get_graph_info("default", "g1").await.unwrap();
    assert_eq!(info.node_count, 1);

    assert!(catalog.drop_graph("default", "g1", false).await.unwrap());
    assert!(catalog.list_graphs("default").await.unwrap().is_empty());
    session.close().await.unwrap();
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_catalog_follows_the_session_database() {
    let (http, gwp_endpoint) = spawn_server_with_gwp().await;
    http_create_db(&http, "other").await;
    let (conn, mut session) = gwp_session(&gwp_endpoint).await;
    session.set_parameter("_database", "other").await.unwrap();

    let mut in_session = session.catalog();
    in_session
        .create_graph(gwp_graph("in_other", false, false))
        .await
        .unwrap();
    assert_eq!(
        graph_names(&in_session.list_graphs("default").await.unwrap()),
        vec!["in_other"]
    );

    let mut without_session = conn.create_catalog_client();
    assert!(
        without_session
            .list_graphs("default")
            .await
            .unwrap()
            .is_empty(),
        "a catalog call without a session sees the default database"
    );

    let resp = Client::new()
        .get(format!("{http}/db/other/graphs"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert!(body.to_string().contains("in_other"), "{body}");
    session.close().await.unwrap();
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_catalog_create_graph_as_copy_of() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let (conn, mut session) = gwp_session(&gwp_endpoint).await;
    let mut catalog = conn.create_catalog_client();

    catalog
        .create_graph(gwp_graph("src", false, false))
        .await
        .unwrap();
    session.set_graph("src").await.unwrap();
    session
        .execute_simple("INSERT (:A)-[:R]->(:B)")
        .await
        .unwrap();

    let mut config = gwp_graph("copy", false, false);
    config.copy_of = Some("src".to_string());
    let info = catalog.create_graph(config).await.unwrap();
    assert_eq!(info.node_count, 2, "COPY OF holds the source's data");
    assert_eq!(info.edge_count, 1);
    session.close().await.unwrap();
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_catalog_refuses_database_options() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut catalog = conn.create_catalog_client();

    let mut config = gwp_graph("opts", false, false);
    config.storage_mode = "persistent".to_string();
    let err = catalog.create_graph(config).await.unwrap_err();
    assert_eq!(grpc_code(&err), tonic::Code::InvalidArgument);

    let mut config = gwp_graph("opts", false, false);
    config.memory_limit_bytes = Some(1 << 30);
    let err = catalog.create_graph(config).await.unwrap_err();
    assert_eq!(grpc_code(&err), tonic::Code::InvalidArgument);
    assert!(catalog.list_graphs("default").await.unwrap().is_empty());
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_catalog_duplicate_and_missing_graphs() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut catalog = conn.create_catalog_client();

    catalog
        .create_graph(gwp_graph("dup", false, false))
        .await
        .unwrap();
    let err = catalog
        .create_graph(gwp_graph("dup", false, false))
        .await
        .unwrap_err();
    assert_eq!(grpc_code(&err), tonic::Code::AlreadyExists);

    let err = catalog
        .drop_graph("default", "nope", false)
        .await
        .unwrap_err();
    assert_eq!(grpc_code(&err), tonic::Code::NotFound);
    let err = catalog.get_graph_info("default", "nope").await.unwrap_err();
    assert_eq!(grpc_code(&err), tonic::Code::NotFound);
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_list_schemas() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut catalog_client = conn.create_catalog_client();
    catalog_client
        .create_graph(gwp_graph("counted", false, false))
        .await
        .unwrap();

    let schemas = catalog_client.list_schemas().await.unwrap();
    assert_eq!(schemas.len(), 1);
    assert_eq!(schemas[0].name, "default");
    assert_eq!(schemas[0].graph_count, 1);
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_schema_operations() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;

    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut catalog_client = conn.create_catalog_client();

    // Creating a new schema should succeed.
    catalog_client
        .create_schema("analytics", false)
        .await
        .unwrap();

    // Creating it again with if_not_exists should succeed (no-op).
    catalog_client
        .create_schema("analytics", true)
        .await
        .unwrap();

    // Dropping it should succeed.
    let dropped = catalog_client
        .drop_schema("analytics", false)
        .await
        .unwrap();
    assert!(dropped);

    // Dropping nonexistent schema without if_exists should fail.
    let result = catalog_client.drop_schema("nonexistent", false).await;
    assert!(result.is_err());

    // Dropping nonexistent schema with if_exists should succeed (no-op).
    let dropped = catalog_client
        .drop_schema("nonexistent", true)
        .await
        .unwrap();
    assert!(!dropped);
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_graph_type_stubs() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;

    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut catalog_client = conn.create_catalog_client();

    // list_graph_types returns empty
    let types = catalog_client.list_graph_types("default").await.unwrap();
    assert!(types.is_empty());

    // create_graph_type returns error
    let result = catalog_client
        .create_graph_type("default", "MyType", false, false)
        .await;
    assert!(result.is_err());

    // drop_graph_type returns error
    let result = catalog_client
        .drop_graph_type("default", "MyType", false)
        .await;
    assert!(result.is_err());
}

// ---------------------------------------------------------------------------
// Admin endpoints (v0.4.3)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn admin_stats_returns_valid_response() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/admin/default/stats"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["name"], "default");
    assert_eq!(body["node_count"], 0);
    assert_eq!(body["edge_count"], 0);
    assert!(body["memory_bytes"].is_u64());
}

#[tokio::test]
async fn admin_stats_not_found() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/admin/nonexistent/stats"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn admin_wal_status_in_memory() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/admin/default/wal"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["enabled"], false);
    assert!(body["current_epoch"].is_u64());
}

#[tokio::test]
async fn admin_wal_checkpoint_succeeds() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/default/wal/checkpoint"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["success"], true);
}

#[tokio::test]
async fn admin_write_snapshot_in_memory_errors() {
    let base = spawn_server().await;
    let client = Client::new();

    // In-memory server: snapshot will fail (no file manager), but endpoint exists.
    let resp = client
        .post(format!("{base}/admin/default/snapshot"))
        .send()
        .await
        .unwrap();
    // Should not be 404 (endpoint exists), expect 400 or 500 depending on features.
    assert_ne!(resp.status(), 404);
}

#[tokio::test]
async fn admin_write_snapshot_not_found() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/nonexistent/snapshot"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn admin_validate_clean_database() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/admin/default/validate"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["valid"], true);
    assert_eq!(
        body["errors"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
}

#[tokio::test]
async fn admin_create_and_drop_property_index() {
    let base = spawn_server().await;
    let client = Client::new();

    // Create index
    let resp = client
        .post(format!("{base}/admin/default/index"))
        .json(&json!({"type": "property", "property": "name"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["created"], true);

    // Drop index
    let resp = client
        .delete(format!("{base}/admin/default/index"))
        .json(&json!({"type": "property", "property": "name"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["dropped"], true);

    // Drop again: should return false
    let resp = client
        .delete(format!("{base}/admin/default/index"))
        .json(&json!({"type": "property", "property": "name"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["dropped"], false);
}

#[tokio::test]
async fn admin_stats_after_data_insertion() {
    let base = spawn_server().await;
    let client = Client::new();

    // Insert data (two separate known-good INSERT statements)
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:Person {name: 'Alice'})"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:Person {name: 'Bob'})"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Stats should reflect the data
    let resp = client
        .get(format!("{base}/admin/default/stats"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["node_count"], 2);
    assert!(body["label_count"].as_u64().unwrap() >= 1);
}

#[tokio::test]
async fn openapi_includes_admin_and_search_paths() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/api/openapi.json"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();

    let paths = body["paths"].as_object().unwrap();
    assert!(paths.contains_key("/admin/{db}/stats"));
    assert!(paths.contains_key("/admin/{db}/wal"));
    assert!(paths.contains_key("/admin/{db}/wal/checkpoint"));
    assert!(paths.contains_key("/admin/{db}/validate"));
    assert!(paths.contains_key("/admin/{db}/index"));
    assert!(paths.contains_key("/search/vector"));
    assert!(paths.contains_key("/search/text"));
    assert!(paths.contains_key("/search/hybrid"));
    assert!(paths.contains_key("/admin/{db}/memory"));
    assert!(paths.contains_key("/db/{name}/graphs"));
    assert!(paths.contains_key("/db/{name}/graphs/{graph}"));
}

// ---------------------------------------------------------------------------
// Search endpoints (v0.4.3): feature-dependent stubs
// ---------------------------------------------------------------------------

#[tokio::test]
async fn search_vector_requires_database() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/search/vector"))
        .json(&json!({
            "database": "nonexistent",
            "label": "Document",
            "property": "embedding",
            "query_vector": [0.1, 0.2, 0.3],
            "k": 5
        }))
        .send()
        .await
        .unwrap();
    // Should return 400 (feature disabled) or 404 (db not found)
    assert!(resp.status() == 400 || resp.status() == 404);
}

#[tokio::test]
async fn search_text_requires_database() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/search/text"))
        .json(&json!({
            "database": "nonexistent",
            "label": "Document",
            "property": "content",
            "query": "hello world",
            "k": 5
        }))
        .send()
        .await
        .unwrap();
    assert!(resp.status() == 400 || resp.status() == 404);
}

// ---------------------------------------------------------------------------
// GWP Admin operations (v0.4.3)
// ---------------------------------------------------------------------------

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_admin_stats() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;

    let channel = tonic::transport::Channel::from_shared(gwp_endpoint)
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut admin_client = gwp::proto::admin_service_client::AdminServiceClient::new(channel);

    let resp = admin_client
        .get_graph_stats(gwp::proto::GetGraphStatsRequest {
            graph: "default".to_string(),
            session_id: String::new(),
        })
        .await
        .unwrap()
        .into_inner();

    assert_eq!(resp.node_count, 0);
    assert_eq!(resp.edge_count, 0);
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_admin_wal_status() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;

    let channel = tonic::transport::Channel::from_shared(gwp_endpoint)
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut admin_client = gwp::proto::admin_service_client::AdminServiceClient::new(channel);

    let resp = admin_client
        .wal_status(gwp::proto::WalStatusRequest {
            graph: "default".to_string(),
            session_id: String::new(),
        })
        .await
        .unwrap()
        .into_inner();

    assert!(!resp.enabled);
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_admin_validate() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;

    let channel = tonic::transport::Channel::from_shared(gwp_endpoint)
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut admin_client = gwp::proto::admin_service_client::AdminServiceClient::new(channel);

    let resp = admin_client
        .validate(gwp::proto::ValidateRequest {
            graph: "default".to_string(),
            session_id: String::new(),
        })
        .await
        .unwrap()
        .into_inner();

    assert!(resp.valid);
    assert_eq!(resp.errors, [] as [gwp::proto::ValidationError; 0]);
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_admin_create_index() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;

    let channel = tonic::transport::Channel::from_shared(gwp_endpoint)
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut admin_client = gwp::proto::admin_service_client::AdminServiceClient::new(channel);

    // Create a property index
    admin_client
        .create_index(gwp::proto::CreateIndexRequest {
            graph: "default".to_string(),
            index: Some(gwp::proto::create_index_request::Index::PropertyIndex(
                gwp::proto::PropertyIndexDef {
                    property: "name".to_string(),
                },
            )),
            session_id: String::new(),
        })
        .await
        .unwrap();

    // Drop the index
    let resp = admin_client
        .drop_index(gwp::proto::DropIndexRequest {
            graph: "default".to_string(),
            index: Some(gwp::proto::drop_index_request::Index::PropertyIndex(
                gwp::proto::PropertyIndexDef {
                    property: "name".to_string(),
                },
            )),
            session_id: String::new(),
        })
        .await
        .unwrap()
        .into_inner();

    assert!(resp.existed);
}

// ===========================================================================
// Bolt v5 protocol integration tests
// ===========================================================================

#[cfg(feature = "bolt")]
async fn spawn_server_with_bolt() -> (String, SocketAddr) {
    use grafeo_service::types::EnabledFeatures;

    let service = grafeo_service::ServiceState::new_in_memory(300);
    let features = EnabledFeatures {
        languages: vec![],
        engine: vec![],
        server: vec!["bolt".to_string()],
    };
    let state = grafeo_server::AppState::new(service, vec![], features);
    let app = grafeo_server::router(state.clone());

    // HTTP
    let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_addr: SocketAddr = http_listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            http_listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    // Bolt
    let bolt_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bolt_addr: SocketAddr = bolt_listener.local_addr().unwrap();
    drop(bolt_listener);
    let backend =
        grafeo_boltr::GrafeoBackend::new(state.service().clone()).with_advertise_addr(bolt_addr);
    tokio::spawn(async move {
        grafeo_boltr::serve(backend, bolt_addr, grafeo_boltr::BoltrOptions::default())
            .await
            .unwrap();
    });
    // Give the Bolt server time to bind
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    (format!("http://{http_addr}"), bolt_addr)
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_connect_and_authenticate() {
    let (_http, bolt_addr) = spawn_server_with_bolt().await;

    let session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .expect("Bolt connect failed");

    assert_eq!(session.version(), (5, 4));

    session.close().await.expect("Bolt close failed");
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_execute_query() {
    let (http, bolt_addr) = spawn_server_with_bolt().await;
    let http_client = Client::new();

    // Seed data via HTTP
    let resp = http_client
        .post(format!("{http}/cypher"))
        .json(&json!({"query": "CREATE (:BoltTest {name: 'Alice'})-[:KNOWS]->(:BoltTest {name: 'Bob'})"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Query via Bolt
    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();

    let result = session
        .run("MATCH (n:BoltTest) RETURN n.name ORDER BY n.name")
        .await
        .expect("Bolt query failed");

    assert_eq!(result.columns, vec!["n.name"]);
    assert_eq!(result.records.len(), 2);

    session.close().await.unwrap();
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_paths_keep_the_direction_of_their_relationships() {
    let (_http, bolt_addr) = spawn_server_with_bolt().await;
    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();
    let _ = session
        .run("CREATE (:Stop {n: 1})-[:TO]->(:Stop {n: 2})<-[:TO]-(:Stop {n: 3})")
        .await
        .unwrap();
    for (path, indices) in [
        ("(:Stop {n: 1})-[:TO]->()<-[:TO]-()", vec![1, 1, -2, 2]),
        ("(:Stop {n: 2})<-[:TO]-(:Stop {n: 1})", vec![-1, 1]),
        ("(:Stop {n: 2})-[:TO]-(:Stop {n: 3})", vec![-1, 1]),
    ] {
        let result = session
            .run(&format!("MATCH p = {path} RETURN p"))
            .await
            .unwrap();
        let boltr::types::BoltValue::Path(found) = &result.records[0][0] else {
            panic!("no path: {:?}", result.records);
        };
        assert_eq!(found.indices, indices, "{path}");
    }

    session.close().await.unwrap();
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_transaction_commit() {
    let (_http, bolt_addr) = spawn_server_with_bolt().await;

    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();

    // Begin transaction, create a node, commit
    session.begin().await.unwrap();
    let _ = session.run("CREATE (:BoltTxTest {val: 42})").await.unwrap();
    session.commit().await.unwrap();

    // Verify committed data is visible
    let result = session
        .run("MATCH (n:BoltTxTest) RETURN n.val")
        .await
        .unwrap();
    assert_eq!(result.records.len(), 1);

    session.close().await.unwrap();
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_transaction_rollback() {
    let (_http, bolt_addr) = spawn_server_with_bolt().await;

    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();

    // Begin transaction, create a node, rollback
    session.begin().await.unwrap();
    let _ = session.run("CREATE (:BoltRbTest {val: 99})").await.unwrap();
    session.rollback().await.unwrap();

    // Verify rolled-back data is NOT visible
    let result = session
        .run("MATCH (n:BoltRbTest) RETURN n.val")
        .await
        .unwrap();
    assert_eq!(result.records.len(), 0);

    session.close().await.unwrap();
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_reset_from_failed() {
    let (_http, bolt_addr) = spawn_server_with_bolt().await;

    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();

    // Cause a failure with bad syntax
    let err = session.run("THIS IS NOT VALID SYNTAX").await;
    assert!(err.is_err(), "bad syntax should fail");

    // RESET to recover
    session.reset().await.expect("RESET should succeed");

    // Should be able to run queries again
    let result = session.run("MATCH (n) RETURN n LIMIT 1").await.unwrap();
    assert!(result.records.len() <= 1);

    session.close().await.unwrap();
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_query_with_parameters() {
    let (_http, bolt_addr) = spawn_server_with_bolt().await;

    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();

    // Create with parameters
    let mut params = std::collections::HashMap::new();
    params.insert(
        "name".to_string(),
        boltr::types::BoltValue::String("Charlie".to_string()),
    );

    let _ = session
        .run_with_params(
            "CREATE (:BoltParamTest {name: $name})",
            params,
            boltr::types::BoltDict::new(),
        )
        .await
        .unwrap();

    let result = session
        .run("MATCH (n:BoltParamTest) RETURN n.name")
        .await
        .unwrap();
    assert_eq!(result.records.len(), 1);

    session.close().await.unwrap();
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_health_reports_bolt_feature() {
    let (http, _bolt_addr) = spawn_server_with_bolt().await;
    let client = Client::new();

    let resp = client.get(format!("{http}/health")).send().await.unwrap();
    let body: Value = resp.json().await.unwrap();

    let server_features = body["features"]["server"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect::<Vec<_>>();

    assert!(
        server_features.contains(&"bolt"),
        "health features should include 'bolt', got: {server_features:?}"
    );
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_multiple_queries_in_session() {
    let (_http, bolt_addr) = spawn_server_with_bolt().await;

    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();

    // Run multiple queries on the same session
    let _ = session.run("CREATE (:BoltMulti {seq: 1})").await.unwrap();
    let _ = session.run("CREATE (:BoltMulti {seq: 2})").await.unwrap();
    let _ = session.run("CREATE (:BoltMulti {seq: 3})").await.unwrap();

    let result = session
        .run("MATCH (n:BoltMulti) RETURN n.seq ORDER BY n.seq")
        .await
        .unwrap();
    assert_eq!(result.records.len(), 3);

    session.close().await.unwrap();
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_server_info() {
    let (_http, bolt_addr) = spawn_server_with_bolt().await;

    // Use low-level connection to inspect HELLO response
    let mut conn = boltr::client::BoltConnection::connect(bolt_addr)
        .await
        .unwrap();

    let hello_meta = conn
        .hello(boltr::types::BoltDict::from([(
            "user_agent".to_string(),
            boltr::types::BoltValue::String("test-client".to_string()),
        )]))
        .await
        .unwrap();

    // Server should include server info
    let server = hello_meta
        .get("server")
        .and_then(|v| v.as_str())
        .expect("HELLO response should include 'server'");
    assert!(
        server.starts_with("GrafeoDB/"),
        "server string should start with 'GrafeoDB/', got: {server}"
    );

    conn.goodbye().await.ok();
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_database_switching() {
    let (http, bolt_addr) = spawn_server_with_bolt().await;
    let http_client = Client::new();

    // Create a second database via HTTP
    let resp = http_client
        .post(format!("{http}/db"))
        .json(&json!({"name": "bolt-switch-db"}))
        .send()
        .await
        .unwrap();
    assert!(
        resp.status().is_success(),
        "create db failed: {}",
        resp.status()
    );

    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();

    // Create data on the new database using the `db` extra field
    let extra = boltr::types::BoltDict::from([(
        "db".to_string(),
        boltr::types::BoltValue::String("bolt-switch-db".to_string()),
    )]);
    let _ = session
        .run_with_params(
            "CREATE (:SwitchTest {name: 'A'})",
            std::collections::HashMap::new(),
            extra.clone(),
        )
        .await
        .unwrap();

    // Query the new database: should see the data
    let result = session
        .run_with_params(
            "MATCH (n:SwitchTest) RETURN n.name",
            std::collections::HashMap::new(),
            extra,
        )
        .await
        .unwrap();
    assert_eq!(result.records.len(), 1);

    // Query the default database explicitly: should NOT see the data
    let default_extra = boltr::types::BoltDict::from([(
        "db".to_string(),
        boltr::types::BoltValue::String("default".to_string()),
    )]);
    let result = session
        .run_with_params(
            "MATCH (n:SwitchTest) RETURN n.name",
            std::collections::HashMap::new(),
            default_extra,
        )
        .await
        .unwrap();
    assert_eq!(result.records.len(), 0);

    session.close().await.unwrap();
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_language_dispatch() {
    let (_http, bolt_addr) = spawn_server_with_bolt().await;

    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();

    // Seed some data first (auto-detected as Cypher)
    let _ = session.run("CREATE (:LangTest {val: 1})").await.unwrap();

    // Run a Cypher query using the language extension
    let cypher_extra = boltr::types::BoltDict::from([(
        "language".to_string(),
        boltr::types::BoltValue::String("cypher".to_string()),
    )]);
    let result = session
        .run_with_params(
            "MATCH (n:LangTest) RETURN n.val AS value",
            std::collections::HashMap::new(),
            cypher_extra,
        )
        .await
        .unwrap();
    assert_eq!(result.columns, vec!["value"]);
    assert_eq!(result.records.len(), 1);

    // Run a SPARQL query using the language extension
    let sparql_extra = boltr::types::BoltDict::from([(
        "language".to_string(),
        boltr::types::BoltValue::String("sparql".to_string()),
    )]);
    let result = session
        .run_with_params(
            "SELECT ?s WHERE { ?s ?p ?o } LIMIT 1",
            std::collections::HashMap::new(),
            sparql_extra,
        )
        .await
        .unwrap();
    // SPARQL should parse and execute (may return 0 rows on empty DB)
    assert!(result.columns.contains(&"s".to_string()));

    session.close().await.unwrap();
}

#[cfg(all(feature = "bolt", feature = "text-index"))]
#[tokio::test]
async fn bolt_call_grafeo_search_text() {
    let (http, bolt_addr) = spawn_server_with_bolt().await;
    let http_client = Client::new();

    // Seed text-indexable data via HTTP (same pattern as bolt_execute_query).
    let resp = http_client
        .post(format!("{http}/cypher"))
        .json(&json!({
            "query": "CREATE (:Doc {body: 'the quick brown fox'}), (:Doc {body: 'lazy dog naps'})"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "{}", resp.text().await.unwrap());

    // Create a text index via HTTP (no Bolt admin path for this in scope).
    let idx = http_client
        .post(format!("{http}/admin/default/index"))
        .json(&json!({ "type": "text", "label": "Doc", "property": "body" }))
        .send()
        .await
        .unwrap();
    assert_eq!(idx.status(), 200, "{}", idx.text().await.unwrap());

    // Execute the search procedure via Bolt.
    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();

    let result = session
        .run("CALL grafeo.search.text('Doc', 'body', 'fox') YIELD node_id, score RETURN node_id, score")
        .await
        .expect("Bolt run of search.text failed");

    assert!(
        !result.records.is_empty(),
        "expected at least one match for 'fox'"
    );

    session.close().await.unwrap();
}

// ===========================================================================
// Memory usage endpoint (v0.4.7)
// ===========================================================================

#[tokio::test]
async fn admin_memory_usage_returns_breakdown() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/admin/default/memory"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert!(body["total_bytes"].is_u64());
    assert!(body["store"].is_object());
    assert!(body["store"]["total_bytes"].is_u64());
    assert!(body["indexes"].is_object());
    assert!(body["mvcc"].is_object());
    assert!(body["caches"].is_object());
    assert!(body["string_pool"].is_object());
    assert!(body["buffer_manager"].is_object());
}

#[tokio::test]
async fn admin_memory_usage_not_found() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/admin/nonexistent/memory"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn admin_memory_usage_includes_buffer_manager_breakdown() {
    let base = spawn_server().await;
    let client = Client::new();
    let body: Value = client
        .get(format!("{base}/admin/default/memory"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    // Engine 0.5.41 expanded the buffer_manager block; assert the object is
    // non-empty and contains at least one of the canonical numeric fields.
    let bm = body["buffer_manager"]
        .as_object()
        .expect("buffer_manager object");
    assert!(
        bm.contains_key("allocated_bytes")
            || bm.contains_key("budget_bytes")
            || bm.contains_key("execution_buffers_bytes")
            || bm.contains_key("graph_storage_bytes")
            || bm.contains_key("index_buffers_bytes")
            || bm.contains_key("spill_staging_bytes"),
        "buffer_manager should expose breakdown fields; got {bm:?}"
    );
}

// ===========================================================================
// Storage tiers endpoint (engine 0.5.42)
// ===========================================================================

#[tokio::test]
async fn admin_storage_tiers_returns_tier_list() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/admin/default/storage-tiers"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    let tiers = body["tiers"].as_array().expect("tiers is array");
    assert!(!tiers.is_empty(), "expected at least one section");
    for entry in tiers {
        assert!(entry["section"].is_string());
        let tier = entry["tier"].as_str().unwrap();
        assert!(
            tier == "in_memory" || tier == "uninitialized",
            "in-memory db must not report on_disk; got {tier}"
        );
    }
}

#[tokio::test]
async fn admin_storage_tiers_not_found() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/admin/nonexistent/storage-tiers"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

// ===========================================================================
// Reload eligible endpoint (engine 0.5.42)
// ===========================================================================

#[tokio::test]
async fn admin_reload_eligible_in_memory_returns_zero() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/default/reload-eligible"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["reloaded"], 0);
}

#[tokio::test]
async fn admin_reload_eligible_accepts_explicit_fraction() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/default/reload-eligible"))
        .json(&json!({ "target_fraction": 0.5 }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert!(body["reloaded"].as_u64().is_some());
}

#[tokio::test]
async fn admin_reload_eligible_accepts_missing_body() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/default/reload-eligible"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["reloaded"], 0);
}

#[tokio::test]
async fn admin_reload_eligible_accepts_empty_json_body() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/default/reload-eligible"))
        .header("content-type", "application/json")
        .body("")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["reloaded"], 0);

    // A body that is not JSON is still a 400.
    let resp = client
        .post(format!("{base}/admin/default/reload-eligible"))
        .header("content-type", "application/json")
        .body("{nope")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn admin_reload_eligible_not_found() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/nonexistent/reload-eligible"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

// ===========================================================================
// Storage tiers round-trip (section_tiers, v0.5.42)
// ===========================================================================

#[tokio::test]
async fn create_database_with_section_tiers_roundtrips_via_storage_tiers() {
    let base = spawn_server().await;
    let client = Client::new();

    // Create a db with section_tiers set to auto (exercises the parser
    // and Config plumbing without forcing a tier transition).
    let create = client
        .post(format!("{base}/db"))
        .json(&json!({
            "name": "tiered_http",
            "database_type": "Lpg",
            "storage_mode": "InMemory",
            "options": {
                "section_tiers": {
                    "VectorStore": "auto",
                    "LpgStore": "auto"
                }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(create.status(), 200, "{}", create.text().await.unwrap());

    // Confirm the new endpoint reports a tier list for the new db.
    let resp = client
        .get(format!("{base}/admin/tiered_http/storage-tiers"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert!(
        body["tiers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["section"] == "LpgStore")
    );
}

#[tokio::test]
async fn create_database_rejects_invalid_section_tier_value() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({
            "name": "bad_tier",
            "database_type": "Lpg",
            "storage_mode": "InMemory",
            "options": {
                "section_tiers": { "VectorStore": "frozen" }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn create_database_rejects_force_disk_for_unspillable_section() {
    let (base, data_dir, _backup_dir) = spawn_server_persistent_backup().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({
            "name": "nospill",
            "database_type": "Lpg",
            "storage_mode": "Persistent",
            "options": {
                "section_tiers": { "LpgStore": "force_disk" }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    let text = resp.text().await.unwrap();
    assert!(text.contains("cannot be kept on disk"), "body: {text}");

    let resp = client
        .get(format!("{base}/db/nospill"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
    assert!(!data_dir.path().join("nospill").exists());
}

/// Survival smoke test: a persistent database created with a non-auto tier
/// override is stored with it and still serves requests after a restart.
/// The override itself is pinned by the unit test
/// `section_tier_override_is_applied_on_reopen`.
///
/// Engine 0.5.44 does not report overrides: `/admin/{db}/storage-tiers` lists
/// only the sections that hold data, and a spill at open finds them empty. So
/// this checks what the server controls: the override is accepted, kept in
/// `options.json`, and the database serves requests from a second manager on
/// the same directory.
// Uses `force_ram` (not `force_disk`): engine 0.6.2 spills only the vector
// store with `wal` + `vector-index`, and the default-feature CI build has
// neither, while `force_ram` is accepted in every build — so this restart
// survival test runs in every CI job.
#[tokio::test]
async fn database_with_a_tier_override_reopens_after_a_manager_restart() {
    let data_dir = TempDir::new().unwrap();
    let make_state = || {
        let config = grafeo_service::ServiceConfig {
            data_dir: Some(data_dir.path().to_str().unwrap().to_string()),
            read_only: false,
            allow_external_access: false,
            session_ttl: 300,
            query_timeout: 30,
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
            replication_mode: grafeo_service::replication::ReplicationMode::Standalone,
            backup_dir: None,
            backup_retention: None,
            audit: None,
        };
        grafeo_service::ServiceState::new(&config)
    };
    let client = Client::new();

    let first = make_state();
    let base = spawn_server_from_state(grafeo_server::AppState::new(
        first.clone(),
        vec![],
        grafeo_service::types::EnabledFeatures::default(),
    ))
    .await;
    let create = client
        .post(format!("{base}/db"))
        .json(&json!({
            "name": "spilled",
            "database_type": "Lpg",
            "storage_mode": "Persistent",
            "options": { "section_tiers": { "VectorStore": "force_ram" } }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(create.status(), 200, "{}", create.text().await.unwrap());
    let seed = client
        .post(format!("{base}/query"))
        .json(&json!({
            "database": "spilled",
            "query": "INSERT (:Item {name: 'kept'})"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(seed.status(), 200, "{}", seed.text().await.unwrap());

    let options_file = data_dir.path().join("spilled").join("options.json");
    let stored: Value =
        serde_json::from_str(&std::fs::read_to_string(&options_file).unwrap()).unwrap();
    assert_eq!(
        stored["options"]["section_tiers"]["VectorStore"],
        "force_ram"
    );

    // Release the first manager's files, then open a second manager on the
    // same directory.
    for summary in first.databases().list() {
        first
            .databases()
            .get(&summary.name)
            .unwrap()
            .db()
            .close()
            .unwrap();
    }
    let base = spawn_server_from_state(grafeo_server::AppState::new(
        make_state(),
        vec![],
        grafeo_service::types::EnabledFeatures::default(),
    ))
    .await;

    let tiers = client
        .get(format!("{base}/admin/spilled/storage-tiers"))
        .send()
        .await
        .unwrap();
    assert_eq!(tiers.status(), 200);
    let rows = client
        .post(format!("{base}/query"))
        .json(&json!({
            "database": "spilled",
            "query": "MATCH (i:Item) RETURN i.name"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(rows.status(), 200);
    let rows: Value = rows.json().await.unwrap();
    assert_eq!(rows["rows"][0][0], "kept", "{rows}");
}

// ===========================================================================
// Named graphs (v0.4.7)
// ===========================================================================

#[tokio::test]
async fn named_graphs_crud() {
    let base = spawn_server().await;
    let client = Client::new();

    // List graphs (initially empty)
    let resp = client
        .get(format!("{base}/db/default/graphs"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(
        body["graphs"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );

    // Create a named graph
    let resp = client
        .post(format!("{base}/db/default/graphs"))
        .json(&json!({"name": "analytics"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["created"], true);

    // List again (should have one)
    let resp = client
        .get(format!("{base}/db/default/graphs"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["graphs"].as_array().unwrap().len(), 1);
    assert_eq!(body["graphs"][0], "analytics");

    // Create duplicate (should return false)
    let resp = client
        .post(format!("{base}/db/default/graphs"))
        .json(&json!({"name": "analytics"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["created"], false);

    // Drop the graph
    let resp = client
        .delete(format!("{base}/db/default/graphs/analytics"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["dropped"], true);

    // Drop again (should return false)
    let resp = client
        .delete(format!("{base}/db/default/graphs/analytics"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["dropped"], false);
}

#[tokio::test]
async fn named_graphs_database_not_found() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/db/nonexistent/graphs"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

// ---------------------------------------------------------------------------
// Schema namespace endpoints
// ---------------------------------------------------------------------------

#[tokio::test]
async fn schema_namespace_crud() {
    let base = spawn_server().await;
    let client = Client::new();

    // List schemas on a fresh database (may be empty).
    let resp = client
        .get(format!("{base}/db/default/schemas"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert!(body["schemas"].is_array());

    // Create a schema.
    let resp = client
        .post(format!("{base}/db/default/schemas"))
        .json(&json!({ "name": "analytics" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["created"], true);

    // List schemas should include the new schema.
    let resp = client
        .get(format!("{base}/db/default/schemas"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    let schemas = body["schemas"].as_array().unwrap();
    assert!(schemas.iter().any(|s| s.as_str() == Some("analytics")));

    // Drop the schema.
    let resp = client
        .delete(format!("{base}/db/default/schemas/analytics"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["dropped"], true);
}

#[tokio::test]
async fn schema_namespace_database_not_found() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/db/nonexistent/schemas"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn create_graph_rejects_slash_in_name() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/db/default/graphs"))
        .json(&json!({ "name": "ana/lytics" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "bad_request");

    let resp = client
        .get(format!("{base}/db/default/graphs"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    let graphs = body["graphs"].as_array().unwrap();
    assert!(graphs.iter().all(|g| g.as_str() != Some("ana/lytics")));
}

#[tokio::test]
async fn create_schema_rejects_slash_in_name() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/db/default/schemas"))
        .json(&json!({ "name": "ana/lytics" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "bad_request");

    let resp = client
        .get(format!("{base}/db/default/schemas"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    let schemas = body["schemas"].as_array().unwrap();
    assert!(schemas.iter().all(|s| s.as_str() != Some("ana/lytics")));
}

/// A schema name is one name, never more statement text: the server runs the
/// schema statements as the anonymous admin, so a crafted name must not add a
/// statement of its own.
#[tokio::test]
async fn schema_names_are_never_part_of_the_statement() {
    let base = spawn_server().await;
    let client = Client::new();
    let schemas = |client: &Client| {
        let url = format!("{base}/db/default/schemas");
        let client = client.clone();
        async move {
            let body: Value = client.get(url).send().await.unwrap().json().await.unwrap();
            body["schemas"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect::<Vec<String>>()
        }
    };

    let resp = client
        .post(format!("{base}/db/default/schemas"))
        .json(&json!({ "name": "keep" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Created: exactly these names, as names (spaces, backticks and keywords
    // included), and nothing else.
    for name in ["two words", "tick`name", "x NEXT CREATE SCHEMA injected"] {
        let resp = client
            .post(format!("{base}/db/default/schemas"))
            .json(&json!({ "name": name }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200, "{name}: {}", resp.text().await.unwrap());
    }
    let listed = schemas(&client).await;
    for name in [
        "keep",
        "two words",
        "tick`name",
        "x NEXT CREATE SCHEMA injected",
    ] {
        assert!(listed.iter().any(|s| s == name), "{name} in {listed:?}");
    }
    assert!(
        !listed.iter().any(|s| s == "injected"),
        "no statement ran from inside a name: {listed:?}"
    );

    // Dropped: only the named schema, never another one.
    let crafted = "missing NEXT DROP SCHEMA keep";
    let _ = client
        .delete(format!(
            "{base}/db/default/schemas/{}",
            urlencoding_path(crafted)
        ))
        .send()
        .await
        .unwrap();
    assert!(
        schemas(&client).await.iter().any(|s| s == "keep"),
        "a crafted drop did not drop another schema"
    );
    let resp = client
        .delete(format!(
            "{base}/db/default/schemas/{}",
            urlencoding_path("two words")
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(!schemas(&client).await.iter().any(|s| s == "two words"));
}

/// Percent-encodes a path segment (spaces and backticks).
fn urlencoding_path(segment: &str) -> String {
    segment
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Bulk import endpoints
// ---------------------------------------------------------------------------

#[tokio::test]
async fn import_tsv_creates_nodes_and_edges() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/db/default/import/tsv"))
        .json(&json!({
            "data": "1\t2\n2\t3\n3\t1",
            "edge_type": "CONNECTS",
            "directed": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["nodes_created"], 3);
    assert_eq!(body["edges_created"], 3);
}

#[tokio::test]
async fn import_tsv_undirected_doubles_edges() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/db/default/import/tsv"))
        .json(&json!({
            "data": "1\t2\n2\t3",
            "edge_type": "LINK",
            "directed": false
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["nodes_created"], 3);
    assert_eq!(body["edges_created"], 4); // 2 edges x 2 directions
}

#[tokio::test]
async fn import_tsv_database_not_found() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/db/nonexistent/import/tsv"))
        .json(&json!({
            "data": "1\t2",
            "edge_type": "E",
            "directed": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

// ---------------------------------------------------------------------------
// Compact endpoint
// ---------------------------------------------------------------------------

/// Engine 0.6 compacts in every build: the `compact-store` feature is no
/// longer needed, and the response carries the engine's report.
#[tokio::test]
async fn compact_works_in_every_build() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/default/compact"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["compacted"], true, "{body}");
    assert_eq!(body["checkpointed"], false, "in memory: {body}");
    assert!(body["versions_collected"].is_u64(), "{body}");
    assert!(body["duration_ms"].is_u64(), "{body}");

    // The database keeps taking writes.
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:AfterCompact)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn compact_not_found() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/nonexistent/compact"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

// ---------------------------------------------------------------------------
// Read-Only Mode
// ---------------------------------------------------------------------------

async fn spawn_read_only_server() -> String {
    let state = grafeo_server::AppState::new_in_memory_read_only(300);
    let app = grafeo_server::router(state);

    #[cfg(feature = "studio")]
    let app = grafeo_studio::router().merge(app);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });

    format!("http://{addr}")
}

#[tokio::test]
async fn read_only_health_reports_status() {
    let base = spawn_read_only_server().await;
    let client = Client::new();

    let resp = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "ok");
    assert_eq!(body["read_only"], true);
}

#[tokio::test]
async fn read_only_queries_still_work() {
    let base = spawn_read_only_server().await;
    let client = Client::new();

    // Read queries should succeed
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n) RETURN count(n) AS cnt"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["columns"], json!(["cnt"]));
}

#[tokio::test]
async fn read_only_create_database_rejected() {
    let base = spawn_read_only_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({"name": "mydb"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 503);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "read_only");
}

#[tokio::test]
async fn read_only_delete_database_rejected() {
    let base = spawn_read_only_server().await;
    let client = Client::new();

    let resp = client
        .delete(format!("{base}/db/default"))
        .send()
        .await
        .unwrap();
    // Default DB deletion is rejected (either 403 for read-only or 400 for protected)
    let status = resp.status().as_u16();
    assert!(status == 503 || status == 400);
}

#[tokio::test]
async fn read_only_admin_create_index_rejected() {
    let base = spawn_read_only_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/default/index"))
        .json(&json!({"type": "property", "property": "name"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 503);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "read_only");
}

#[tokio::test]
async fn read_only_admin_read_operations_allowed() {
    let base = spawn_read_only_server().await;
    let client = Client::new();

    // Stats should work
    let resp = client
        .get(format!("{base}/admin/default/stats"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // WAL status should work
    let resp = client
        .get(format!("{base}/admin/default/wal"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Memory usage should work
    let resp = client
        .get(format!("{base}/admin/default/memory"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Validate should work
    let resp = client
        .get(format!("{base}/admin/default/validate"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn read_only_system_resources_reports_status() {
    let base = spawn_read_only_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/system/resources"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["read_only"], true);
}

#[tokio::test]
async fn read_only_list_databases_works() {
    let base = spawn_read_only_server().await;
    let client = Client::new();

    let resp = client.get(format!("{base}/db")).send().await.unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    let dbs = body["databases"].as_array().unwrap();
    assert_ne!(dbs.as_slice(), [] as [serde_json::Value; 0]);
    assert!(dbs.iter().any(|d| d["name"] == "default"));
}

#[tokio::test]
async fn read_only_wal_checkpoint_rejected() {
    let base = spawn_read_only_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/default/wal/checkpoint"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 503);
}

#[tokio::test]
async fn read_only_named_graph_mutations_rejected() {
    let base = spawn_read_only_server().await;
    let client = Client::new();

    // Create graph should be rejected
    let resp = client
        .post(format!("{base}/db/default/graphs"))
        .json(&json!({"name": "mygraph"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 503);

    // List graphs should work
    let resp = client
        .get(format!("{base}/db/default/graphs"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

// ---------------------------------------------------------------------------
// End-to-End Scenario: Multi-Database Workflow
// ---------------------------------------------------------------------------

#[tokio::test]
async fn e2e_multi_database_workflow() {
    let base = spawn_server().await;
    let client = Client::new();

    // 1. Start with only default database
    let resp = client.get(format!("{base}/db")).send().await.unwrap();
    let body: Value = resp.json().await.unwrap();
    let dbs = body["databases"].as_array().unwrap();
    assert_eq!(dbs.len(), 1);
    assert_eq!(dbs[0]["name"], "default");

    // 2. Create a secondary database
    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({"name": "analytics"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // 3. Insert data into both databases
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({
            "query": "INSERT (:User {name: 'Alice'})",
            "database": "default"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({
            "query": "INSERT (:Event {type: 'click', ts: 1234})",
            "database": "analytics"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // 4. Verify data isolation: default has User, analytics has Event
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({
            "query": "MATCH (n:User) RETURN n.name AS name",
            "database": "default"
        }))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"].as_array().unwrap().len(), 1);
    assert_eq!(body["rows"][0][0], "Alice");

    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({
            "query": "MATCH (n:User) RETURN count(n) AS cnt",
            "database": "analytics"
        }))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"][0][0], 0);

    // 5. Check stats reflect inserted data
    let resp = client
        .get(format!("{base}/admin/default/stats"))
        .send()
        .await
        .unwrap();
    let stats: Value = resp.json().await.unwrap();
    assert!(stats["node_count"].as_u64().unwrap() >= 1);

    // 6. Delete analytics database
    let resp = client
        .delete(format!("{base}/db/analytics"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // 7. Verify only default remains
    let resp = client.get(format!("{base}/db")).send().await.unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["databases"].as_array().unwrap().len(), 1);
}

// ---------------------------------------------------------------------------
// End-to-End Scenario: Transaction Lifecycle
// ---------------------------------------------------------------------------

#[tokio::test]
async fn e2e_transaction_with_rollback_and_retry() {
    let base = spawn_server().await;
    let client = Client::new();

    // 1. Begin transaction
    let resp = client
        .post(format!("{base}/tx/begin"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    let session_id = body["session_id"].as_str().unwrap().to_string();
    assert_eq!(body["status"], "open");

    // 2. Insert data within transaction
    let resp = client
        .post(format!("{base}/tx/query"))
        .header("X-Session-Id", &session_id)
        .json(&json!({"query": "CREATE (:TxNode {val: 1})", "language": "cypher"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // 3. Rollback
    let resp = client
        .post(format!("{base}/tx/rollback"))
        .header("X-Session-Id", &session_id)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "rolled_back");

    // 4. Verify data was not persisted
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n:TxNode) RETURN count(n) AS cnt"}))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"][0][0], 0);

    // 5. Begin new transaction, insert, and commit
    let resp = client
        .post(format!("{base}/tx/begin"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    let session_id = body["session_id"].as_str().unwrap().to_string();

    let resp = client
        .post(format!("{base}/tx/query"))
        .header("X-Session-Id", &session_id)
        .json(&json!({"query": "CREATE (:TxNode {val: 42})", "language": "cypher"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let resp = client
        .post(format!("{base}/tx/commit"))
        .header("X-Session-Id", &session_id)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // 6. Verify committed data
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n:TxNode) RETURN n.val AS val"}))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"][0][0], 42);
}

// ---------------------------------------------------------------------------
// End-to-End Scenario: Multi-Language Dispatch
// ---------------------------------------------------------------------------

#[tokio::test]
async fn e2e_multi_language_queries() {
    let base = spawn_server().await;
    let client = Client::new();

    // Setup: Insert data via GQL
    client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:Person {name: 'Bob', age: 30})-[:KNOWS]->(:Person {name: 'Carol', age: 25})"}))
        .send()
        .await
        .unwrap();

    // GQL via /query
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (p:Person) RETURN p.name AS name ORDER BY p.name"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["columns"], json!(["name"]));
    let names: Vec<&str> = body["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r[0].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["Bob", "Carol"]);

    // Cypher via /cypher endpoint
    let resp = client
        .post(format!("{base}/cypher"))
        .json(&json!({"query": "MATCH (p:Person) RETURN count(p) AS cnt"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"][0][0], 2);

    // Language override via /query with language field
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({
            "query": "MATCH (p:Person) RETURN count(p) AS cnt",
            "language": "cypher"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"][0][0], 2);
}

// ---------------------------------------------------------------------------
// End-to-End Scenario: Named Graphs Lifecycle
// ---------------------------------------------------------------------------

#[tokio::test]
async fn e2e_named_graphs_full_lifecycle() {
    let base = spawn_server().await;
    let client = Client::new();

    // 1. Initially no named graphs
    let resp = client
        .get(format!("{base}/db/default/graphs"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(
        body["graphs"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );

    // 2. Create two named graphs
    let resp = client
        .post(format!("{base}/db/default/graphs"))
        .json(&json!({"name": "social"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["created"], true);

    let resp = client
        .post(format!("{base}/db/default/graphs"))
        .json(&json!({"name": "payments"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // 3. List graphs
    let resp = client
        .get(format!("{base}/db/default/graphs"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    let graphs = body["graphs"].as_array().unwrap();
    assert_eq!(graphs.len(), 2);

    // 4. Duplicate creation returns false
    let resp = client
        .post(format!("{base}/db/default/graphs"))
        .json(&json!({"name": "social"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["created"], false);

    // 5. Drop one graph
    let resp = client
        .delete(format!("{base}/db/default/graphs/payments"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["dropped"], true);

    // 6. Verify only one remains
    let resp = client
        .get(format!("{base}/db/default/graphs"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["graphs"].as_array().unwrap().len(), 1);
    assert_eq!(body["graphs"][0], "social");
}

// ---------------------------------------------------------------------------
// End-to-End Scenario: Batch Query Processing
// ---------------------------------------------------------------------------

#[tokio::test]
async fn e2e_batch_query_workflow() {
    let base = spawn_server().await;
    let client = Client::new();

    // 1. Batch insert multiple nodes
    let resp = client
        .post(format!("{base}/batch"))
        .json(&json!({
            "queries": [
                {"query": "INSERT (:Item {name: 'A', price: 10})"},
                {"query": "INSERT (:Item {name: 'B', price: 20})"},
                {"query": "INSERT (:Item {name: 'C', price: 30})"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    let results = body["results"].as_array().unwrap();
    assert_eq!(results.len(), 3);

    // 2. Batch query: all results succeed
    let resp = client
        .post(format!("{base}/batch"))
        .json(&json!({
            "queries": [
                {"query": "MATCH (i:Item) RETURN count(i) AS cnt"},
                {"query": "MATCH (i:Item) RETURN sum(i.price) AS total"}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    let results = body["results"].as_array().unwrap();
    assert_eq!(results[0]["rows"][0][0], 3);
    assert_eq!(results[1]["rows"][0][0], 60);
}

// ---------------------------------------------------------------------------
// End-to-End Scenario: WebSocket Streaming
// ---------------------------------------------------------------------------

#[tokio::test]
async fn e2e_websocket_multiple_queries() {
    let base = spawn_server().await;
    let ws_url = base.replace("http://", "ws://");

    // Setup data first
    let client = Client::new();
    client
        .post(format!("{base}/query"))
        .json(
            &json!({"query": "INSERT (:WsNode {val: 1}), (:WsNode {val: 2}), (:WsNode {val: 3})"}),
        )
        .send()
        .await
        .unwrap();

    // Connect via WebSocket
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("{ws_url}/ws"))
        .await
        .unwrap();

    // Send query with ID
    let msg = json!({
        "type": "query",
        "id": "q1",
        "query": "MATCH (n:WsNode) RETURN count(n) AS cnt"
    });
    ws.send(tungstenite::Message::Text(msg.to_string().into()))
        .await
        .unwrap();

    // Receive result
    let response = ws.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(response.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "result");
    assert_eq!(body["id"], "q1");
    assert_eq!(body["rows"][0][0], 3);

    // Send another query with different ID
    let msg = json!({
        "type": "query",
        "id": "q2",
        "query": "MATCH (n:WsNode) RETURN sum(n.val) AS total"
    });
    ws.send(tungstenite::Message::Text(msg.to_string().into()))
        .await
        .unwrap();

    let response = ws.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(response.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "result");
    assert_eq!(body["id"], "q2");
    assert_eq!(body["rows"][0][0], 6);

    // Ping/Pong
    ws.send(tungstenite::Message::Text(
        json!({"type": "ping"}).to_string().into(),
    ))
    .await
    .unwrap();

    let response = ws.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(response.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "pong");
}

// ---------------------------------------------------------------------------
// End-to-End Scenario: Graph Algorithms
// ---------------------------------------------------------------------------

#[tokio::test]
async fn e2e_graph_algorithms() {
    let base = spawn_server().await;
    let client = Client::new();

    // Build a small graph
    client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:City {name: 'NYC'})-[:ROAD {dist: 200}]->(:City {name: 'DC'})-[:ROAD {dist: 100}]->(:City {name: 'Philly'})"}))
        .send()
        .await
        .unwrap();

    // Run WCC (weakly connected components) via Cypher
    let resp = client
        .post(format!("{base}/cypher"))
        .json(&json!({
            "query": "CALL grafeo.connected_components() YIELD node_id, component_id RETURN count(*) AS total"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert!(body["rows"][0][0].as_u64().unwrap() >= 3);

    // Run PageRank via Cypher
    let resp = client
        .post(format!("{base}/cypher"))
        .json(&json!({"query": "CALL grafeo.pagerank() YIELD node_id, score RETURN count(*) AS nodes"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert!(body["rows"][0][0].as_u64().unwrap() >= 3);
}

// ---------------------------------------------------------------------------
// End-to-End Scenario: Database Creation with Options
// ---------------------------------------------------------------------------

#[tokio::test]
async fn e2e_database_with_full_options() {
    let base = spawn_server().await;
    let client = Client::new();

    // Create database with custom options
    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({
            "name": "custom",
            "database_type": "Lpg",
            "storage_mode": "InMemory",
            "options": {
                "memory_limit_bytes": 268_435_456,
                "backward_edges": false,
                "threads": 2
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Verify database info reflects options
    let resp = client
        .get(format!("{base}/db/custom"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["name"], "custom");
    assert_eq!(body["backward_edges"], false);
    assert_eq!(body["threads"], 2);

    // Insert and query on the custom database
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({
            "query": "INSERT (:Node {id: 1})-[:LINK]->(:Node {id: 2})",
            "database": "custom"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({
            "query": "MATCH (a)-[:LINK]->(b) RETURN a.id AS src, b.id AS dst",
            "database": "custom"
        }))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"][0][0], 1);
    assert_eq!(body["rows"][0][1], 2);

    // Cleanup
    client
        .delete(format!("{base}/db/custom"))
        .send()
        .await
        .unwrap();
}

// ---------------------------------------------------------------------------
// End-to-End Scenario: Cache Management
// ---------------------------------------------------------------------------

#[tokio::test]
async fn e2e_cache_stats_and_clear() {
    let base = spawn_server().await;
    let client = Client::new();

    // Run a few queries to populate the cache
    for _ in 0..3 {
        client
            .post(format!("{base}/query"))
            .json(&json!({"query": "MATCH (n) RETURN count(n) AS cnt"}))
            .send()
            .await
            .unwrap();
    }

    // Check cache stats
    let resp = client
        .get(format!("{base}/admin/default/cache"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    // Verify the response structure contains expected fields
    assert!(body["parsed_size"].is_u64());
    assert!(body["optimized_size"].is_u64());
    assert!(body["parsed_hits"].is_u64());
    assert!(body["parsed_misses"].is_u64());

    // Clear cache
    let resp = client
        .post(format!("{base}/admin/default/cache/clear"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Verify cache was cleared (size drops to 0)
    let resp = client
        .get(format!("{base}/admin/default/cache"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["parsed_size"], 0);
    assert_eq!(body["optimized_size"], 0);
}

// ---------------------------------------------------------------------------
// End-to-End Scenario: Metrics Tracking
// ---------------------------------------------------------------------------

#[tokio::test]
async fn e2e_metrics_reflect_activity() {
    let base = spawn_server().await;
    let client = Client::new();

    // Run queries in different languages
    client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n) RETURN count(n) AS cnt"}))
        .send()
        .await
        .unwrap();

    client
        .post(format!("{base}/cypher"))
        .json(&json!({"query": "MATCH (n) RETURN count(n) AS cnt"}))
        .send()
        .await
        .unwrap();

    // Trigger an error
    client
        .post(format!("{base}/query"))
        .json(&json!({"query": "THIS IS INVALID SYNTAX"}))
        .send()
        .await
        .unwrap();

    // Check metrics
    let resp = client.get(format!("{base}/metrics")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();

    // Server-level metrics
    assert!(body.contains("grafeo_databases_total 1"));
    assert!(body.contains("grafeo_active_sessions_total 0"));
    assert!(body.contains("grafeo_uptime_seconds"));

    // Per-language query counters
    assert!(body.contains("grafeo_queries_total{language=\"gql\"}"));
    assert!(body.contains("grafeo_queries_total{language=\"cypher\"}"));

    // Error counter
    assert!(body.contains("grafeo_query_errors_total{language=\"gql\"}"));
}

// ===========================================================================
// Offline-first sync: HTTP round-trip (v0.4.9)
// ===========================================================================

/// Creates an in-memory AppState with CDC enabled (required for sync).
///
/// Sync endpoints depend on CDC to record change events. In production this
/// is activated by replication mode; tests must enable it explicitly.
#[cfg(feature = "sync")]
fn sync_state() -> grafeo_server::AppState {
    let config = grafeo_service::ServiceConfig {
        data_dir: None,
        read_only: false,
        allow_external_access: false,
        session_ttl: 300,
        query_timeout: 30,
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
        replication_mode: grafeo_service::replication::ReplicationMode::Primary,
        backup_dir: None,
        backup_retention: None,
        audit: None,
    };
    let service = grafeo_service::ServiceState::new(&config);
    grafeo_server::AppState::new(
        service,
        vec![],
        grafeo_service::types::EnabledFeatures::default(),
    )
}

/// Boots a server from a pre-seeded state, pulls its changefeed via HTTP,
/// then pushes those changes to a second fresh server and verifies the result.
///
/// This test exercises the full client workflow:
///   1. Seed nodes via the direct API (populates CDC log)
///   2. Pull `GET /db/default/changes?since=0`
///   3. Convert `ChangeEventDto` → `SyncChangeRequest`
///   4. Push `POST /db/default/sync` to a second server
///   5. Verify `applied`, `id_mappings`, and lack of conflicts
#[cfg(feature = "sync")]
#[tokio::test]
async fn sync_round_trip_two_databases() {
    // --- Server A: seed 3 Person nodes via direct API ---
    let state_a = sync_state();
    {
        let entry = state_a.databases().get("default").unwrap();
        entry.db().create_node(&["Person"]).unwrap();
        entry.db().create_node(&["Person"]).unwrap();
        entry.db().create_node(&["Person"]).unwrap();
    }
    let base_a = spawn_server_from_state(state_a).await;

    // --- Pull changefeed from server A ---
    let client = Client::new();
    let pull_resp = client
        .get(format!("{base_a}/db/default/changes?since=0"))
        .send()
        .await
        .unwrap();
    assert_eq!(pull_resp.status(), 200);

    let pull_body: Value = pull_resp.json().await.unwrap();
    let changes = pull_body["changes"].as_array().unwrap();

    // 3 node create events
    assert_eq!(changes.len(), 3);
    assert!(changes.iter().all(|e| e["kind"] == "create"));
    assert!(changes.iter().all(|e| e["entity_type"] == "node"));
    assert!(changes.iter().all(|e| {
        e["labels"]
            .as_array()
            .is_some_and(|ls| ls.contains(&Value::String("Person".into())))
    }));

    let server_epoch = pull_body["server_epoch"].as_u64().unwrap();

    // --- Convert ChangeEventDto → SyncChangeRequest (node creates) ---
    let sync_changes: Vec<Value> = changes
        .iter()
        .map(|e| {
            json!({
                "kind":        "create",
                "entity_type": "node",
                "labels":      e["labels"],
                "after":       e["after"],
                "timestamp":   e["timestamp"],
            })
        })
        .collect();

    let sync_req = json!({
        "client_id":       "test-round-trip",
        "last_seen_epoch": server_epoch,
        "changes":         sync_changes,
    });

    // --- Apply to server B (fresh, empty, CDC enabled) ---
    let base_b = spawn_server_from_state(sync_state()).await;
    let apply_resp = client
        .post(format!("{base_b}/db/default/sync"))
        .json(&sync_req)
        .send()
        .await
        .unwrap();
    assert_eq!(apply_resp.status(), 200);

    let apply_body: Value = apply_resp.json().await.unwrap();

    // All 3 creates applied, no conflicts
    assert_eq!(apply_body["applied"], 3);
    assert_eq!(apply_body["skipped"], 0);
    assert_eq!(
        apply_body["conflicts"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );

    // Server B assigned a new ID for each create
    let mappings = apply_body["id_mappings"].as_array().unwrap();
    assert_eq!(mappings.len(), 3);
    for (idx, mapping) in mappings.iter().enumerate() {
        assert_eq!(mapping["request_index"].as_u64().unwrap(), idx as u64);
        assert!(mapping["server_id"].as_u64().is_some());
        assert_ne!(mapping["server_id"].as_u64().unwrap(), u64::MAX);
    }

    // server_epoch in the apply response should be non-zero (writes advanced epoch)
    assert!(apply_body["server_epoch"].as_u64().is_some());
}

/// Sync: edge creates require remapping src/dst IDs via id_mappings before pushing.
///
/// Creates two Person nodes and a KNOWS edge on server A, pulls the changefeed,
/// pushes the node creates to server B, remaps the edge endpoints using the
/// returned id_mappings, then pushes the edge create and verifies it lands.
#[cfg(feature = "sync")]
#[tokio::test]
async fn sync_with_edge_creates() {
    let state_a = sync_state();
    let (alix_raw, gus_raw) = {
        let entry = state_a.databases().get("default").unwrap();
        let alix = entry.db().create_node(&["Person"]).unwrap();
        let gus = entry.db().create_node(&["Person"]).unwrap();
        entry.db().create_edge(alix, gus, "KNOWS").unwrap();
        (alix.as_u64(), gus.as_u64())
    };
    let base_a = spawn_server_from_state(state_a).await;

    let client = Client::new();
    let pull: Value = client
        .get(format!("{base_a}/db/default/changes?since=0"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let changes = pull["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 3, "expected 2 node + 1 edge create events");

    let node_changes: Vec<&Value> = changes
        .iter()
        .filter(|e| e["entity_type"] == "node")
        .collect();
    let edge_changes: Vec<&Value> = changes
        .iter()
        .filter(|e| e["entity_type"] == "edge")
        .collect();
    assert_eq!(node_changes.len(), 2);
    assert_eq!(edge_changes.len(), 1);

    // Push node creates to server B (CDC enabled); collect id_mappings.
    let base_b = spawn_server_from_state(sync_state()).await;
    let node_req = json!({
        "client_id": "test-edge-sync",
        "last_seen_epoch": 0u64,
        "changes": node_changes.iter().map(|e| json!({
            "kind": "create",
            "entity_type": "node",
            "labels": e["labels"],
            "after": e["after"],
            "timestamp": e["timestamp"],
        })).collect::<Vec<_>>(),
    });
    let node_resp: Value = client
        .post(format!("{base_b}/db/default/sync"))
        .json(&node_req)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(node_resp["applied"], 2);
    let node_mappings = node_resp["id_mappings"].as_array().unwrap();
    assert_eq!(node_mappings.len(), 2);

    // Build server-A-ID -> server-B-ID map.
    let a_node_ids: Vec<u64> = node_changes
        .iter()
        .map(|e| e["id"].as_u64().unwrap())
        .collect();
    let mut a_to_b: std::collections::HashMap<u64, u64> = std::collections::HashMap::new();
    for m in node_mappings {
        let idx = m["request_index"].as_u64().unwrap() as usize;
        a_to_b.insert(a_node_ids[idx], m["server_id"].as_u64().unwrap());
    }
    assert!(a_to_b.contains_key(&alix_raw));
    assert!(a_to_b.contains_key(&gus_raw));

    // Remap edge endpoints and push.
    let edge = edge_changes[0];
    let src_b = a_to_b[&edge["src_id"].as_u64().unwrap()];
    let dst_b = a_to_b[&edge["dst_id"].as_u64().unwrap()];
    let edge_req = json!({
        "client_id": "test-edge-sync",
        "last_seen_epoch": node_resp["server_epoch"],
        "changes": [{
            "kind": "create",
            "entity_type": "edge",
            "edge_type": edge["edge_type"],
            "src_id": src_b,
            "dst_id": dst_b,
            "timestamp": edge["timestamp"],
        }],
    });
    let edge_resp: Value = client
        .post(format!("{base_b}/db/default/sync"))
        .json(&edge_req)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(edge_resp["applied"], 1);
    assert_eq!(
        edge_resp["conflicts"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
    let edge_mappings = edge_resp["id_mappings"].as_array().unwrap();
    assert_eq!(edge_mappings.len(), 1);
    assert!(edge_mappings[0]["server_id"].as_u64().is_some());
}

/// Sync: property updates and node deletes are applied correctly.
///
/// Seeds two nodes on server B directly. Pushes an update (property delta) for
/// the first and a delete for the second using future-dated timestamps to avoid
/// LWW conflicts. Verifies both are applied with no conflicts.
#[cfg(feature = "sync")]
#[tokio::test]
async fn sync_updates_and_deletes() {
    let state_b = sync_state();
    let (n1, n2) = {
        let entry = state_b.databases().get("default").unwrap();
        let n1 = entry.db().create_node(&["Device"]).unwrap().as_u64();
        let n2 = entry.db().create_node(&["Device"]).unwrap().as_u64();
        (n1, n2)
    };
    let base_b = spawn_server_from_state(state_b).await;

    // Use a timestamp well in the future so LWW never fires.
    let future_ts = u64::MAX / 2;

    let client = Client::new();
    let sync_req = json!({
        "client_id": "test-upd-del",
        "last_seen_epoch": 0u64,
        "changes": [
            {
                "kind": "update",
                "entity_type": "node",
                "id": n1,
                "after": {"status": {"String": "active"}},
                "timestamp": future_ts,
            },
            {
                "kind": "delete",
                "entity_type": "node",
                "id": n2,
                "timestamp": future_ts,
            },
        ],
    });
    let resp: Value = client
        .post(format!("{base_b}/db/default/sync"))
        .json(&sync_req)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(resp["applied"], 2);
    assert_eq!(resp["skipped"], 0);
    assert_eq!(
        resp["conflicts"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
    // No creates, so no id_mappings.
    assert_eq!(
        resp["id_mappings"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
}

/// Sync: LWW conflict detection, a stale client update is rejected.
///
/// A node is created directly on the server (CDC records it with the current
/// wall-clock time T). Pushing an update with timestamp=1 (which is less than T)
/// should be detected as "server_newer" and appear in the conflicts list.
#[cfg(feature = "sync")]
#[tokio::test]
async fn sync_lww_conflict_detection() {
    let state = sync_state();
    let node_id = {
        let entry = state.databases().get("default").unwrap();
        entry.db().create_node(&["Person"]).unwrap().as_u64()
    };
    let base = spawn_server_from_state(state).await;

    let client = Client::new();
    let sync_req = json!({
        "client_id": "test-lww",
        "last_seen_epoch": 0u64,
        "changes": [{
            "kind": "update",
            "entity_type": "node",
            "id": node_id,
            "after": {"name": {"String": "stale-value"}},
            "timestamp": 1u64,   // deliberatley older than the server's CDC record
        }],
    });
    let resp: Value = client
        .post(format!("{base}/db/default/sync"))
        .json(&sync_req)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(resp["applied"], 0);
    assert_eq!(resp["skipped"], 1);
    let conflicts = resp["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0]["request_index"], 0);
    assert_eq!(conflicts[0]["reason"], "server_newer");
}

/// Sync: the `limit` query parameter truncates the changefeed response.
///
/// Seeds 7 nodes, then verifies that `limit=5` returns exactly 5 events while
/// `limit=20` returns all 7. Also verifies that polling with `since` equal to
/// the current server epoch returns an empty changefeed (caught-up state).
#[cfg(feature = "sync")]
#[tokio::test]
async fn sync_limit_truncation() {
    let state = sync_state();
    {
        let entry = state.databases().get("default").unwrap();
        for _ in 0..7 {
            entry.db().create_node(&["Item"]).unwrap();
        }
    }
    let base = spawn_server_from_state(state).await;
    let client = Client::new();

    // Truncated pull.
    let page: Value = client
        .get(format!("{base}/db/default/changes?since=0&limit=5"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(page["changes"].as_array().unwrap().len(), 5);

    // Full pull.
    let full: Value = client
        .get(format!("{base}/db/default/changes?since=0&limit=20"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(full["changes"].as_array().unwrap().len(), 7);

    // Caught-up: since = server_epoch + 1 returns empty.
    let server_epoch = full["server_epoch"].as_u64().unwrap();
    let caught_up: Value = client
        .get(format!(
            "{base}/db/default/changes?since={}&limit=20",
            server_epoch + 1
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        caught_up["changes"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
}

/// `GET /db/{name}/changes`: a named-graph event carries `graph` and a label
/// change carries `before_labels` in the JSON.
#[cfg(feature = "sync")]
#[tokio::test]
async fn sync_changes_json_has_graph_and_before_labels() {
    let state = sync_state();
    {
        let db = state.databases().get("default").unwrap().db();
        db.execute("CREATE GRAPH g2").unwrap();
        let session = db.session();
        session.use_graph("g2");
        session.execute("INSERT (:InG2)").unwrap();
        db.session().execute("INSERT (:Draft)").unwrap();
        db.session()
            .execute("MATCH (n:Draft) SET n:Published")
            .unwrap();
    }
    let base = spawn_server_from_state(state).await;

    let page: Value = Client::new()
        .get(format!("{base}/db/default/changes?since=0&limit=100"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let changes = page["changes"].as_array().unwrap();
    let in_g2 = changes
        .iter()
        .find(|c| c["labels"] == json!(["InG2"]))
        .expect("the named-graph event");
    assert_eq!(in_g2["graph"], "g2");
    let in_default = changes
        .iter()
        .find(|c| c["labels"] == json!(["Draft"]))
        .expect("the default-graph event");
    assert!(in_default.get("graph").is_none_or(Value::is_null));
    let relabel = changes
        .iter()
        .find(|c| c.get("before_labels").is_some_and(|v| !v.is_null()))
        .expect("the label-change event");
    assert_eq!(relabel["before_labels"], json!(["Draft"]));
}

/// Sync: missing required fields produce descriptive conflict reasons.
///
/// Verifies the three structural validation errors: `update_missing_id`,
/// `delete_missing_id`, and `edge_create_missing_src_dst_or_type`.
#[cfg(feature = "sync")]
#[tokio::test]
async fn sync_validation_errors() {
    let base = spawn_server_from_state(sync_state()).await;
    let client = Client::new();

    let sync_req = json!({
        "client_id": "test-validation",
        "last_seen_epoch": 0u64,
        "changes": [
            // update without id
            {
                "kind": "update",
                "entity_type": "node",
                "after": {"name": {"String": "x"}},
                "timestamp": 1u64,
            },
            // delete without id
            {
                "kind": "delete",
                "entity_type": "node",
                "timestamp": 1u64,
            },
            // edge create without src/dst/type
            {
                "kind": "create",
                "entity_type": "edge",
                "timestamp": 1u64,
            },
        ],
    });
    let resp: Value = client
        .post(format!("{base}/db/default/sync"))
        .json(&sync_req)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_eq!(resp["applied"], 0);
    let conflicts = resp["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 3);

    let reasons: Vec<&str> = conflicts
        .iter()
        .map(|c| c["reason"].as_str().unwrap())
        .collect();
    assert!(reasons.contains(&"update_missing_id"));
    assert!(reasons.contains(&"delete_missing_id"));
    assert!(reasons.contains(&"edge_create_missing_src_dst_or_type"));
}

/// Reads the next data event of an SSE response as JSON.
#[cfg(feature = "push-changefeed")]
async fn next_sse_data(resp: &mut reqwest::Response, pending: &mut String) -> Value {
    let (name, data) = next_sse_message(resp, pending).await;
    assert_eq!(name, None, "a named event: {data}");
    data
}

/// Reads the next SSE message: its event name (`None` for a plain data
/// event) and its data as JSON.
#[cfg(feature = "push-changefeed")]
async fn next_sse_message(
    resp: &mut reqwest::Response,
    pending: &mut String,
) -> (Option<String>, Value) {
    let mut name = None;
    loop {
        if let Some(end) = pending.find('\n') {
            let line: String = pending.drain(..=end).collect();
            let line = line.trim_end();
            if let Some(event) = line.strip_prefix("event:") {
                name = Some(event.trim().to_string());
            } else if let Some(data) = line.strip_prefix("data:") {
                return (name, serde_json::from_str(data.trim_start()).unwrap());
            }
            continue;
        }
        // Above the 15 s SSE keep-alive, so a quiet stream is not a failure.
        let chunk = tokio::time::timeout(std::time::Duration::from_secs(30), resp.chunk())
            .await
            .expect("no SSE data within 30 s")
            .unwrap()
            .expect("the SSE stream ended");
        pending.push_str(&String::from_utf8_lossy(&chunk));
    }
}

/// SSE: a history longer than one pull arrives whole and once, then live
/// events follow it.
#[cfg(feature = "push-changefeed")]
#[tokio::test]
async fn sse_stream_pages_through_history_then_goes_live() {
    let state = sync_state();
    let db = state.databases().get("default").unwrap().db();
    // Three epochs of 6 000 events: more than the 10 000 one pull returns.
    for label in ["A", "B", "C"] {
        db.batch_create_nodes_with_labels(&[label], vec![std::collections::HashMap::new(); 6_000])
            .unwrap();
    }
    let base = spawn_server_from_state(state).await;

    let mut resp = Client::new()
        .get(format!("{base}/db/default/changes/stream?since=0"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let mut pending = String::new();
    let mut ids = std::collections::HashSet::new();
    for _ in 0..18_000 {
        let event = next_sse_data(&mut resp, &mut pending).await;
        assert!(
            ids.insert(event["id"].as_u64().unwrap()),
            "event sent twice: {event}"
        );
    }

    db.create_node(&["Live"]).unwrap();
    let live = next_sse_data(&mut resp, &mut pending).await;
    assert_eq!(live["labels"], json!(["Live"]));
}

/// SSE: a stream that falls more than the hub's channel behind ends with a
/// `lagged` event that says where to resume.
#[cfg(feature = "push-changefeed")]
#[tokio::test]
async fn sse_stream_that_falls_behind_ends_with_a_lagged_event() {
    let state = sync_state();
    let db = state.databases().get("default").unwrap().db();
    let base = spawn_server_from_state(state).await;
    let client = Client::new();
    let mut resp = client
        .get(format!("{base}/db/default/changes/stream?since=0"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    db.create_node(&["Warmup"]).unwrap();
    let warmup_epoch = db.current_epoch().0;
    let mut pending = String::new();
    let warmup = next_sse_data(&mut resp, &mut pending).await;
    assert_eq!(warmup["labels"], json!(["Warmup"]));

    // One epoch of 5 000 events, several times what the hub's channel holds.
    // The hub sends a whole epoch in one poll, without yielding, and
    // `#[tokio::test]` runs the server, the hub and this client on one
    // thread, so nothing reads the channel until the burst is in it and the
    // subscriber lags for certain. How many it loses depends on the channel
    // size and, on a multi-threaded runtime, on how much it drains meanwhile:
    // only a loss is asserted.
    db.batch_create_nodes_with_labels(&["Burst"], vec![std::collections::HashMap::new(); 5_000])
        .unwrap();
    let (name, data) = next_sse_message(&mut resp, &mut pending).await;
    assert_eq!(name.as_deref(), Some("lagged"), "{data}");
    assert!(data["skipped"].as_u64().unwrap() > 0, "{data}");
    // The first epoch not delivered in full: the warm-up's (sent live) or
    // the one after it (sent with the history).
    let since = data["since"].as_u64().unwrap();
    assert!(since <= warmup_epoch + 1, "{data}");
    let end = tokio::time::timeout(std::time::Duration::from_secs(10), resp.chunk())
        .await
        .unwrap()
        .unwrap();
    assert!(end.is_none(), "the lag ends the stream");

    // Resuming at `since` gets the whole burst.
    let resumed: Value = client
        .get(format!(
            "{base}/db/default/changes?since={since}&limit=10000"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bursts = resumed["changes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["labels"] == json!(["Burst"]))
        .count();
    assert_eq!(bursts, 5_000);
}

/// WebSocket: a subscription that falls behind ends with a `lagged` error,
/// the connection stays open, and subscribing again at its `since` gets
/// every event it lost.
#[cfg(feature = "push-changefeed")]
#[tokio::test]
async fn websocket_subscription_that_falls_behind_ends_but_the_socket_stays_open() {
    let state = sync_state();
    let db = state.databases().get("default").unwrap().db();
    let base = spawn_server_from_state(state).await;
    let ws_url = base.replace("http://", "ws://") + "/ws";
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    ws.send(tungstenite::Message::Text(
        json!({"type": "subscribe", "sub_id": "s1", "db": "default", "since": 0})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let reply = ws.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "subscribed");

    db.create_node(&["Warmup"]).unwrap();
    let warmup_epoch = db.current_epoch().0;
    let reply = ws.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "change", "{body}");
    assert_eq!(body["event"]["labels"], json!(["Warmup"]));

    // One epoch of 5 000 events, several times what the hub's channel holds.
    // The hub sends a whole epoch in one poll, without yielding, and
    // `#[tokio::test]` runs the server, the hub and this client on one
    // thread, so nothing reads the channel until the burst is in it and the
    // subscriber lags for certain. How many it loses depends on the channel
    // size and, on a multi-threaded runtime, on how much it drains meanwhile:
    // only a loss is asserted.
    db.batch_create_nodes_with_labels(&["Burst"], vec![std::collections::HashMap::new(); 5_000])
        .unwrap();
    let reply = ws.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "error", "{body}");
    assert_eq!(body["error"], "lagged");
    assert_eq!(body["id"], "s1");
    let detail: Value = serde_json::from_str(body["detail"].as_str().unwrap()).unwrap();
    assert!(detail["skipped"].as_u64().unwrap() > 0, "{detail}");
    // The first epoch not delivered in full: the warm-up's (sent live) or
    // the one after it (sent with the history).
    let since = detail["since"].as_u64().unwrap();
    assert!(since <= warmup_epoch + 1, "{detail}");

    // The socket is still open: subscribing again at `since` sends the
    // history from there, the whole burst once, before anything live.
    ws.send(tungstenite::Message::Text(
        json!({"type": "subscribe", "sub_id": "s2", "db": "default", "since": since})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    assert_eq!(next_ws_json(&mut ws).await["type"], "subscribed");
    let mut bursts = std::collections::HashSet::new();
    while bursts.len() < 5_000 {
        let body = next_ws_json(&mut ws).await;
        assert_eq!(body["type"], "change", "{body}");
        assert_eq!(body["sub_id"], "s2");
        if body["event"]["labels"] == json!(["Burst"]) {
            assert!(
                bursts.insert(body["event"]["id"].as_u64().unwrap()),
                "sent twice: {body}"
            );
        }
    }
    db.create_node(&["After"]).unwrap();
    let body = next_ws_json(&mut ws).await;
    assert_eq!(body["event"]["labels"], json!(["After"]), "{body}");
}

/// Reads the next WebSocket text message as JSON.
#[cfg(feature = "push-changefeed")]
async fn next_ws_json<S>(ws: &mut S) -> Value
where
    S: futures_util::Stream<Item = Result<tungstenite::Message, tungstenite::Error>> + Unpin,
{
    let reply = tokio::time::timeout(std::time::Duration::from_secs(30), ws.next())
        .await
        .expect("no WebSocket message within 30 s")
        .unwrap()
        .unwrap();
    serde_json::from_str(reply.to_text().unwrap()).unwrap()
}

/// WebSocket: a subscription at `since` gets the history from there, once,
/// then live events, also while another subscriber keeps the change hub
/// running (and so ahead of the new subscription's `since`).
#[cfg(feature = "push-changefeed")]
#[tokio::test]
async fn websocket_subscription_sends_history_from_since_then_live() {
    let state = sync_state();
    let db = state.databases().get("default").unwrap().db();
    let mut old = Vec::new();
    for _ in 0..3 {
        old.push(db.create_node(&["Old"]).unwrap().as_u64());
    }
    let since = db.current_epoch().0 - 1;
    // Another subscriber keeps the hub running past the history.
    let _other =
        state
            .change_hub()
            .subscribe("default", db.current_epoch().0 + 1, state.service().clone());
    let base = spawn_server_from_state(state.clone()).await;
    let ws_url = base.replace("http://", "ws://") + "/ws";
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    ws.send(tungstenite::Message::Text(
        json!({"type": "subscribe", "sub_id": "s1", "db": "default", "since": since})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    assert_eq!(next_ws_json(&mut ws).await["type"], "subscribed");

    // The two writes from `since` on, in order.
    let mut ids = Vec::new();
    for _ in 0..2 {
        let body = next_ws_json(&mut ws).await;
        assert_eq!(body["type"], "change", "{body}");
        ids.push(body["event"]["id"].as_u64().unwrap());
    }
    assert_eq!(ids, old[1..]);

    // Then live, with nothing in between and nothing twice.
    let live = db.create_node(&["Live"]).unwrap().as_u64();
    let body = next_ws_json(&mut ws).await;
    assert_eq!(body["event"]["id"], live, "{body}");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    ws.send(tungstenite::Message::Text(
        json!({"type": "ping"}).to_string().into(),
    ))
    .await
    .unwrap();
    let body = next_ws_json(&mut ws).await;
    assert_eq!(body["type"], "pong", "a change arrived twice: {body}");
}

/// WebSocket: a subscribe that reuses a live `sub_id` and fails still
/// replaces the old subscription: it ends, and no change arrives for it.
#[cfg(feature = "push-changefeed")]
#[tokio::test]
async fn websocket_failed_resubscribe_ends_the_subscription_it_replaces() {
    let state = sync_state();
    let db = state.databases().get("default").unwrap().db();
    let base = spawn_server_from_state(state).await;
    let ws_url = base.replace("http://", "ws://") + "/ws";
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    for (target, reply) in [("default", "subscribed"), ("nope", "error")] {
        ws.send(tungstenite::Message::Text(
            json!({"type": "subscribe", "sub_id": "s1", "db": target, "since": 0})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        assert_eq!(
            next_ws_json(&mut ws).await["type"],
            reply,
            "subscribe to {target}"
        );
    }

    db.create_node(&["Unseen"]).unwrap();
    // Give a change time to arrive, then check the next message is the pong.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    ws.send(tungstenite::Message::Text(
        json!({"type": "ping"}).to_string().into(),
    ))
    .await
    .unwrap();
    let body = next_ws_json(&mut ws).await;
    assert_eq!(
        body["type"], "pong",
        "the old subscription still runs: {body}"
    );
}

/// WebSocket: a subscribe to a database that does not exist is an error, not
/// a subscription.
#[cfg(feature = "push-changefeed")]
#[tokio::test]
async fn websocket_subscribe_to_a_missing_database_is_an_error() {
    let base = spawn_server_from_state(sync_state()).await;
    let ws_url = base.replace("http://", "ws://") + "/ws";
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    ws.send(tungstenite::Message::Text(
        json!({"type": "subscribe", "sub_id": "s1", "db": "nope", "since": 0})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let body = next_ws_json(&mut ws).await;
    assert_eq!(body["type"], "error", "{body}");
    assert_eq!(body["id"], "s1");
    assert_eq!(body["error"], "not_found");
}

/// WebSocket: dropping a database ends its subscriptions with a `closed`
/// error, and the connection stays open.
#[cfg(feature = "push-changefeed")]
#[tokio::test]
async fn websocket_subscription_ends_when_its_database_is_dropped() {
    let state = sync_state();
    state
        .databases()
        .create(&grafeo_service::types::CreateDatabaseRequest {
            name: "gone".to_string(),
            database_type: grafeo_service::types::DatabaseType::Lpg,
            storage_mode: grafeo_service::types::StorageMode::InMemory,
            options: grafeo_service::types::DatabaseOptions::default(),
            schema_file: None,
            schema_filename: None,
        })
        .unwrap();
    // A primary opens it with CDC on.
    let db = state.databases().get("gone").unwrap().db();
    let base = spawn_server_from_state(state.clone()).await;
    let ws_url = base.replace("http://", "ws://") + "/ws";
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    ws.send(tungstenite::Message::Text(
        json!({"type": "subscribe", "sub_id": "s1", "db": "gone", "since": 0})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    assert_eq!(next_ws_json(&mut ws).await["type"], "subscribed");
    db.create_node(&["Live"]).unwrap();
    assert_eq!(next_ws_json(&mut ws).await["type"], "change");
    drop(db);

    state.databases().delete("gone").unwrap();
    let body = next_ws_json(&mut ws).await;
    assert_eq!(body["type"], "error", "{body}");
    assert_eq!(body["id"], "s1");
    assert_eq!(body["error"], "closed");

    ws.send(tungstenite::Message::Text(
        json!({"type": "ping"}).to_string().into(),
    ))
    .await
    .unwrap();
    assert_eq!(next_ws_json(&mut ws).await["type"], "pong");
}

/// WebSocket: subscribing again with a `sub_id` in use replaces the old
/// subscription, so each change arrives once.
#[cfg(feature = "push-changefeed")]
#[tokio::test]
async fn websocket_resubscribe_with_the_same_sub_id_replaces_the_subscription() {
    let state = sync_state();
    let db = state.databases().get("default").unwrap().db();
    let base = spawn_server_from_state(state).await;
    let ws_url = base.replace("http://", "ws://") + "/ws";
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    for _ in 0..2 {
        ws.send(tungstenite::Message::Text(
            json!({"type": "subscribe", "sub_id": "s1", "db": "default", "since": 0})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        assert_eq!(next_ws_json(&mut ws).await["type"], "subscribed");
    }

    db.create_node(&["Once"]).unwrap();
    let body = next_ws_json(&mut ws).await;
    assert_eq!(body["type"], "change", "{body}");
    assert_eq!(body["event"]["labels"], json!(["Once"]));

    // Give a second copy time to arrive, then check the next message is
    // the answer to a ping.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    ws.send(tungstenite::Message::Text(
        json!({"type": "ping"}).to_string().into(),
    ))
    .await
    .unwrap();
    let body = next_ws_json(&mut ws).await;
    assert_eq!(body["type"], "pong", "a change arrived twice: {body}");
}

/// SSE: when the history fills its last page exactly, the empty pull after
/// it does not move the live cursor back onto events already sent.
#[cfg(feature = "push-changefeed")]
#[tokio::test]
async fn sse_stream_after_an_exactly_full_page_sends_no_event_twice() {
    let state = sync_state();
    let db = state.databases().get("default").unwrap().db();
    db.batch_create_nodes_with_labels(&["Page"], vec![std::collections::HashMap::new(); 10_000])
        .unwrap();
    let base = spawn_server_from_state(state).await;

    let mut resp = Client::new()
        .get(format!("{base}/db/default/changes/stream?since=0"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let mut pending = String::new();
    for _ in 0..10_000 {
        next_sse_data(&mut resp, &mut pending).await;
    }
    db.create_node(&["Live"]).unwrap();
    let live = next_sse_data(&mut resp, &mut pending).await;
    assert_eq!(live["labels"], json!(["Live"]), "{live}");
}

// ---------------------------------------------------------------------------
// WebSocket error paths
// ---------------------------------------------------------------------------

#[tokio::test]
async fn websocket_query_bad_syntax_returns_error() {
    let base = spawn_server().await;
    let ws_url = base.replace("http://", "ws://") + "/ws";

    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    // Send a query with invalid GQL: should produce a "bad_request" error frame.
    ws.send(tungstenite::Message::Text(
        json!({
            "type": "query",
            "id": "err1",
            "query": "NOT VALID SYNTAX !!!"
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();

    let reply = ws.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "error");
    assert_eq!(body["id"], "err1");
    assert_eq!(body["error"], "bad_request");
    assert!(
        body["detail"].is_string(),
        "detail should carry the parse error"
    );
}

#[tokio::test]
async fn websocket_query_nonexistent_database_returns_not_found() {
    let base = spawn_server().await;
    let ws_url = base.replace("http://", "ws://") + "/ws";

    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    ws.send(tungstenite::Message::Text(
        json!({
            "type": "query",
            "id": "db-miss",
            "query": "MATCH (n) RETURN n",
            "database": "no_such_db"
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();

    let reply = ws.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "error");
    assert_eq!(body["id"], "db-miss");
    assert_eq!(body["error"], "not_found");
}

#[tokio::test]
async fn websocket_query_without_id_omits_id_in_response() {
    let base = spawn_server().await;
    let ws_url = base.replace("http://", "ws://") + "/ws";

    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    // No "id" field in the message.
    ws.send(tungstenite::Message::Text(
        json!({
            "type": "query",
            "query": "MATCH (n) RETURN count(n)"
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();

    let reply = ws.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "result");
    assert!(
        body["id"].is_null(),
        "id should be absent when not provided"
    );
}

#[tokio::test]
async fn websocket_query_with_language_field() {
    let base = spawn_server().await;
    let ws_url = base.replace("http://", "ws://") + "/ws";

    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    ws.send(tungstenite::Message::Text(
        json!({
            "type": "query",
            "id": "cyq",
            "query": "MATCH (n) RETURN count(n) AS c",
            "language": "cypher"
        })
        .to_string()
        .into(),
    ))
    .await
    .unwrap();

    let reply = ws.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "result");
    assert_eq!(body["id"], "cyq");
    assert!(body["rows"].is_array());
}

// ---------------------------------------------------------------------------
// Rate limit: window reset
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rate_limit_resets_after_window_expires() {
    // 2-request window that expires after 300 ms.
    let state = grafeo_server::AppState::new_in_memory_with_rate_limit(
        300,
        2,
        std::time::Duration::from_millis(300),
    );
    let app = grafeo_server::router(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let base = format!("http://{addr}");
    let client = Client::new();

    // Exhaust the window.
    for _ in 0..2 {
        let r = client.get(format!("{base}/health")).send().await.unwrap();
        assert_eq!(r.status(), 200);
    }
    let r = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(r.status(), 429, "third request should be rate-limited");

    // Wait for the window to expire then verify the counter resets.
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;

    let r = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(
        r.status(),
        200,
        "first request in new window should succeed"
    );
}

// ---------------------------------------------------------------------------
// Transaction error paths
// ---------------------------------------------------------------------------

#[tokio::test]
async fn tx_begin_on_nonexistent_database_returns_404() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/tx/begin"))
        .json(&json!({"database": "ghost_db"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "not_found");
}

#[tokio::test]
async fn tx_query_with_expired_session_returns_404() {
    // Use a TTL-1 server so the session expires almost immediately.
    let state = grafeo_server::AppState::new_in_memory(1);
    let base = spawn_server_from_state(state).await;
    let client = Client::new();

    // Open a session.
    let resp = client
        .post(format!("{base}/tx/begin"))
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    let session_id = body["session_id"].as_str().unwrap().to_string();

    // Wait for the 1-second TTL to expire.
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;

    // A query against the expired session should return 404.
    let resp = client
        .post(format!("{base}/tx/query"))
        .header("X-Session-Id", &session_id)
        .json(&json!({"query": "MATCH (n) RETURN n"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "session_not_found");
}

// ---------------------------------------------------------------------------
// Database info: 404 on missing database
// ---------------------------------------------------------------------------

#[tokio::test]
async fn database_info_not_found_returns_404() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/db/no_such_database"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "not_found");
}

#[tokio::test]
async fn database_stats_not_found_returns_404() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/db/no_such_database/stats"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn database_schema_not_found_returns_404() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .get(format!("{base}/db/no_such_database/schema"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

// ---------------------------------------------------------------------------
// Query on nonexistent database returns 404
// ---------------------------------------------------------------------------

#[tokio::test]
async fn query_on_nonexistent_database_returns_404() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({
            "query": "MATCH (n) RETURN n",
            "database": "ghost_db"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "not_found");
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_route_returns_routing_table() {
    let (_http, bolt_addr) = spawn_server_with_bolt().await;

    // Exercises GrafeoBackend::route via a low-level ROUTE message.
    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();

    let conn = session.connection();
    conn.send(&boltr::message::request::ClientMessage::Route {
        routing: boltr::types::BoltDict::new(),
        bookmarks: vec![],
        extra: boltr::types::BoltDict::new(),
    })
    .await
    .expect("ROUTE send failed");

    let response = conn.recv().await.expect("ROUTE recv failed");
    match response {
        boltr::message::response::ServerMessage::Success { metadata } => {
            let rt = metadata.get("rt").expect("response should contain 'rt'");
            let boltr::types::BoltValue::Dict(rt_dict) = rt else {
                panic!("'rt' should be a Dict");
            };
            assert!(
                rt_dict.contains_key("servers"),
                "routing table needs servers"
            );
            assert!(rt_dict.contains_key("ttl"), "routing table needs ttl");
        }
        other => panic!("expected SUCCESS after ROUTE, got {other:?}"),
    }

    session.close().await.unwrap();
}

/// The addresses of every role in the routing table ROUTE answers with, for
/// a driver that says it dialed `dialed`.
#[cfg(feature = "bolt")]
async fn routed_addresses(bolt_addr: SocketAddr, dialed: Option<&str>) -> Vec<String> {
    use boltr::types::{BoltDict, BoltValue};
    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();
    let routing: BoltDict = dialed
        .map(|address| {
            (
                "address".to_string(),
                BoltValue::String(address.to_string()),
            )
        })
        .into_iter()
        .collect();
    let conn = session.connection();
    conn.send(&boltr::message::request::ClientMessage::Route {
        routing,
        bookmarks: vec![],
        extra: BoltDict::new(),
    })
    .await
    .unwrap();
    let boltr::message::response::ServerMessage::Success { metadata } = conn.recv().await.unwrap()
    else {
        panic!("expected SUCCESS after ROUTE");
    };
    let Some(BoltValue::Dict(rt)) = metadata.get("rt") else {
        panic!("no routing table in {metadata:?}");
    };
    let Some(BoltValue::List(servers)) = rt.get("servers") else {
        panic!("no servers in {rt:?}");
    };
    let mut addresses = Vec::new();
    for server in servers {
        let BoltValue::Dict(server) = server else {
            panic!("a server is a dict: {server:?}");
        };
        let Some(BoltValue::List(list)) = server.get("addresses") else {
            panic!("no addresses in {server:?}");
        };
        addresses.extend(list.iter().filter_map(|a| a.as_str().map(str::to_owned)));
    }
    session.close().await.unwrap();
    addresses
}

/// Bound to every interface (the Docker images bind 0.0.0.0), ROUTE answers
/// with the address the driver dialed: it used to answer `0.0.0.0:7687`, so
/// `neo4j://` drivers found no server to write to. A specific bind address
/// is still the one advertised.
#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_route_advertises_a_reachable_address() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    drop(listener);
    // As main.rs wires a `--host 0.0.0.0` server; the test listens on loopback.
    let unspecified = SocketAddr::new(std::net::Ipv4Addr::UNSPECIFIED.into(), addr.port());
    let backend =
        grafeo_boltr::GrafeoBackend::new(grafeo_service::ServiceState::new_in_memory(300))
            .with_advertise_addr(unspecified);
    tokio::spawn(async move {
        grafeo_boltr::serve(backend, addr, grafeo_boltr::BoltrOptions::default())
            .await
            .unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let dialed = format!("localhost:{}", addr.port());
    for addresses in [
        routed_addresses(addr, Some(&dialed)).await,
        routed_addresses(addr, None).await,
    ] {
        assert_eq!(addresses.len(), 3, "{addresses:?}");
        assert!(addresses.iter().all(|a| *a == dialed), "{addresses:?}");
    }

    let (_http, bolt_addr) = spawn_server_with_bolt().await;
    let addresses = routed_addresses(bolt_addr, Some("elsewhere:7687")).await;
    assert!(
        addresses.iter().all(|a| *a == bolt_addr.to_string()),
        "{addresses:?}"
    );
}

// ---------------------------------------------------------------------------
// Backup & Restore
// ---------------------------------------------------------------------------

/// Boots a server with persistent storage and backup configured.
/// Returns (base_url, data_tempdir, backup_tempdir).
async fn spawn_server_with_backup() -> (String, TempDir, TempDir) {
    let data_dir = TempDir::new().unwrap();
    let backup_dir = TempDir::new().unwrap();
    let config = grafeo_service::ServiceConfig {
        data_dir: Some(data_dir.path().to_str().unwrap().to_string()),
        read_only: false,
        allow_external_access: false,
        session_ttl: 300,
        query_timeout: 30,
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
        replication_mode: grafeo_service::replication::ReplicationMode::Standalone,
        backup_dir: Some(backup_dir.path().to_str().unwrap().to_string()),
        backup_retention: None,
        audit: None,
    };
    let service = grafeo_service::ServiceState::new(&config);
    let state = grafeo_server::AppState::new(
        service,
        vec![],
        grafeo_service::types::EnabledFeatures::default(),
    );
    let base = spawn_server_from_state(state).await;
    (base, data_dir, backup_dir)
}

#[tokio::test]
async fn backup_requires_configuration() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn backup_create_and_list() {
    let (base, _data, _dir) = spawn_server_with_backup().await;
    let client = Client::new();

    // Create a backup
    let resp = client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["database"], "default");
    assert!(body["filename"].as_str().unwrap().ends_with(".grafeo"));
    assert!(body["size_bytes"].as_u64().unwrap() > 0);

    // List backups for this database
    let resp = client
        .get(format!("{base}/admin/default/backups"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let backups: Vec<Value> = resp.json().await.unwrap();
    assert_eq!(backups.len(), 1);
    assert_eq!(backups[0]["database"], "default");
}

#[tokio::test]
async fn backup_list_all() {
    let (base, _data, _dir) = spawn_server_with_backup().await;
    let client = Client::new();

    client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap();

    let resp = client.get(format!("{base}/backups")).send().await.unwrap();
    assert_eq!(resp.status(), 200);

    let backups: Vec<Value> = resp.json().await.unwrap();
    assert_eq!(backups.len(), 1);
}

#[tokio::test]
async fn backup_not_found_database() {
    let (base, _data, _dir) = spawn_server_with_backup().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/nonexistent/backup"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn backup_delete() {
    let (base, _data, _dir) = spawn_server_with_backup().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    let filename = body["filename"].as_str().unwrap();

    let resp = client
        .delete(format!("{base}/admin/default/backups/{filename}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let resp = client
        .get(format!("{base}/admin/default/backups"))
        .send()
        .await
        .unwrap();
    let backups: Vec<Value> = resp.json().await.unwrap();
    assert_eq!(backups, [] as [serde_json::Value; 0]);
}

#[tokio::test]
async fn backup_delete_not_found() {
    let (base, _data, _dir) = spawn_server_with_backup().await;
    let client = Client::new();

    let resp = client
        .delete(format!("{base}/admin/default/backups/nonexistent.grafeo"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn backup_download() {
    let (base, _data, _dir) = spawn_server_with_backup().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    let filename = body["filename"].as_str().unwrap();
    let size = body["size_bytes"].as_u64().unwrap();

    let resp = client
        .get(format!("{base}/admin/default/backups/download/{filename}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers()
            .get("content-disposition")
            .unwrap()
            .to_str()
            .unwrap(),
        &format!("attachment; filename=\"{filename}\"")
    );

    let bytes = resp.bytes().await.unwrap();
    assert_eq!(bytes.len() as u64, size);
}

#[tokio::test]
async fn backup_download_not_found() {
    let (base, _data, _dir) = spawn_server_with_backup().await;
    let client = Client::new();

    let resp = client
        .get(format!(
            "{base}/admin/default/backups/download/nonexistent.grafeo"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn restore_requires_backup_config() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/default/restore"))
        .json(&json!({ "backup": "something.grafeo" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn restore_in_memory_rejected() {
    let (base, _data, _dir) = spawn_server_with_backup().await;
    let client = Client::new();

    // Create an in-memory database
    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({
            "name": "memdb",
            "database_type": "Lpg",
            "storage_mode": "InMemory"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Create a backup of the persistent default db so we have a file
    let resp = client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    let filename = body["filename"].as_str().unwrap();

    // Restore to the in-memory db should fail
    let resp = client
        .post(format!("{base}/admin/memdb/restore"))
        .json(&json!({ "backup": filename }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

/// Boots a server with persistent storage and backup configured.
/// Returns (base_url, data_tempdir, backup_tempdir).
async fn spawn_server_persistent_backup() -> (String, TempDir, TempDir) {
    let data_dir = TempDir::new().unwrap();
    let backup_dir = TempDir::new().unwrap();
    let config = grafeo_service::ServiceConfig {
        data_dir: Some(data_dir.path().to_str().unwrap().to_string()),
        read_only: false,
        allow_external_access: false,
        session_ttl: 300,
        query_timeout: 30,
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
        replication_mode: grafeo_service::replication::ReplicationMode::Standalone,
        backup_dir: Some(backup_dir.path().to_str().unwrap().to_string()),
        backup_retention: None,
        audit: None,
    };
    let service = grafeo_service::ServiceState::new(&config);
    let state = grafeo_server::AppState::new(
        service,
        vec![],
        grafeo_service::types::EnabledFeatures::default(),
    );
    let base = spawn_server_from_state(state).await;
    (base, data_dir, backup_dir)
}

/// Same as above but with retention configured.
async fn spawn_server_persistent_backup_with_retention(keep: usize) -> (String, TempDir, TempDir) {
    let data_dir = TempDir::new().unwrap();
    let backup_dir = TempDir::new().unwrap();
    let config = grafeo_service::ServiceConfig {
        data_dir: Some(data_dir.path().to_str().unwrap().to_string()),
        read_only: false,
        allow_external_access: false,
        session_ttl: 300,
        query_timeout: 30,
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
        replication_mode: grafeo_service::replication::ReplicationMode::Standalone,
        backup_dir: Some(backup_dir.path().to_str().unwrap().to_string()),
        backup_retention: Some(keep),
        audit: None,
    };
    let service = grafeo_service::ServiceState::new(&config);
    let state = grafeo_server::AppState::new(
        service,
        vec![],
        grafeo_service::types::EnabledFeatures::default(),
    );
    let base = spawn_server_from_state(state).await;
    (base, data_dir, backup_dir)
}

/// Helper: create N nodes on a database via GQL.
async fn seed_nodes(client: &Client, base: &str, db: &str, count: usize) {
    for i in 0..count {
        client
            .post(format!("{base}/query"))
            .json(&json!({
                "query": format!("CREATE (:Item {{idx: {i}}})"),
                "database": db,
            }))
            .send()
            .await
            .unwrap();
    }
}

/// Helper: get node count for a database.
async fn db_node_count(client: &Client, base: &str, db: &str) -> u64 {
    let resp: Value = client
        .get(format!("{base}/db/{db}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    resp["node_count"].as_u64().unwrap()
}

#[tokio::test]
async fn restore_data_rollback() {
    let (base, _data, _backup) = spawn_server_persistent_backup().await;
    let client = Client::new();

    // Seed 10 nodes
    seed_nodes(&client, &base, "default", 10).await;
    assert_eq!(db_node_count(&client, &base, "default").await, 10);

    // Backup
    let resp: Value = client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let filename = resp["filename"].as_str().unwrap().to_string();
    assert_eq!(resp["kind"], "full");

    // Add more nodes
    seed_nodes(&client, &base, "default", 5).await;
    assert_eq!(db_node_count(&client, &base, "default").await, 15);

    // Restore: should roll back to 10
    let resp = client
        .post(format!("{base}/admin/default/restore"))
        .json(&json!({ "backup": filename }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(db_node_count(&client, &base, "default").await, 10);
}

#[tokio::test]
async fn restore_cross_database_copies_source_into_target() {
    // Cross-instance restore: backup default, restore it into a different
    // database. This is the "backup from prod, restore to staging" flow
    // from issue #51.
    let (base, _data, _backup) = spawn_server_persistent_backup().await;
    let client = Client::new();

    // Seed 7 nodes into `default` and take a backup.
    seed_nodes(&client, &base, "default", 7).await;
    let resp: Value = client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let filename = resp["filename"].as_str().unwrap().to_string();

    // Create a separate empty persistent database.
    let create = client
        .post(format!("{base}/db"))
        .json(&json!({
            "name": "staging",
            "database_type": "Lpg",
            "storage_mode": "Persistent",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(create.status(), 200);
    assert_eq!(db_node_count(&client, &base, "staging").await, 0);

    // Restore default's backup into staging. Without source_db this
    // would 404 because staging's backup directory is empty.
    let restore = client
        .post(format!("{base}/admin/staging/restore"))
        .json(&json!({ "backup": filename, "source_db": "default" }))
        .send()
        .await
        .unwrap();
    assert_eq!(restore.status(), 200);

    // staging should now hold the 7 nodes from default's snapshot.
    assert_eq!(db_node_count(&client, &base, "staging").await, 7);
    // default is untouched.
    assert_eq!(db_node_count(&client, &base, "default").await, 7);
}

#[tokio::test]
async fn restore_cross_database_rejects_unknown_source() {
    // Asking for a source_db that has no backup subdirectory should
    // return 404 rather than silently falling back to the target's dir.
    let (base, _data, _backup) = spawn_server_persistent_backup().await;
    let client = Client::new();

    seed_nodes(&client, &base, "default", 3).await;
    let resp: Value = client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let filename = resp["filename"].as_str().unwrap().to_string();

    let restore = client
        .post(format!("{base}/admin/default/restore"))
        .json(&json!({ "backup": filename, "source_db": "nonexistent" }))
        .send()
        .await
        .unwrap();
    assert_eq!(restore.status(), 404);
}

#[tokio::test]
async fn restore_rejects_source_db_traversal() {
    // A source_db containing `..` or `/` must be rejected before it ever
    // hits the filesystem. Same defence-in-depth as target db and backup
    // filename.
    let (base, _data, _backup) = spawn_server_persistent_backup().await;
    let client = Client::new();

    for evil in ["../etc", "foo/bar", "..\\etc", ".."] {
        let restore = client
            .post(format!("{base}/admin/default/restore"))
            .json(&json!({ "backup": "anything.grafeo", "source_db": evil }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            restore.status(),
            400,
            "source_db '{evil}' should be rejected"
        );
    }
}

#[tokio::test]
async fn restore_same_database_still_works_without_source_db() {
    // Back-compat: callers that don't send source_db get the same-database
    // restore behaviour. Covers the happy path for existing clients.
    let (base, _data, _backup) = spawn_server_persistent_backup().await;
    let client = Client::new();

    seed_nodes(&client, &base, "default", 4).await;
    let resp: Value = client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let filename = resp["filename"].as_str().unwrap().to_string();

    seed_nodes(&client, &base, "default", 6).await;
    assert_eq!(db_node_count(&client, &base, "default").await, 10);

    let restore = client
        .post(format!("{base}/admin/default/restore"))
        .json(&json!({ "backup": filename }))
        .send()
        .await
        .unwrap();
    assert_eq!(restore.status(), 200);
    assert_eq!(db_node_count(&client, &base, "default").await, 4);
}

#[tokio::test]
async fn restore_creates_safety_backup() {
    let (base, _data, _backup) = spawn_server_persistent_backup().await;
    let client = Client::new();

    // Backup
    let resp: Value = client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let filename = resp["filename"].as_str().unwrap().to_string();

    // Restore
    client
        .post(format!("{base}/admin/default/restore"))
        .json(&json!({ "backup": filename }))
        .send()
        .await
        .unwrap();

    // Should now have 2 backups: original + safety
    let backups: Vec<Value> = client
        .get(format!("{base}/admin/default/backups"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(backups.len(), 2);
}

#[tokio::test]
async fn backup_retention_enforced() {
    let (base, _data, _backup) = spawn_server_persistent_backup_with_retention(3).await;
    let client = Client::new();

    // Create 5 backups
    for _ in 0..5 {
        client
            .post(format!("{base}/admin/default/backup"))
            .send()
            .await
            .unwrap();
    }

    let backups: Vec<Value> = client
        .get(format!("{base}/admin/default/backups"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        backups.len() <= 3,
        "retention should keep at most 3, got {}",
        backups.len()
    );
}

#[tokio::test]
async fn backup_download_integrity() {
    let (base, _data, backup_dir) = spawn_server_persistent_backup().await;
    let client = Client::new();

    seed_nodes(&client, &base, "default", 10).await;

    // Backup and download
    let resp: Value = client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let filename = resp["filename"].as_str().unwrap().to_string();

    let bytes = client
        .get(format!("{base}/admin/default/backups/download/{filename}"))
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert!(!bytes.is_empty());

    // Write downloaded bytes as a new file in the backup dir
    let db_backup = backup_dir.path().join("default");
    std::fs::create_dir_all(&db_backup).unwrap();
    let copy_path = db_backup.join("downloaded_copy.grafeo");
    std::fs::write(&copy_path, &bytes).unwrap();

    // Mutate
    seed_nodes(&client, &base, "default", 5).await;
    assert_eq!(db_node_count(&client, &base, "default").await, 15);

    // Restore from the downloaded copy
    let resp = client
        .post(format!("{base}/admin/default/restore"))
        .json(&json!({ "backup": "downloaded_copy.grafeo" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(db_node_count(&client, &base, "default").await, 10);
}

#[tokio::test]
async fn restore_corrupt_backup_recovers() {
    let (base, _data, backup_dir) = spawn_server_persistent_backup().await;
    let client = Client::new();

    seed_nodes(&client, &base, "default", 10).await;

    // Write a corrupt file
    let db_backup = backup_dir.path().join("default");
    std::fs::create_dir_all(&db_backup).unwrap();
    std::fs::write(db_backup.join("corrupt.grafeo"), b"garbage").unwrap();

    let resp = client
        .post(format!("{base}/admin/default/restore"))
        .json(&json!({ "backup": "corrupt.grafeo" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 500);

    // Database should still be functional with original data
    assert_eq!(db_node_count(&client, &base, "default").await, 10);
}

#[tokio::test]
async fn restore_concurrent_conflict() {
    let (base, _data, _backup) = spawn_server_persistent_backup().await;
    let client = Client::new();

    let resp: Value = client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let filename = resp["filename"].as_str().unwrap().to_string();

    // Fire two restores concurrently
    let base2 = base.clone();
    let filename2 = filename.clone();
    let (r1, r2) = tokio::join!(
        async {
            reqwest::Client::new()
                .post(format!("{base}/admin/default/restore"))
                .json(&json!({ "backup": filename }))
                .send()
                .await
                .unwrap()
        },
        async {
            reqwest::Client::new()
                .post(format!("{base2}/admin/default/restore"))
                .json(&json!({ "backup": filename2 }))
                .send()
                .await
                .unwrap()
        },
    );

    let statuses = [r1.status().as_u16(), r2.status().as_u16()];
    let mut sorted = statuses;
    sorted.sort_unstable();

    // One should succeed (200), the other should get conflict (409)
    // or internal error (500) if the safety backup timestamp collided.
    // At minimum, one must succeed.
    assert!(
        sorted[0] == 200 || sorted[1] == 200,
        "at least one restore should succeed, got {:?}",
        statuses
    );
}

#[tokio::test]
async fn restore_path_traversal_rejected() {
    let (base, _data, _backup) = spawn_server_persistent_backup().await;
    let client = Client::new();

    for payload in ["../../../etc/passwd", "..%2Fetc", "foo/../../bar"] {
        let resp = client
            .post(format!("{base}/admin/default/restore"))
            .json(&json!({ "backup": payload }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            400,
            "path traversal not blocked for: {payload}"
        );
    }
}

#[tokio::test]
async fn backup_filenames_unique_rapid() {
    let (base, _data, _backup) = spawn_server_persistent_backup().await;
    let client = Client::new();

    let r1: Value = client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let r2: Value = client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    assert_ne!(
        r1["filename"], r2["filename"],
        "rapid backups should have unique filenames"
    );
}

#[tokio::test]
async fn backup_multi_database_isolation() {
    let (base, _data, _backup) = spawn_server_persistent_backup().await;
    let client = Client::new();

    // Create second database
    client
        .post(format!("{base}/db"))
        .json(&json!({
            "name": "second",
            "storage_mode": "Persistent",
        }))
        .send()
        .await
        .unwrap();

    // Backup both
    client
        .post(format!("{base}/admin/default/backup"))
        .send()
        .await
        .unwrap();
    client
        .post(format!("{base}/admin/second/backup"))
        .send()
        .await
        .unwrap();

    // List-all should have both
    let all: Vec<Value> = client
        .get(format!("{base}/backups"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(all.len(), 2);

    let dbs: std::collections::HashSet<&str> = all
        .iter()
        .map(|b| b["database"].as_str().unwrap())
        .collect();
    assert!(dbs.contains("default"));
    assert!(dbs.contains("second"));

    // Per-database listing should be isolated
    let default_backups: Vec<Value> = client
        .get(format!("{base}/admin/default/backups"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(default_backups.len(), 1);
    assert_eq!(default_backups[0]["database"], "default");

    let second_backups: Vec<Value> = client
        .get(format!("{base}/admin/second/backups"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(second_backups.len(), 1);
    assert_eq!(second_backups[0]["database"], "second");
}

// ---------------------------------------------------------------------------
// GWP Identity-Aware Authentication
// ---------------------------------------------------------------------------

#[cfg(all(feature = "gwp", feature = "auth"))]
async fn spawn_gwp_with_auth(token: &str) -> String {
    let service = grafeo_service::ServiceState::new_in_memory_with_auth(300, token.to_string());
    let gwp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gwp_addr: SocketAddr = gwp_listener.local_addr().unwrap();
    drop(gwp_listener);

    let auth_provider = service.auth().cloned();
    let backend = grafeo_gwp::GrafeoBackend::new(service);
    let options = grafeo_gwp::GwpOptions {
        auth_provider,
        ..Default::default()
    };
    tokio::spawn(async move {
        grafeo_gwp::serve(backend, gwp_addr, options).await.unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    format!("http://{gwp_addr}")
}

#[cfg(all(feature = "gwp", feature = "auth"))]
#[tokio::test]
async fn gwp_auth_bearer_token_allows_query() {
    let gwp_endpoint = spawn_gwp_with_auth("test-gwp-token").await;

    let channel = tonic::transport::Channel::from_shared(gwp_endpoint)
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut session_client =
        gwp::proto::session_service_client::SessionServiceClient::new(channel.clone());
    let mut gql_client = gwp::proto::gql_service_client::GqlServiceClient::new(channel);

    // Handshake with valid bearer token
    let resp = session_client
        .handshake(gwp::proto::HandshakeRequest {
            protocol_version: 1,
            credentials: Some(gwp::proto::AuthCredentials {
                method: Some(gwp::proto::auth_credentials::Method::BearerToken(
                    "test-gwp-token".to_string(),
                )),
            }),
            client_info: std::collections::HashMap::new(),
        })
        .await
        .expect("handshake with valid token should succeed");

    let session_id = resp.into_inner().session_id;
    assert_ne!(session_id, "");

    // Execute a query (admin token can write)
    let stream = gql_client
        .execute(gwp::proto::ExecuteRequest {
            session_id: session_id.clone(),
            statement: "CREATE (:GwpAuthTest {val: 42})".to_string(),
            parameters: std::collections::HashMap::new(),
            transaction_id: None,
        })
        .await
        .expect("gRPC call should succeed, error is in stream")
        .into_inner();

    use futures_util::StreamExt as _;
    let mut stream = stream;
    let mut found_success = false;
    while let Some(msg) = stream.next().await {
        if let Ok(resp) = msg
            && let Some(gwp::proto::execute_response::Frame::Summary(summary)) = resp.frame
            && let Some(status) = summary.status
            && status.code == "00000"
        {
            found_success = true;
        }
    }
    assert!(
        found_success,
        "admin token should allow writes and return success status"
    );

    // Close session
    session_client
        .close_session(gwp::proto::CloseSessionRequest {
            session_id: session_id.clone(),
        })
        .await
        .unwrap();
}

#[cfg(all(feature = "gwp", feature = "auth"))]
#[tokio::test]
async fn gwp_auth_invalid_token_rejected() {
    let gwp_endpoint = spawn_gwp_with_auth("test-gwp-token").await;

    let channel = tonic::transport::Channel::from_shared(gwp_endpoint)
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut session_client = gwp::proto::session_service_client::SessionServiceClient::new(channel);

    // Handshake with invalid bearer token
    let result = session_client
        .handshake(gwp::proto::HandshakeRequest {
            protocol_version: 1,
            credentials: Some(gwp::proto::AuthCredentials {
                method: Some(gwp::proto::auth_credentials::Method::BearerToken(
                    "wrong-token".to_string(),
                )),
            }),
            client_info: std::collections::HashMap::new(),
        })
        .await;

    assert!(result.is_err(), "invalid token should be rejected");
}

#[cfg(all(feature = "gwp", feature = "auth"))]
#[tokio::test]
async fn gwp_auth_read_only_token_cannot_write() {
    use grafeo_service::auth::{TokenRecord, TokenScope};
    use grafeo_service::token_service::hash_token;
    use grafeo_service::token_store::TokenStore;

    let tmp_dir = tempfile::tempdir().unwrap();
    let store_path = tmp_dir.path().join("tokens.json");
    let store = std::sync::Arc::new(TokenStore::load(&store_path).unwrap());

    // Insert a read-only token
    let ro_token = "read-only-gwp-token";
    store
        .insert(TokenRecord {
            id: "tok-ro".to_string(),
            name: "ro-client".to_string(),
            token_hash: hash_token(ro_token),
            scope: TokenScope {
                role: grafeo_service::auth::Role::ReadOnly,
                databases: vec![],
            },
            created_at: "2026-01-01T00:00:00Z".to_string(),
            expires_at: None,
        })
        .unwrap();

    // Create service with token store
    let provider = grafeo_service::auth::AuthProvider::with_token_store(
        Some("admin-token".to_string()),
        None,
        None,
        store,
    )
    .unwrap();

    let service = grafeo_service::ServiceState::new_in_memory_with_auth_provider(300, provider);

    let gwp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gwp_addr: SocketAddr = gwp_listener.local_addr().unwrap();
    drop(gwp_listener);

    let auth_provider = service.auth().cloned();
    let backend = grafeo_gwp::GrafeoBackend::new(service);
    let options = grafeo_gwp::GwpOptions {
        auth_provider,
        ..Default::default()
    };
    tokio::spawn(async move {
        grafeo_gwp::serve(backend, gwp_addr, options).await.unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let gwp_endpoint = format!("http://{gwp_addr}");
    let channel = tonic::transport::Channel::from_shared(gwp_endpoint)
        .unwrap()
        .connect()
        .await
        .unwrap();
    let mut session_client =
        gwp::proto::session_service_client::SessionServiceClient::new(channel.clone());
    let mut gql_client = gwp::proto::gql_service_client::GqlServiceClient::new(channel);

    // Handshake with read-only token
    let resp = session_client
        .handshake(gwp::proto::HandshakeRequest {
            protocol_version: 1,
            credentials: Some(gwp::proto::AuthCredentials {
                method: Some(gwp::proto::auth_credentials::Method::BearerToken(
                    ro_token.to_string(),
                )),
            }),
            client_info: std::collections::HashMap::new(),
        })
        .await
        .expect("handshake with read-only token should succeed");

    let session_id = resp.into_inner().session_id;

    // Write should fail (read-only identity).
    // GWP wraps errors in the summary frame, so we consume the stream.
    let mut stream = gql_client
        .execute(gwp::proto::ExecuteRequest {
            session_id: session_id.clone(),
            statement: "CREATE (:Forbidden {val: 1})".to_string(),
            parameters: std::collections::HashMap::new(),
            transaction_id: None,
        })
        .await
        .expect("gRPC call should succeed, error is in stream")
        .into_inner();

    use futures_util::StreamExt;
    let mut found_error = false;
    while let Some(msg) = stream.next().await {
        if let Ok(resp) = msg
            && let Some(gwp::proto::execute_response::Frame::Summary(summary)) = resp.frame
            && let Some(status) = summary.status
            && status.code != "00000"
        {
            // A non-success GQLSTATUS indicates an error.
            found_error = true;
        }
    }
    assert!(found_error, "read-only token should not allow writes");
}

// ---------------------------------------------------------------------------
// BoltR Identity-Aware Authentication
// ---------------------------------------------------------------------------

#[cfg(all(feature = "bolt", feature = "auth"))]
async fn spawn_bolt_with_auth(token: &str) -> SocketAddr {
    let service = grafeo_service::ServiceState::new_in_memory_with_auth(300, token.to_string());
    let bolt_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bolt_addr: SocketAddr = bolt_listener.local_addr().unwrap();
    drop(bolt_listener);

    let auth_provider = service.auth().cloned();
    let backend = grafeo_boltr::GrafeoBackend::new(service).with_advertise_addr(bolt_addr);
    let options = grafeo_boltr::BoltrOptions {
        auth_provider,
        ..Default::default()
    };
    tokio::spawn(async move {
        grafeo_boltr::serve(backend, bolt_addr, options)
            .await
            .unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    bolt_addr
}

#[cfg(all(feature = "bolt", feature = "auth"))]
#[tokio::test]
async fn bolt_auth_bearer_token_allows_query() {
    let bolt_addr = spawn_bolt_with_auth("test-bolt-token").await;

    // Connect with bearer authentication
    let mut conn = boltr::client::BoltConnection::connect(bolt_addr)
        .await
        .unwrap();
    let extra = boltr::types::BoltDict::from([(
        "user_agent".to_string(),
        boltr::types::BoltValue::String("test-client".to_string()),
    )]);
    conn.hello(extra).await.unwrap();
    conn.logon("bearer", None, Some("test-bolt-token"))
        .await
        .expect("bearer logon with valid token should succeed");

    // Execute a write query (admin token)
    let _meta = conn
        .run(
            "CREATE (:BoltAuthTest {val: 42})",
            std::collections::HashMap::new(),
            boltr::types::BoltDict::new(),
        )
        .await
        .unwrap();
    let _summary = conn.pull_all().await.unwrap();
}

#[cfg(all(feature = "bolt", feature = "auth"))]
#[tokio::test]
async fn bolt_auth_invalid_token_rejected() {
    let bolt_addr = spawn_bolt_with_auth("test-bolt-token").await;

    let mut conn = boltr::client::BoltConnection::connect(bolt_addr)
        .await
        .unwrap();
    let extra = boltr::types::BoltDict::from([(
        "user_agent".to_string(),
        boltr::types::BoltValue::String("test-client".to_string()),
    )]);
    conn.hello(extra).await.unwrap();
    let result = conn.logon("bearer", None, Some("wrong-token")).await;
    assert!(result.is_err(), "invalid token should be rejected");
}

/// Regression for the RESET authentication bypass (boltr 0.2.0): a failed
/// LOGON, then RESET, then RUN must not run the statement. boltr 0.3.0 closes
/// the connection after the failed LOGON; with 0.2.0 the server's own guard
/// (no engine session before LOGON) refuses the RUN. Either way nothing runs.
#[cfg(all(feature = "bolt", feature = "auth"))]
#[tokio::test]
async fn bolt_failed_logon_then_reset_then_run_is_refused() {
    use boltr::message::ClientMessage;
    use boltr::message::ServerMessage;

    let service =
        grafeo_service::ServiceState::new_in_memory_with_auth(300, "the-token".to_string());
    let bolt_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bolt_addr: SocketAddr = bolt_listener.local_addr().unwrap();
    drop(bolt_listener);
    let options = grafeo_boltr::BoltrOptions {
        auth_provider: service.auth().cloned(),
        ..Default::default()
    };
    let backend = grafeo_boltr::GrafeoBackend::new(service.clone());
    tokio::spawn(async move {
        grafeo_boltr::serve(backend, bolt_addr, options)
            .await
            .unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let mut conn = boltr::client::BoltConnection::connect(bolt_addr)
        .await
        .unwrap();
    conn.hello(boltr::types::BoltDict::from([(
        "user_agent".to_string(),
        boltr::types::BoltValue::String("bypass-test".to_string()),
    )]))
    .await
    .unwrap();
    assert!(
        conn.logon("bearer", None, Some("wrong-token"))
            .await
            .is_err()
    );

    // RESET, then RUN a write. The server either closed the connection or
    // answers RUN with a FAILURE (after RESET's own answer); it never
    // answers RUN with SUCCESS.
    let mut ran = false;
    if conn.send(&ClientMessage::Reset).await.is_ok() {
        let _reset_answer = conn.recv().await;
        if conn
            .send(&ClientMessage::Run {
                query: "INSERT (:Bypass)".to_string(),
                parameters: std::collections::HashMap::new(),
                extra: boltr::types::BoltDict::new(),
            })
            .await
            .is_ok()
        {
            ran = matches!(conn.recv().await, Ok(ServerMessage::Success { .. }));
            if conn.send(&ClientMessage::pull_all()).await.is_ok() {
                let _ = conn.recv().await;
            }
        }
    }
    assert!(!ran, "RUN after a failed LOGON and RESET succeeded");
    let db = service.databases().get("default").unwrap().db();
    assert_eq!(db.node_count().unwrap(), 0, "the unauthenticated write ran");
}

/// The message cap before LOGON (boltr 0.3): a HELLO larger than
/// `max_unauthenticated_message_size` is refused, a normal one is not.
#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_caps_messages_before_logon() {
    let service = grafeo_service::ServiceState::new_in_memory(300);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    drop(listener);
    let options = grafeo_boltr::BoltrOptions {
        max_unauthenticated_message_size: Some(1024),
        handshake_timeout: Some(std::time::Duration::from_secs(5)),
        ..Default::default()
    };
    tokio::spawn(async move {
        grafeo_boltr::serve(grafeo_boltr::GrafeoBackend::new(service), addr, options)
            .await
            .unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let hello = |agent: String| async move {
        let mut conn = boltr::client::BoltConnection::connect(addr).await.unwrap();
        conn.hello(boltr::types::BoltDict::from([(
            "user_agent".to_string(),
            boltr::types::BoltValue::String(agent),
        )]))
        .await
    };
    assert!(hello("small".to_string()).await.is_ok());
    assert!(hello("x".repeat(4096)).await.is_err());
}

#[cfg(all(feature = "bolt", feature = "auth"))]
#[tokio::test]
async fn bolt_auth_read_only_token_cannot_write() {
    use grafeo_service::auth::{TokenRecord, TokenScope};
    use grafeo_service::token_service::hash_token;
    use grafeo_service::token_store::TokenStore;

    let tmp_dir = tempfile::tempdir().unwrap();
    let store_path = tmp_dir.path().join("tokens.json");
    let store = std::sync::Arc::new(TokenStore::load(&store_path).unwrap());

    // Insert a read-only token
    let ro_token = "read-only-bolt-token";
    store
        .insert(TokenRecord {
            id: "tok-ro".to_string(),
            name: "ro-client".to_string(),
            token_hash: hash_token(ro_token),
            scope: TokenScope {
                role: grafeo_service::auth::Role::ReadOnly,
                databases: vec![],
            },
            created_at: "2026-01-01T00:00:00Z".to_string(),
            expires_at: None,
        })
        .unwrap();

    // Create service with token store
    let provider = grafeo_service::auth::AuthProvider::with_token_store(
        Some("admin-token".to_string()),
        None,
        None,
        store,
    )
    .unwrap();

    let service = grafeo_service::ServiceState::new_in_memory_with_auth_provider(300, provider);

    let bolt_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bolt_addr: SocketAddr = bolt_listener.local_addr().unwrap();
    drop(bolt_listener);

    let auth_provider = service.auth().cloned();
    let backend = grafeo_boltr::GrafeoBackend::new(service).with_advertise_addr(bolt_addr);
    let options = grafeo_boltr::BoltrOptions {
        auth_provider,
        ..Default::default()
    };
    tokio::spawn(async move {
        grafeo_boltr::serve(backend, bolt_addr, options)
            .await
            .unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    // Connect with read-only bearer token
    let mut conn = boltr::client::BoltConnection::connect(bolt_addr)
        .await
        .unwrap();
    let extra = boltr::types::BoltDict::from([(
        "user_agent".to_string(),
        boltr::types::BoltValue::String("test-client".to_string()),
    )]);
    conn.hello(extra).await.unwrap();
    conn.logon("bearer", None, Some(ro_token))
        .await
        .expect("logon with read-only token should succeed");

    // Write should fail (read-only identity)
    let result = conn
        .run(
            "CREATE (:Forbidden {val: 1})",
            std::collections::HashMap::new(),
            boltr::types::BoltDict::new(),
        )
        .await;
    assert!(result.is_err(), "read-only token should not allow writes");
}

// ---------------------------------------------------------------------------
// HTTP Auth: Scoped Tokens (database filtering, access checks, identity)
// ---------------------------------------------------------------------------

/// Helper: creates a server with a token store containing a legacy admin token
/// and one or more managed scoped tokens. Returns (base_url, admin_token, Vec<(token_plaintext, token_id)>).
#[cfg(feature = "auth")]
async fn spawn_server_with_token_store(
    admin_token: &str,
    scoped_tokens: Vec<(&str, &str, grafeo_service::auth::TokenScope)>,
) -> (String, String, Vec<(String, String)>) {
    let (service, token_infos) = token_store_service(admin_token, scoped_tokens);
    let state = grafeo_server::AppState::new(
        service,
        vec![],
        grafeo_service::types::EnabledFeatures::default(),
    );
    let base = spawn_server_from_state(state).await;
    (base, admin_token.to_string(), token_infos)
}

/// Helper: an in-memory service whose token store holds a legacy admin token
/// and the given managed scoped tokens. Returns the service and
/// Vec<(token_plaintext, token_id)>.
#[cfg(feature = "auth")]
fn token_store_service(
    admin_token: &str,
    scoped_tokens: Vec<(&str, &str, grafeo_service::auth::TokenScope)>,
) -> (grafeo_service::ServiceState, Vec<(String, String)>) {
    use grafeo_service::auth::TokenRecord;

    let dir = tempfile::tempdir().unwrap();
    let store =
        grafeo_service::token_store::TokenStore::load(dir.path().join("tokens.json")).unwrap();

    let mut token_infos = Vec::new();
    for (plaintext, name, scope) in &scoped_tokens {
        let hash = grafeo_service::token_service::hash_token(plaintext);
        let id = format!("tok-{name}");
        store
            .insert(TokenRecord {
                id: id.clone(),
                name: name.to_string(),
                token_hash: hash,
                scope: scope.clone(),
                created_at: "2026-01-01T00:00:00Z".to_string(),
                expires_at: None,
            })
            .unwrap();
        token_infos.push((plaintext.to_string(), id));
    }

    let store_arc = std::sync::Arc::new(store);
    let provider = grafeo_service::auth::AuthProvider::with_token_store(
        Some(admin_token.to_string()),
        None,
        None,
        store_arc,
    )
    .unwrap();

    let service = grafeo_service::ServiceState::new_in_memory_with_auth_provider(300, provider);
    (service, token_infos)
}

/// Sync endpoints check the token: a read-only token cannot push changes,
/// a token scoped to another database cannot read this one's change feed,
/// and an admin token can do both.
#[cfg(all(feature = "auth", feature = "sync"))]
#[tokio::test]
async fn auth_sync_endpoints_check_role_and_database_scope() {
    use grafeo_service::auth::{Role, TokenScope};

    let (service, tokens) = token_store_service(
        "admin-sync-tok",
        vec![
            (
                "reader-sync-tok",
                "sync-reader",
                TokenScope {
                    role: Role::ReadOnly,
                    databases: vec![],
                },
            ),
            (
                "other-db-sync-tok",
                "sync-other-db",
                TokenScope {
                    role: Role::ReadWrite,
                    databases: vec!["otherdb".to_string()],
                },
            ),
        ],
    );
    // Sync needs CDC, which a database takes at its open: put one opened
    // with it under the name, as a restore does.
    service
        .databases()
        .get("default")
        .unwrap()
        .swap_db(std::sync::Arc::new(
            grafeo_engine::GrafeoDB::with_config(grafeo_engine::Config::in_memory().with_cdc())
                .unwrap(),
        ));
    let base = spawn_server_from_state(grafeo_server::AppState::new(
        service,
        vec![],
        grafeo_service::types::EnabledFeatures::default(),
    ))
    .await;
    let client = Client::new();
    let (reader, other_db) = (&tokens[0].0, &tokens[1].0);
    let push = json!({
        "client_id": "auth-test",
        "changes": [{"kind": "create", "entity_type": "node", "labels": ["Pushed"]}],
    });
    let push_as = |token: &str| {
        client
            .post(format!("{base}/db/default/sync"))
            .header("Authorization", format!("Bearer {token}"))
            .json(&push)
            .send()
    };
    let changes_as = |token: &str| {
        client
            .get(format!("{base}/db/default/changes?since=0"))
            .header("Authorization", format!("Bearer {token}"))
            .send()
    };

    assert_eq!(push_as(reader).await.unwrap().status(), 403);
    assert_eq!(push_as(other_db).await.unwrap().status(), 403);
    assert_eq!(changes_as(other_db).await.unwrap().status(), 403);
    #[cfg(feature = "push-changefeed")]
    {
        let stream = client
            .get(format!("{base}/db/default/changes/stream?since=0"))
            .header("Authorization", format!("Bearer {other_db}"))
            .send()
            .await
            .unwrap();
        assert_eq!(stream.status(), 403);
    }

    let pushed = push_as("admin-sync-tok").await.unwrap();
    assert_eq!(pushed.status(), 200);
    let pushed: Value = pushed.json().await.unwrap();
    assert_eq!(pushed["applied"], 1, "{pushed}");
    let read = changes_as("admin-sync-tok").await.unwrap();
    assert_eq!(read.status(), 200);
    let read: Value = read.json().await.unwrap();
    assert_eq!(read["changes"].as_array().unwrap().len(), 1, "{read}");
    // A read-only token may still read the change feed.
    assert_eq!(changes_as(reader).await.unwrap().status(), 200);
}

/// Database list filtering: a scoped token sees only its databases.
#[cfg(feature = "auth")]
#[tokio::test]
async fn auth_scoped_token_filters_database_list() {
    use grafeo_service::auth::TokenScope;

    let scope = TokenScope {
        role: grafeo_service::auth::Role::ReadWrite,
        databases: vec!["db1".to_string()],
    };
    let (base, admin_token, tokens) =
        spawn_server_with_token_store("admin-tok", vec![("scoped-tok", "scoped-svc", scope)]).await;
    let scoped_token = &tokens[0].0;
    let client = Client::new();

    // Create db1 and db2 with admin token
    let resp = client
        .post(format!("{base}/db"))
        .header("Authorization", format!("Bearer {admin_token}"))
        .json(&json!({"name": "db1"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let resp = client
        .post(format!("{base}/db"))
        .header("Authorization", format!("Bearer {admin_token}"))
        .json(&json!({"name": "db2"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Admin sees all three databases (default + db1 + db2)
    let resp = client
        .get(format!("{base}/db"))
        .header("Authorization", format!("Bearer {admin_token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    let dbs = body["databases"].as_array().unwrap();
    assert!(dbs.len() >= 3, "admin should see all databases");

    // Scoped token sees only db1
    let resp = client
        .get(format!("{base}/db"))
        .header("Authorization", format!("Bearer {scoped_token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    let dbs = body["databases"].as_array().unwrap();
    assert_eq!(dbs.len(), 1, "scoped token should see only db1");
    assert_eq!(dbs[0]["name"], "db1");
}

/// Database access check: a scoped admin token cannot create a database
/// outside its scope. (Creating a database needs the admin role, #82.)
#[cfg(feature = "auth")]
#[tokio::test]
async fn auth_scoped_token_cannot_create_db_outside_scope() {
    use grafeo_service::auth::TokenScope;

    let scope = TokenScope {
        role: grafeo_service::auth::Role::Admin,
        databases: vec!["allowed-db".to_string()],
    };
    let (base, _admin_token, tokens) = spawn_server_with_token_store(
        "admin-tok-2",
        vec![("scoped-tok-2", "scoped-create", scope)],
    )
    .await;
    let scoped_token = &tokens[0].0;
    let client = Client::new();

    // Scoped token tries to create a database outside its scope: should be 403
    let resp = client
        .post(format!("{base}/db"))
        .header("Authorization", format!("Bearer {scoped_token}"))
        .json(&json!({"name": "forbidden-db"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        403,
        "scoped token should not create databases outside its scope"
    );

    // Scoped token can create a database within its scope
    let resp = client
        .post(format!("{base}/db"))
        .header("Authorization", format!("Bearer {scoped_token}"))
        .json(&json!({"name": "allowed-db"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        200,
        "scoped token should be able to create databases within its scope"
    );
}

/// Database access check: scoped token cannot delete a database outside its scope.
#[cfg(feature = "auth")]
#[tokio::test]
async fn auth_scoped_token_cannot_delete_db_outside_scope() {
    use grafeo_service::auth::TokenScope;

    let scope = TokenScope {
        role: grafeo_service::auth::Role::ReadWrite,
        databases: vec!["my-db".to_string()],
    };
    let (base, admin_token, tokens) =
        spawn_server_with_token_store("admin-tok-3", vec![("scoped-tok-3", "scoped-del", scope)])
            .await;
    let scoped_token = &tokens[0].0;
    let client = Client::new();

    // Admin creates a database the scoped token does not have access to
    let resp = client
        .post(format!("{base}/db"))
        .header("Authorization", format!("Bearer {admin_token}"))
        .json(&json!({"name": "other-db"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Scoped token tries to delete it: 403
    let resp = client
        .delete(format!("{base}/db/other-db"))
        .header("Authorization", format!("Bearer {scoped_token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        403,
        "scoped token should not delete databases outside its scope"
    );
}

/// Transaction owner mismatch: begin with one token, query with another.
#[cfg(feature = "auth")]
#[tokio::test]
async fn auth_tx_owner_mismatch_rejected() {
    use grafeo_service::auth::TokenScope;

    let scope_a = TokenScope {
        role: grafeo_service::auth::Role::ReadWrite,
        databases: vec![],
    };
    let scope_b = TokenScope {
        role: grafeo_service::auth::Role::ReadWrite,
        databases: vec![],
    };
    let (base, _admin_token, tokens) = spawn_server_with_token_store(
        "admin-tok-4",
        vec![("token-a", "svc-a", scope_a), ("token-b", "svc-b", scope_b)],
    )
    .await;
    let token_a = &tokens[0].0;
    let token_b = &tokens[1].0;
    let client = Client::new();

    // Token A begins a transaction
    let resp = client
        .post(format!("{base}/tx/begin"))
        .header("Authorization", format!("Bearer {token_a}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    let session_id = body["session_id"].as_str().unwrap().to_string();

    // Token A can query the transaction
    let resp = client
        .post(format!("{base}/tx/query"))
        .header("Authorization", format!("Bearer {token_a}"))
        .header("X-Session-Id", &session_id)
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "owner token should be able to query");

    // Token B tries to query the same transaction: should fail (404, session not found)
    let resp = client
        .post(format!("{base}/tx/query"))
        .header("Authorization", format!("Bearer {token_b}"))
        .header("X-Session-Id", &session_id)
        .json(&json!({"query": "MATCH (n) RETURN count(n)"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        404,
        "different token should not be able to query another token's transaction"
    );

    // Token B tries to commit: should also fail
    let resp = client
        .post(format!("{base}/tx/commit"))
        .header("Authorization", format!("Bearer {token_b}"))
        .header("X-Session-Id", &session_id)
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        404,
        "different token should not be able to commit another token's transaction"
    );

    // Token A can still commit successfully
    let resp = client
        .post(format!("{base}/tx/commit"))
        .header("Authorization", format!("Bearer {token_a}"))
        .header("X-Session-Id", &session_id)
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        200,
        "owner token should be able to commit its own transaction"
    );
}

/// Graph store with auth identity: PUT and GET on /db/{name}/graph-store with a scoped token.
#[cfg(feature = "auth")]
#[tokio::test]
async fn auth_graph_store_with_scoped_token() {
    use grafeo_service::auth::TokenScope;

    let scope = TokenScope {
        role: grafeo_service::auth::Role::ReadWrite,
        databases: vec!["default".to_string()],
    };
    let (base, admin_token, tokens) = spawn_server_with_token_store(
        "admin-tok-5",
        vec![("scoped-gs-tok", "graph-store-svc", scope)],
    )
    .await;
    let scoped_token = &tokens[0].0;
    let client = Client::new();

    // Scoped token can PUT to graph-store on "default" (its scope)
    let resp = client
        .put(format!("{base}/db/default/graph-store?default"))
        .header("Authorization", format!("Bearer {scoped_token}"))
        .header("content-type", "application/n-triples")
        .body("")
        .send()
        .await
        .unwrap();
    // SPARQL might not be enabled: accept 204 (success) or 400 (sparql disabled)
    assert!(
        resp.status() == 204 || resp.status() == 400,
        "scoped token should reach graph-store handler, got {}",
        resp.status()
    );

    // Scoped token can GET from graph-store on "default"
    let resp = client
        .get(format!("{base}/db/default/graph-store?default"))
        .header("Authorization", format!("Bearer {scoped_token}"))
        .send()
        .await
        .unwrap();
    assert!(
        resp.status() == 200 || resp.status() == 400,
        "scoped token should reach graph-store GET, got {}",
        resp.status()
    );

    // Admin creates "other-db"
    let resp = client
        .post(format!("{base}/db"))
        .header("Authorization", format!("Bearer {admin_token}"))
        .json(&json!({"name": "otherdb"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Admin can access graph-store on "otherdb"
    let resp = client
        .get(format!("{base}/db/otherdb/graph-store?default"))
        .header("Authorization", format!("Bearer {admin_token}"))
        .send()
        .await
        .unwrap();
    assert!(
        resp.status() == 200 || resp.status() == 400,
        "admin should reach graph-store on otherdb, got {}",
        resp.status()
    );

    // Scoped token must NOT access graph-store on "otherdb" (out of scope)
    let resp = client
        .get(format!("{base}/db/otherdb/graph-store?default"))
        .header("Authorization", format!("Bearer {scoped_token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        403,
        "scoped token should be denied graph-store on out-of-scope db, got {}",
        resp.status()
    );

    let resp = client
        .put(format!("{base}/db/otherdb/graph-store?default"))
        .header("Authorization", format!("Bearer {scoped_token}"))
        .header("content-type", "application/n-triples")
        .body("")
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        403,
        "scoped token should be denied graph-store PUT on out-of-scope db, got {}",
        resp.status()
    );

    let resp = client
        .delete(format!("{base}/db/otherdb/graph-store?default"))
        .header("Authorization", format!("Bearer {scoped_token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        403,
        "scoped token should be denied graph-store DELETE on out-of-scope db, got {}",
        resp.status()
    );
}

/// Transaction rollback with owner mismatch.
#[cfg(feature = "auth")]
#[tokio::test]
async fn auth_tx_rollback_owner_mismatch_rejected() {
    use grafeo_service::auth::TokenScope;

    let scope_a = TokenScope {
        role: grafeo_service::auth::Role::ReadWrite,
        databases: vec![],
    };
    let scope_b = TokenScope {
        role: grafeo_service::auth::Role::ReadWrite,
        databases: vec![],
    };
    let (base, _admin_token, tokens) = spawn_server_with_token_store(
        "admin-tok-6",
        vec![
            ("tok-owner", "owner-svc", scope_a),
            ("tok-intruder", "intruder-svc", scope_b),
        ],
    )
    .await;
    let owner_token = &tokens[0].0;
    let intruder_token = &tokens[1].0;
    let client = Client::new();

    // Owner begins a transaction
    let resp = client
        .post(format!("{base}/tx/begin"))
        .header("Authorization", format!("Bearer {owner_token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    let session_id = body["session_id"].as_str().unwrap().to_string();

    // Intruder tries to rollback: should fail
    let resp = client
        .post(format!("{base}/tx/rollback"))
        .header("Authorization", format!("Bearer {intruder_token}"))
        .header("X-Session-Id", &session_id)
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        404,
        "different token should not rollback another token's transaction"
    );

    // Owner can rollback
    let resp = client
        .post(format!("{base}/tx/rollback"))
        .header("Authorization", format!("Bearer {owner_token}"))
        .header("X-Session-Id", &session_id)
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        200,
        "owner token should be able to rollback its own transaction"
    );
}

/// Scoped token denied on tx/begin for out-of-scope database.
#[cfg(feature = "auth")]
#[tokio::test]
async fn auth_tx_begin_denied_for_out_of_scope_database() {
    use grafeo_service::auth::TokenScope;

    let scope = TokenScope {
        role: grafeo_service::auth::Role::ReadWrite,
        databases: vec!["default".to_string()],
    };
    let (base, admin_token, tokens) =
        spawn_server_with_token_store("admin-tok-tx", vec![("scoped-tx-tok", "tx-svc", scope)])
            .await;
    let scoped_token = &tokens[0].0;
    let client = Client::new();

    // Admin creates "otherdb"
    let resp = client
        .post(format!("{base}/db"))
        .header("Authorization", format!("Bearer {admin_token}"))
        .json(&json!({"name": "otherdb"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Scoped token can begin tx on "default" (in scope)
    let resp = client
        .post(format!("{base}/tx/begin"))
        .header("Authorization", format!("Bearer {scoped_token}"))
        .json(&json!({"database": "default"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        200,
        "scoped token should begin tx on in-scope db"
    );

    // Scoped token denied tx/begin on "otherdb" (out of scope)
    let resp = client
        .post(format!("{base}/tx/begin"))
        .header("Authorization", format!("Bearer {scoped_token}"))
        .json(&json!({"database": "otherdb"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        403,
        "scoped token should be denied tx/begin on out-of-scope db, got {}",
        resp.status()
    );
}

/// Scoped token denied batch query on out-of-scope database.
#[cfg(feature = "auth")]
#[tokio::test]
async fn auth_batch_denied_for_out_of_scope_database() {
    use grafeo_service::auth::TokenScope;

    let scope = TokenScope {
        role: grafeo_service::auth::Role::ReadWrite,
        databases: vec!["default".to_string()],
    };
    let (base, admin_token, tokens) = spawn_server_with_token_store(
        "admin-tok-batch",
        vec![("scoped-batch-tok", "batch-svc", scope)],
    )
    .await;
    let scoped_token = &tokens[0].0;
    let client = Client::new();

    // Admin creates "batchdb"
    let resp = client
        .post(format!("{base}/db"))
        .header("Authorization", format!("Bearer {admin_token}"))
        .json(&json!({"name": "batchdb"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Scoped token denied batch on "batchdb" (out of scope)
    let resp = client
        .post(format!("{base}/batch"))
        .header("Authorization", format!("Bearer {scoped_token}"))
        .json(&json!({
            "queries": [{"query": "MATCH (n) RETURN n"}],
            "database": "batchdb"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        403,
        "scoped token should be denied batch on out-of-scope db"
    );
}

/// WebSocket query denied for out-of-scope database.
#[cfg(feature = "auth")]
#[tokio::test]
async fn auth_websocket_denied_for_out_of_scope_database() {
    use grafeo_service::auth::TokenScope;
    use tokio_tungstenite::tungstenite;

    let scope = TokenScope {
        role: grafeo_service::auth::Role::ReadWrite,
        databases: vec!["default".to_string()],
    };
    let (base, admin_token, tokens) =
        spawn_server_with_token_store("admin-tok-ws", vec![("scoped-ws-tok", "ws-svc", scope)])
            .await;
    let scoped_token = &tokens[0].0;
    let client = Client::new();

    // Admin creates "wsdb"
    let resp = client
        .post(format!("{base}/db"))
        .header("Authorization", format!("Bearer {admin_token}"))
        .json(&json!({"name": "wsdb"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Connect WebSocket with scoped token
    let ws_url = base.replace("http://", "ws://") + "/ws";
    let request = tungstenite::http::Request::builder()
        .uri(&ws_url)
        .header("Authorization", format!("Bearer {scoped_token}"))
        .header("Host", "localhost")
        .header("Upgrade", "websocket")
        .header("Connection", "Upgrade")
        .header(
            "Sec-WebSocket-Key",
            tungstenite::handshake::client::generate_key(),
        )
        .header("Sec-WebSocket-Version", "13")
        .body(())
        .unwrap();
    let (mut ws, _) = tokio_tungstenite::connect_async(request).await.unwrap();

    use futures_util::{SinkExt, StreamExt};

    // Send query targeting out-of-scope database
    let msg = json!({
        "type": "query",
        "id": "q1",
        "query": "MATCH (n) RETURN n",
        "database": "wsdb"
    });
    ws.send(tungstenite::Message::Text(msg.to_string().into()))
        .await
        .unwrap();

    let response = ws.next().await.unwrap().unwrap();
    let resp_json: serde_json::Value = serde_json::from_str(response.to_text().unwrap()).unwrap();
    assert_eq!(
        resp_json["type"], "error",
        "websocket should return error for out-of-scope db"
    );
    assert_eq!(resp_json["error"], "forbidden");

    ws.close(None).await.ok();
}

/// Database info/stats/schema denied for out-of-scope database.
#[cfg(feature = "auth")]
#[tokio::test]
async fn auth_database_info_denied_for_out_of_scope() {
    use grafeo_service::auth::TokenScope;

    let scope = TokenScope {
        role: grafeo_service::auth::Role::ReadWrite,
        databases: vec!["default".to_string()],
    };
    let (base, admin_token, tokens) = spawn_server_with_token_store(
        "admin-tok-info",
        vec![("scoped-info-tok", "info-svc", scope)],
    )
    .await;
    let scoped_token = &tokens[0].0;
    let client = Client::new();

    // Admin creates "infodb"
    let resp = client
        .post(format!("{base}/db"))
        .header("Authorization", format!("Bearer {admin_token}"))
        .json(&json!({"name": "infodb"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // Scoped token denied GET /db/infodb (info)
    let resp = client
        .get(format!("{base}/db/infodb"))
        .header("Authorization", format!("Bearer {scoped_token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        403,
        "info should be denied for out-of-scope db"
    );

    // Scoped token denied GET /db/infodb/stats
    let resp = client
        .get(format!("{base}/db/infodb/stats"))
        .header("Authorization", format!("Bearer {scoped_token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        403,
        "stats should be denied for out-of-scope db"
    );
}

// ---------------------------------------------------------------------------
// Edge properties named "source" / "type" survive query round-trip (grafeo#272)
// ---------------------------------------------------------------------------

/// Edges with properties named "source", "target", "type", or "id" must
/// survive a JSON round-trip through the query endpoint. These names collide
/// with structural column names in Arrow/DataFrame export (engine-side fix),
/// but the HTTP JSON path must always preserve them.
#[tokio::test]
async fn edge_property_named_source_survives_json_query() {
    let base = spawn_server().await;
    let client = Client::new();

    // Create nodes and an edge with a "source" property
    let setup = client
        .post(format!("{base}/cypher"))
        .json(&json!({
            "query": "CREATE (a:A {name:'a'}) CREATE (b:B {name:'b'}) CREATE (a)-[:CALLS {source:'jdt', confidence:0.9}]->(b)"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(setup.status(), 200);

    // Query back the edge with its "source" property
    let resp = client
        .post(format!("{base}/cypher"))
        .json(&json!({
            "query": "MATCH ()-[r:CALLS]->() RETURN r.source AS src, r.confidence AS conf"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    let rows = body["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "should find exactly one CALLS edge");
    assert_eq!(rows[0][0], "jdt", "source property should be 'jdt'");
    assert_eq!(rows[0][1], 0.9, "confidence property should be 0.9");
}

/// Edges with properties named "type" and "id" must also survive. These
/// collide with the structural _type and _id columns in edge maps.
#[tokio::test]
async fn edge_property_named_type_and_id_survives_json_query() {
    let base = spawn_server().await;
    let client = Client::new();

    // Create edge with properties named "type" and "id"
    let setup = client
        .post(format!("{base}/cypher"))
        .json(&json!({
            "query": "CREATE (a:X) CREATE (b:Y) CREATE (a)-[:LINK {type:'http', id:'req-42'}]->(b)"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(setup.status(), 200);

    let resp = client
        .post(format!("{base}/cypher"))
        .json(&json!({
            "query": "MATCH ()-[r:LINK]->() RETURN r.type AS t, r.id AS i"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let body: Value = resp.json().await.unwrap();
    let rows = body["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "should find exactly one LINK edge");
    assert_eq!(rows[0][0], "http", "type property should be 'http'");
    assert_eq!(rows[0][1], "req-42", "id property should be 'req-42'");
}

// ---------------------------------------------------------------------------
// Readiness endpoint (/ready)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ready_endpoint_returns_200() {
    let base = spawn_server().await;
    let client = Client::new();
    let resp = client.get(format!("{base}/ready")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "ready");
}

// ---------------------------------------------------------------------------
// Batch query limit enforcement
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_body_limit_of_zero_is_the_default_2_mb() {
    let state = grafeo_server::AppState::with_config(
        grafeo_service::ServiceState::new_in_memory(300),
        vec![],
        grafeo_service::types::EnabledFeatures::default(),
        vec![],
        0,
        1000,
    );
    let base = spawn_server_from_state(state).await;
    let resp = Client::new()
        .post(format!("{base}/query"))
        .json(&json!({"query": "RETURN 1 AS one"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn batch_exceeding_max_size_rejected() {
    let state = grafeo_server::AppState::with_config(
        grafeo_service::ServiceState::new_in_memory(300),
        vec![],
        grafeo_service::types::EnabledFeatures::default(),
        vec![],
        2_097_152,
        5, // max_batch_size = 5
    );
    let base = spawn_server_from_state(state).await;
    let client = Client::new();

    // 6 queries exceeds the limit of 5
    let queries: Vec<Value> = (0..6)
        .map(|i| json!({"query": format!("MATCH (n) RETURN {i}")}))
        .collect();
    let resp = client
        .post(format!("{base}/batch"))
        .json(&json!({"queries": queries}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "bad_request");
    assert!(
        body["detail"].as_str().unwrap().contains("exceeds maximum"),
        "error should mention exceeding the limit"
    );
}

#[tokio::test]
async fn batch_within_limit_succeeds() {
    let state = grafeo_server::AppState::with_config(
        grafeo_service::ServiceState::new_in_memory(300),
        vec![],
        grafeo_service::types::EnabledFeatures::default(),
        vec![],
        2_097_152,
        5,
    );
    let base = spawn_server_from_state(state).await;
    let client = Client::new();

    let queries: Vec<Value> = (0..3)
        .map(|i| json!({"query": format!("MATCH (n) RETURN {i}")}))
        .collect();
    let resp = client
        .post(format!("{base}/batch"))
        .json(&json!({"queries": queries}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

// ---------------------------------------------------------------------------
// Security headers present on responses
// ---------------------------------------------------------------------------

#[tokio::test]
async fn security_headers_present() {
    let base = spawn_server().await;
    let client = Client::new();
    let resp = client.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.headers().get("x-content-type-options").unwrap(),
        "nosniff"
    );
    assert_eq!(resp.headers().get("x-frame-options").unwrap(), "DENY");
    assert_eq!(resp.headers().get("cache-control").unwrap(), "no-store");
}

// ---------------------------------------------------------------------------
// WebSocket CORS origin validation
// ---------------------------------------------------------------------------

async fn spawn_server_with_cors(origins: Vec<String>) -> String {
    let state = grafeo_server::AppState::with_config(
        grafeo_service::ServiceState::new_in_memory(300),
        origins,
        grafeo_service::types::EnabledFeatures::default(),
        vec![],
        2_097_152,
        100,
    );
    spawn_server_from_state(state).await
}

#[tokio::test]
async fn websocket_cors_allowed_origin_succeeds() {
    let base = spawn_server_with_cors(vec!["http://allowed.example.com".to_string()]).await;
    let ws_url = base.replace("http://", "ws://") + "/ws";

    let request = tungstenite::http::Request::builder()
        .uri(&ws_url)
        .header("Host", "localhost")
        .header("Origin", "http://allowed.example.com")
        .header("Upgrade", "websocket")
        .header("Connection", "Upgrade")
        .header(
            "Sec-WebSocket-Key",
            tungstenite::handshake::client::generate_key(),
        )
        .header("Sec-WebSocket-Version", "13")
        .body(())
        .unwrap();

    let (mut ws, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    // Connection succeeded: send a ping to confirm it works
    ws.send(tungstenite::Message::Text(
        json!({"type": "ping"}).to_string().into(),
    ))
    .await
    .unwrap();
    let reply = ws.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "pong");
}

#[tokio::test]
async fn websocket_cors_disallowed_origin_rejected() {
    let base = spawn_server_with_cors(vec!["http://allowed.example.com".to_string()]).await;
    let ws_url = base.replace("http://", "ws://") + "/ws";

    let request = tungstenite::http::Request::builder()
        .uri(&ws_url)
        .header("Host", "localhost")
        .header("Origin", "http://evil.example.com")
        .header("Upgrade", "websocket")
        .header("Connection", "Upgrade")
        .header(
            "Sec-WebSocket-Key",
            tungstenite::handshake::client::generate_key(),
        )
        .header("Sec-WebSocket-Version", "13")
        .body(())
        .unwrap();

    // The upgrade should fail (server returns 403)
    let result = tokio_tungstenite::connect_async(request).await;
    assert!(result.is_err(), "disallowed origin should be rejected");
}

#[tokio::test]
async fn websocket_cors_wildcard_refuses_other_origins_without_credentials() {
    // With '*', another origin opens the WebSocket only with credentials it
    // sends itself, on a server that checks them. A browser can't set them on
    // a WebSocket, and on this server (no credentials) a token proves nothing:
    // refused either way. To use the WebSocket from another site, list it.
    let base = spawn_server_with_cors(vec!["*".to_string()]).await;
    let ws_url = base.replace("http://", "ws://") + "/ws";
    for bearer in [false, true] {
        let mut builder = tungstenite::http::Request::builder()
            .uri(&ws_url)
            .header("Host", "localhost")
            .header("Origin", "http://any-site.example.com")
            .header("Upgrade", "websocket")
            .header("Connection", "Upgrade")
            .header(
                "Sec-WebSocket-Key",
                tungstenite::handshake::client::generate_key(),
            )
            .header("Sec-WebSocket-Version", "13");
        if bearer {
            builder = builder.header("Authorization", "Bearer any-token");
        }
        let result = tokio_tungstenite::connect_async(builder.body(()).unwrap()).await;
        assert!(result.is_err(), "bearer {bearer}: the upgrade is refused");
    }
}

#[tokio::test]
async fn websocket_cors_no_origin_header_allowed() {
    // When CORS is configured but the client sends no Origin header
    // (non-browser clients), the connection should be allowed.
    let base = spawn_server_with_cors(vec!["http://allowed.example.com".to_string()]).await;
    let ws_url = base.replace("http://", "ws://") + "/ws";

    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    ws.send(tungstenite::Message::Text(
        json!({"type": "ping"}).to_string().into(),
    ))
    .await
    .unwrap();
    let reply = ws.next().await.unwrap().unwrap();
    let body: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
    assert_eq!(body["type"], "pong");
}

// ---------------------------------------------------------------------------
// Rate limiter trusted proxy handling
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rate_limit_ignores_xff_without_a_configured_trusted_proxy() {
    // Loopback alone is not trusted: a forged XFF header must not choose the
    // rate-limit bucket (or the audit log's source IP). All requests bucket
    // by the peer address.
    let state = grafeo_server::AppState::with_config(
        grafeo_service::ServiceState::new_in_memory_with_rate_limit(
            300,
            2,
            std::time::Duration::from_secs(60),
        ),
        vec![],
        grafeo_service::types::EnabledFeatures::default(),
        vec![], // no trusted proxies configured
        2_097_152,
        100,
    );
    let base = spawn_server_from_state(state).await;
    let client = Client::new();

    // 2 requests with XFF=10.0.0.1 use up the peer's quota (XFF ignored)...
    for _ in 0..2 {
        let resp = client
            .get(format!("{base}/health"))
            .header("X-Forwarded-For", "10.0.0.1")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
    }
    // ...so a third request is limited even though its XFF differs.
    let resp = client
        .get(format!("{base}/health"))
        .header("X-Forwarded-For", "10.0.0.2")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 429);
}

#[tokio::test]
async fn rate_limit_xff_honored_from_a_configured_proxy_rightmost_untrusted() {
    // With 127.0.0.1 configured as a trusted proxy, the test server's peer
    // (loopback) is trusted and XFF is parsed: the rightmost entry that is
    // not itself a trusted proxy is the client.
    let state = grafeo_server::AppState::with_config(
        grafeo_service::ServiceState::new_in_memory_with_rate_limit(
            300,
            2,
            std::time::Duration::from_secs(60),
        ),
        vec![],
        grafeo_service::types::EnabledFeatures::default(),
        vec!["127.0.0.1".parse().unwrap()],
        2_097_152,
        100,
    );
    let base = spawn_server_from_state(state).await;
    let client = Client::new();

    // 2 requests with XFF=10.0.0.1 (uses up that IP's quota)
    for _ in 0..2 {
        let resp = client
            .get(format!("{base}/health"))
            .header("X-Forwarded-For", "10.0.0.1")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
    }

    // A different XFF is a different bucket.
    let resp = client
        .get(format!("{base}/health"))
        .header("X-Forwarded-For", "10.0.0.2")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // A chain ending in the trusted proxy itself is not a client: the
    // rightmost untrusted entry wins, so "spoofed, 10.0.0.3, 127.0.0.1"
    // buckets as 10.0.0.3, not as the spoofed leftmost entry.
    for _ in 0..2 {
        let resp = client
            .get(format!("{base}/health"))
            .header("X-Forwarded-For", "1.2.3.4, 10.0.0.3, 127.0.0.1")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
    }
    let resp = client
        .get(format!("{base}/health"))
        .header("X-Forwarded-For", "1.2.3.4, 10.0.0.3, 127.0.0.1")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 429, "third request for 10.0.0.3 is limited");
    // The spoofed leftmost address never got its own bucket.
    let resp = client
        .get(format!("{base}/health"))
        .header("X-Forwarded-For", "1.2.3.4")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

// ===========================================================================
// Search procedures (engine 0.5.41 - CALL grafeo.search.*)
// ===========================================================================

#[cfg(feature = "text-index")]
#[tokio::test]
async fn call_grafeo_search_text_via_http() {
    let base = spawn_server().await;
    let client = Client::new();

    // Seed two nodes with a text-indexed property.
    let seed = client
        .post(format!("{base}/cypher"))
        .json(&json!({
            "query": "CREATE (:Doc {body: 'the quick brown fox'}), (:Doc {body: 'lazy dog naps'})"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(seed.status(), 200, "{}", seed.text().await.unwrap());

    // Create a text index on Doc.body.
    let idx = client
        .post(format!("{base}/admin/default/index"))
        .json(&json!({ "type": "text", "label": "Doc", "property": "body" }))
        .send()
        .await
        .unwrap();
    assert_eq!(idx.status(), 200, "{}", idx.text().await.unwrap());

    // Execute the search procedure.
    let resp = client
        .post(format!("{base}/cypher"))
        .json(&json!({
            "query": "CALL grafeo.search.text('Doc', 'body', 'fox') YIELD node_id, score RETURN node_id, score"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "{}", resp.text().await.unwrap());
    let body: Value = resp.json().await.unwrap();
    let rows = body["rows"].as_array().expect("rows array");
    assert!(!rows.is_empty(), "expected at least one match for 'fox'");
}

#[cfg(feature = "vector-index")]
#[tokio::test]
async fn call_grafeo_search_vector_via_http() {
    let base = spawn_server().await;
    let client = Client::new();

    // Seed nodes with vector-typed embeddings (vector() coerces the list literal
    // to Value::Vector so the HNSW index can pick it up).
    let seed = client
        .post(format!("{base}/cypher"))
        .json(&json!({
            "query": "CREATE (:Item {emb: vector([1.0, 0.0, 0.0])}), (:Item {emb: vector([0.0, 1.0, 0.0])})"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(seed.status(), 200, "{}", seed.text().await.unwrap());

    let idx = client
        .post(format!("{base}/admin/default/index"))
        .json(&json!({
            "type": "vector", "label": "Item", "property": "emb",
            "dimensions": 3, "metric": "cosine"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(idx.status(), 200, "{}", idx.text().await.unwrap());

    let resp = client
        .post(format!("{base}/cypher"))
        .json(&json!({
            "query": "CALL grafeo.search.vector('Item', 'emb', [1.0, 0.0, 0.0], 2) YIELD node_id, distance RETURN node_id, distance"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "{}", resp.text().await.unwrap());
    let body: Value = resp.json().await.unwrap();
    let rows = body["rows"].as_array().expect("rows array");
    assert_eq!(
        rows.len(),
        2,
        "expected 2 nearest neighbours, got {}",
        rows.len()
    );
}

// ===========================================================================
// Write counters (engine 0.5.44)
// ===========================================================================

#[tokio::test]
async fn query_reports_write_counters() {
    let base = spawn_server().await;
    let client = Client::new();

    let body: Value = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:Counted {name: 'Alix'})-[:KNOWS]->(:Counted {name: 'Gus'})"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["counters"]["nodes_created"], 2, "{body}");
    assert_eq!(body["counters"]["edges_created"], 1);
    assert_eq!(body["counters"]["labels_added"], 2);
    assert_eq!(body["counters"]["properties_set"], 2);

    let body: Value = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n:Counted) RETURN n.name"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        body.get("counters").is_none(),
        "reads carry no counters: {body}"
    );
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_summary_reports_write_counters() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();

    let mut cursor = session
        .execute(
            "INSERT (:GwpCounted {name: 'Alix'})",
            std::collections::HashMap::new(),
        )
        .await
        .unwrap();
    let summary = cursor
        .summary()
        .await
        .unwrap()
        .expect("summary frame")
        .clone();
    assert_eq!(summary.counters.get("nodes_created"), Some(&1));
    assert_eq!(summary.counters.get("labels_added"), Some(&1));
    assert!(
        !summary.counters.contains_key("nodes_deleted"),
        "zero counters are omitted"
    );

    session.close().await.unwrap();
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_summary_reports_write_stats() {
    use boltr::types::BoltValue;

    let (_http, bolt_addr) = spawn_server_with_bolt().await;
    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();

    let result = session
        .run("CREATE (:BoltCounted {name: 'Alix'})-[:KNOWS]->(:BoltCounted {name: 'Gus'})")
        .await
        .unwrap();
    let Some(BoltValue::Dict(stats)) = result.summary.get("stats") else {
        panic!("expected a stats dict in {:?}", result.summary);
    };
    assert_eq!(stats.get("nodes-created"), Some(&BoltValue::Integer(2)));
    assert_eq!(
        stats.get("relationships-created"),
        Some(&BoltValue::Integer(1))
    );
    assert_eq!(
        stats.get("contains-updates"),
        Some(&BoltValue::Boolean(true))
    );

    let result = session
        .run("MATCH (n:BoltCounted) RETURN n.name")
        .await
        .unwrap();
    assert!(
        !result.summary.contains_key("stats"),
        "reads carry no stats"
    );

    session.close().await.unwrap();
}

// ===========================================================================
// Upserts (engine 0.5.44)
// ===========================================================================

async fn post_json(client: &Client, url: String, body: Value) -> (u16, Value) {
    let resp = client.post(url).json(&body).send().await.unwrap();
    let status = resp.status().as_u16();
    // axum's JSON rejections are plain text, so keep a non-JSON body as a string.
    let text = resp.text().await.unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

#[tokio::test]
async fn upsert_nodes_creates_then_updates_by_key() {
    let base = spawn_server().await;
    let client = Client::new();
    let url = format!("{base}/db/default/upsert/nodes");

    let (status, body) = post_json(
        &client,
        url.clone(),
        json!({"labels": ["Person"], "rows": [
            {"id": 1, "name": "Alix"}, {"id": 2, "name": "Gus"}, {"name": "no key"}
        ]}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["created"], 2);
    assert_eq!(body["updated"], 0);
    assert_eq!(body["skipped"], 1);
    assert_eq!(body["skipped_rows"], json!([2]));

    let (_, body) = post_json(
        &client,
        url,
        json!({"labels": ["Person"], "rows": [{"id": 1, "city": "Paris"}]}),
    )
    .await;
    assert_eq!(body["created"], 0);
    assert_eq!(body["updated"], 1);

    let (_, body) = post_json(
        &client,
        format!("{base}/query"),
        json!({"query": "MATCH (p:Person {id: 1}) RETURN p.name, p.city"}),
    )
    .await;
    assert_eq!(body["rows"][0], json!(["Alix", "Paris"]));
}

#[tokio::test]
async fn upserts_read_tagged_values_as_query_parameters_do() {
    let base = spawn_server().await;
    let client = Client::new();
    let born = json!({"$date": "1970-05-05"});
    let rows = json!([{"id": 1, "born": born, "days": [born], "plain": {"year": 1970}}]);
    for (path, body) in [
        ("nodes", json!({"labels": ["Person"], "rows": rows})),
        (
            "edges",
            json!({"edge_type": "KNOWS", "rows": [{"id": 1, "src": 1, "dst": 1, "born": born}]}),
        ),
    ] {
        let (status, body) =
            post_json(&client, format!("{base}/db/default/upsert/{path}"), body).await;
        assert_eq!((status, &body["created"]), (200, &json!(1)), "{body}");
    }
    let (_, body) = post_json(
        &client,
        format!("{base}/query"),
        json!({
            "query": "MATCH (p:Person)-[k:KNOWS]->() \
                      RETURN p.born = $born, p.born.year, p.days[0] = $born, k.born = $born, p.plain.year",
            "params": {"born": born}
        }),
    )
    .await;
    assert_eq!(body["rows"], json!([[true, 1970, true, true, 1970]]));
}

#[tokio::test]
async fn upsert_edges_links_nodes_by_key() {
    let base = spawn_server().await;
    let client = Client::new();
    post_json(
        &client,
        format!("{base}/db/default/upsert/nodes"),
        json!({"labels": ["Person"], "rows": [{"id": 1}, {"id": 2}]}),
    )
    .await;

    let (status, body) = post_json(
        &client,
        format!("{base}/db/default/upsert/edges"),
        json!({"edge_type": "KNOWS", "rows": [
            {"id": "k1", "src": 1, "dst": 2, "since": 2020},
            {"id": "k2", "src": 1, "dst": 99}
        ]}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["created"], 1);
    assert_eq!(body["skipped_rows"], json!([1]));

    let (_, body) = post_json(
        &client,
        format!("{base}/query"),
        json!({"query": "MATCH (:Person {id: 1})-[k:KNOWS]->(:Person {id: 2}) RETURN k.since"}),
    )
    .await;
    assert_eq!(body["rows"][0][0], 2020);
}

#[tokio::test]
async fn upsert_into_named_graph_and_missing_graph() {
    let base = spawn_server().await;
    let client = Client::new();
    post_json(
        &client,
        format!("{base}/query"),
        json!({"query": "CREATE GRAPH g2"}),
    )
    .await;

    let (status, body) = post_json(
        &client,
        format!("{base}/db/default/upsert/nodes"),
        json!({"labels": ["InG2"], "rows": [{"id": 1}], "graph": "g2"}),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["created"], 1);
    let (_, body) = post_json(
        &client,
        format!("{base}/query"),
        json!({"query": "MATCH (n:InG2) RETURN count(n)"}),
    )
    .await;
    assert_eq!(body["rows"][0][0], 0, "the default graph is untouched");

    let (status, body) = post_json(
        &client,
        format!("{base}/db/default/upsert/nodes"),
        json!({"labels": ["X"], "rows": [{"id": 1}], "graph": "nope"}),
    )
    .await;
    assert_eq!(status, 404, "{body}");
}

#[tokio::test]
async fn upsert_rejects_non_object_rows() {
    let base = spawn_server().await;
    let client = Client::new();
    let (status, body) = post_json(
        &client,
        format!("{base}/db/default/upsert/nodes"),
        json!({"labels": ["P"], "rows": [{"id": 1}, 5]}),
    )
    .await;
    assert_eq!(status, 400);
    assert!(body.to_string().contains("row 1"), "{body}");
}

#[tokio::test]
async fn upsert_rejects_integer_keys_beyond_i64() {
    let base = spawn_server().await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/db/default/upsert/nodes"))
        .json(&json!({
            "labels": ["Item"],
            "key": "id",
            "rows": [
                {"id": 1},
                {"id": 2},
                {"id": 3},
                {"id": 18_446_744_073_709_551_615_u64}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    let text = resp.text().await.unwrap();
    assert!(text.contains("row 3"), "body: {text}");
    assert!(text.contains("out of range"), "body: {text}");
}

// ---------------------------------------------------------------------------
// Write conflicts: 409 over HTTP, a transient error over Bolt, 40001 over GWP
// ---------------------------------------------------------------------------

/// Begins an HTTP transaction and returns its session id.
async fn http_begin(client: &Client, base: &str) -> String {
    let resp = client
        .post(format!("{base}/tx/begin"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    body["session_id"].as_str().unwrap().to_string()
}

/// Runs a statement in an HTTP transaction; the status and the body.
async fn http_tx_query(client: &Client, base: &str, session: &str, query: &str) -> (u16, Value) {
    let resp = client
        .post(format!("{base}/tx/query"))
        .header("X-Session-Id", session)
        .json(&json!({ "query": query }))
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap_or(Value::Null))
}

/// Commits an HTTP transaction; the status and the body.
async fn http_commit(client: &Client, base: &str, session: &str) -> (u16, Value) {
    let resp = client
        .post(format!("{base}/tx/commit"))
        .header("X-Session-Id", session)
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap_or(Value::Null))
}

/// Two transactions write the same node: the second gets 409 `conflict` with
/// the engine's reason (on its write or on its commit, whichever the engine
/// detects it at), its session is gone, and a retry succeeds.
#[tokio::test]
async fn http_write_conflict_is_409_and_a_retry_succeeds() {
    let base = spawn_server().await;
    let client = Client::new();
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:Acct {id: 1, v: 0})"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let first = http_begin(&client, &base).await;
    let second = http_begin(&client, &base).await;
    let (status, body) =
        http_tx_query(&client, &base, &first, "MATCH (n:Acct {id: 1}) SET n.v = 1").await;
    assert_eq!(status, 200, "{body}");

    let (status, body) = http_tx_query(
        &client,
        &base,
        &second,
        "MATCH (n:Acct {id: 1}) SET n.v = 2",
    )
    .await;
    let conflict = if status == 409 {
        body
    } else {
        assert_eq!(status, 200, "{body}");
        let (status, body) = http_commit(&client, &base, &first).await;
        assert_eq!(status, 200, "{body}");
        let (status, body) = http_commit(&client, &base, &second).await;
        assert_eq!(status, 409, "the second commit conflicts: {body}");
        // The engine ended the transaction: the session is gone.
        let (status, _) = http_commit(&client, &base, &second).await;
        assert_eq!(status, 404);
        body
    };
    assert_eq!(conflict["error"], "conflict", "{conflict}");
    assert!(
        conflict["detail"].as_str().is_some_and(|d| !d.is_empty()),
        "the reason is in the response: {conflict}"
    );

    // Whatever was left open, finish it, then retry the second write.
    let _ = http_commit(&client, &base, &first).await;
    let _ = http_commit(&client, &base, &second).await;
    let retry = http_begin(&client, &base).await;
    let (status, body) =
        http_tx_query(&client, &base, &retry, "MATCH (n:Acct {id: 1}) SET n.v = 2").await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = http_commit(&client, &base, &retry).await;
    assert_eq!(status, 200, "{body}");

    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n:Acct {id: 1}) RETURN n.v AS v"}))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"][0][0], 2, "{body}");
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_write_conflict_is_gqlstatus_40001() {
    let (http, gwp_endpoint) = spawn_server_with_gwp().await;
    let resp = Client::new()
        .post(format!("{http}/query"))
        .json(&json!({"query": "INSERT (:Acct {id: 1, v: 0})"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut first_session = conn.create_session().await.unwrap();
    let mut second_session = conn.create_session().await.unwrap();
    let mut first = first_session.begin_transaction().await.unwrap();
    let mut second = second_session.begin_transaction().await.unwrap();

    let mut cursor = first
        .execute_simple("MATCH (n:Acct {id: 1}) SET n.v = 1")
        .await
        .unwrap();
    assert!(cursor.is_success().await.unwrap());

    let mut cursor = second
        .execute_simple("MATCH (n:Acct {id: 1}) SET n.v = 2")
        .await
        .unwrap();
    let code = if cursor.is_success().await.unwrap() {
        first.commit().await.unwrap();
        match second.commit().await {
            Err(gwp::error::GqlError::Status { status }) => status.code.clone(),
            other => panic!("expected a GQLSTATUS from the commit, got {other:?}"),
        }
    } else {
        let summary = cursor.summary().await.unwrap().cloned().unwrap();
        summary.status.unwrap().code
    };
    assert_eq!(code, "40001", "a write conflict is a serialization failure");
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_write_conflict_is_a_transient_error() {
    let (http, bolt_addr) = spawn_server_with_bolt().await;
    let resp = Client::new()
        .post(format!("{http}/query"))
        .json(&json!({"query": "INSERT (:Acct {id: 1, v: 0})"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let mut first = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();
    let mut second = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();
    first.begin().await.unwrap();
    second.begin().await.unwrap();
    let _summary = first
        .run("MATCH (n:Acct {id: 1}) SET n.v = 1")
        .await
        .unwrap();

    let code = match second.run("MATCH (n:Acct {id: 1}) SET n.v = 2").await {
        Err(boltr::BoltError::Query { code, .. }) => code,
        Err(other) => panic!("expected a FAILURE with a code, got {other:?}"),
        Ok(_) => {
            first.commit().await.unwrap();
            match second.commit().await {
                Err(boltr::BoltError::Query { code, .. }) => code,
                other => panic!("expected a FAILURE with a code, got {other:?}"),
            }
        }
    };
    assert!(
        code.starts_with("Neo.TransientError."),
        "drivers retry transient errors only: {code}"
    );
}

/// Runs a statement in a language in an HTTP transaction; the status and the body.
#[cfg(all(feature = "sparql", feature = "triple-store"))]
async fn http_tx_query_in(
    client: &Client,
    base: &str,
    session: &str,
    language: &str,
    query: &str,
) -> (u16, Value) {
    let resp = client
        .post(format!("{base}/tx/query"))
        .header("X-Session-Id", session)
        .json(&json!({ "query": query, "language": language }))
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap_or(Value::Null))
}

/// Counts the `:Key {id: 1}` nodes over HTTP.
async fn http_key_count(client: &Client, base: &str) -> Value {
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n:Key {id: 1}) RETURN count(n) AS c"}))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    body["rows"][0][0].clone()
}

/// Two transactions MERGE one pattern that neither sees yet: since grafeo
/// 0.6.3 the younger gets the retryable `GRAFEO-T001` (at its MERGE or at its
/// commit) instead of creating a duplicate, so HTTP answers 409 `conflict`,
/// and its retry matches the node the older one created.
#[tokio::test]
async fn http_concurrent_merge_is_409_and_the_retry_matches() {
    let base = spawn_server().await;
    let client = Client::new();
    let older = http_begin(&client, &base).await;
    let younger = http_begin(&client, &base).await;
    let (status, body) = http_tx_query(&client, &base, &older, "MERGE (:Key {id: 1})").await;
    assert_eq!(status, 200, "{body}");

    let (status, body) = http_tx_query(&client, &base, &younger, "MERGE (:Key {id: 1})").await;
    let conflict = if status == 409 {
        body
    } else {
        assert_eq!(status, 200, "{body}");
        let (status, body) = http_commit(&client, &base, &older).await;
        assert_eq!(status, 200, "{body}");
        let (status, body) = http_commit(&client, &base, &younger).await;
        assert_eq!(status, 409, "the younger commit conflicts: {body}");
        body
    };
    assert_eq!(conflict["error"], "conflict", "{conflict}");
    assert!(
        conflict["detail"].as_str().is_some_and(|d| !d.is_empty()),
        "the reason is in the response: {conflict}"
    );

    let _ = http_commit(&client, &base, &older).await;
    let _ = http_commit(&client, &base, &younger).await;
    let retry = http_begin(&client, &base).await;
    let (status, body) = http_tx_query(&client, &base, &retry, "MERGE (:Key {id: 1})").await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = http_commit(&client, &base, &retry).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        http_key_count(&client, &base).await,
        1,
        "MERGE created it once"
    );
}

/// Two transactions MERGE the same existing node without `ON MATCH SET`: both
/// commit (grafeo 0.6.2 failed the second with a conflict).
#[tokio::test]
async fn http_merge_that_only_matches_commits_in_both() {
    let base = spawn_server().await;
    let client = Client::new();
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:Key {id: 1})"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let first = http_begin(&client, &base).await;
    let second = http_begin(&client, &base).await;
    for session in [&first, &second] {
        let (status, body) = http_tx_query(&client, &base, session, "MERGE (:Key {id: 1})").await;
        assert_eq!(status, 200, "{body}");
    }
    for session in [&first, &second] {
        let (status, body) = http_commit(&client, &base, session).await;
        assert_eq!(status, 200, "{body}");
    }
    assert_eq!(http_key_count(&client, &base).await, 1);
}

/// The concurrent MERGE conflict over GWP is GQLSTATUS 40001.
#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_concurrent_merge_is_gqlstatus_40001() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut older_session = conn.create_session().await.unwrap();
    let mut younger_session = conn.create_session().await.unwrap();
    let mut older = older_session.begin_transaction().await.unwrap();
    let mut younger = younger_session.begin_transaction().await.unwrap();

    let mut cursor = older.execute_simple("MERGE (:Key {id: 1})").await.unwrap();
    assert!(cursor.is_success().await.unwrap());

    let mut cursor = younger
        .execute_simple("MERGE (:Key {id: 1})")
        .await
        .unwrap();
    let code = if cursor.is_success().await.unwrap() {
        older.commit().await.unwrap();
        match younger.commit().await {
            Err(gwp::error::GqlError::Status { status }) => status.code.clone(),
            other => panic!("expected a GQLSTATUS from the commit, got {other:?}"),
        }
    } else {
        let summary = cursor.summary().await.unwrap().cloned().unwrap();
        summary.status.unwrap().code
    };
    assert_eq!(code, "40001", "a MERGE conflict is a serialization failure");
}

/// Counts the `:Marker` nodes over HTTP.
async fn http_marker_count(client: &Client, base: &str) -> Value {
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n:Marker) RETURN count(n) AS c"}))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    body["rows"][0][0].clone()
}

/// Inserts `:Acct {id: 1}` over HTTP.
async fn http_insert_acct(client: &Client, base: &str) {
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "INSERT (:Acct {id: 1, v: 0})"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

/// Begins an HTTP transaction that writes `:Acct {id: 1}`, so another open
/// transaction's write of the node conflicts (the first writer wins);
/// returns the writer's session id.
async fn http_acct_writer(client: &Client, base: &str) -> String {
    let writer = http_begin(client, base).await;
    let (status, body) =
        http_tx_query(client, base, &writer, "MATCH (n:Acct {id: 1}) SET n.v = 1").await;
    assert_eq!(status, 200, "{body}");
    writer
}

/// A write conflict rolls the whole transaction back, as a conflict says
/// ("nothing of the transaction took effect"): a later statement and the
/// commit answer 409 saying so, where they ran and committed the writes
/// before and after the conflict.
#[tokio::test]
async fn http_write_conflict_rolls_the_transaction_back() {
    let base = spawn_server().await;
    let client = Client::new();
    http_insert_acct(&client, &base).await;
    let tx = http_begin(&client, &base).await;
    let (status, body) = http_tx_query(&client, &base, &tx, "INSERT (:Marker {n: 1})").await;
    assert_eq!(status, 200, "{body}");
    let writer = http_acct_writer(&client, &base).await;

    let (status, body) =
        http_tx_query(&client, &base, &tx, "MATCH (n:Acct {id: 1}) SET n.v = 2").await;
    assert_eq!(status, 409, "{body}");
    let (status, body) = http_commit(&client, &base, &writer).await;
    assert_eq!(status, 200, "{body}");

    let (status, body) = http_tx_query(&client, &base, &tx, "INSERT (:Marker {n: 2})").await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["error"], "conflict", "{body}");
    assert!(
        body["detail"]
            .as_str()
            .is_some_and(|d| d.contains("rolled back")),
        "{body}"
    );
    let (status, body) = http_commit(&client, &base, &tx).await;
    assert_eq!(status, 409, "the commit is refused: {body}");
    assert!(
        body["detail"]
            .as_str()
            .is_some_and(|d| d.contains("rolled back")),
        "{body}"
    );
    assert_eq!(http_marker_count(&client, &base).await, 0);
}

/// Over GWP a write conflict rolls the transaction back too: the conflict is
/// 40001, a later statement and the commit 25I02 (transaction in a failed
/// state), nothing of it persists, and the session begins a new one.
#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_write_conflict_rolls_the_transaction_back() {
    let (http, gwp_endpoint) = spawn_server_with_gwp().await;
    let client = Client::new();
    http_insert_acct(&client, &http).await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();
    let mut tx = session.begin_transaction().await.unwrap();
    let mut cursor = tx.execute_simple("INSERT (:Marker {n: 1})").await.unwrap();
    assert!(cursor.is_success().await.unwrap());
    let writer = http_acct_writer(&client, &http).await;

    let mut code_of = async |statement: &str| {
        let mut cursor = tx.execute_simple(statement).await.unwrap();
        assert!(!cursor.is_success().await.unwrap(), "{statement}");
        let summary = cursor.summary().await.unwrap().cloned().unwrap();
        summary.status.unwrap().code
    };
    assert_eq!(code_of("MATCH (n:Acct {id: 1}) SET n.v = 2").await, "40001");
    let (status, body) = http_commit(&client, &http, &writer).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(code_of("INSERT (:Marker {n: 2})").await, "25I02");
    match tx.commit().await {
        Err(gwp::error::GqlError::Status { status }) => assert_eq!(status.code, "25I02"),
        other => panic!("expected 25I02 from the commit, got {other:?}"),
    }
    assert_eq!(http_marker_count(&client, &http).await, 0);

    let mut tx = session.begin_transaction().await.unwrap();
    let mut cursor = tx.execute_simple("INSERT (:Marker {n: 3})").await.unwrap();
    assert!(cursor.is_success().await.unwrap());
    tx.commit().await.unwrap();
    assert_eq!(http_marker_count(&client, &http).await, 1);
}

/// `--query-timeout` holds over GWP as over HTTP: a statement that runs past
/// it fails at the timeout with GQLSTATUS 25I03, where GWP ran it to its end,
/// and stops, so the session runs its next statement at once.
#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_statement_past_the_query_timeout_is_gqlstatus_25i03() {
    let config = grafeo_service::ServiceConfig {
        data_dir: None,
        read_only: false,
        allow_external_access: false,
        session_ttl: 300,
        query_timeout: 1,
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
        replication_mode: grafeo_service::replication::ReplicationMode::Standalone,
        backup_dir: None,
        backup_retention: None,
        audit: None,
    };
    let endpoint = serve_gwp(grafeo_service::ServiceState::new(&config)).await;
    let conn = gwp::client::GqlConnection::connect(&endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();

    let started = std::time::Instant::now();
    let mut cursor = session
        .execute_simple("FOR x IN range(1, 300000000) FILTER x % 7 = 99 RETURN count(x) AS c")
        .await
        .unwrap();
    assert!(!cursor.is_success().await.unwrap());
    let summary = cursor.summary().await.unwrap().cloned().unwrap();
    assert_eq!(summary.status.unwrap().code, "25I03");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "answered at the timeout, took {:?}",
        started.elapsed()
    );

    let started = std::time::Instant::now();
    let mut cursor = session.execute_simple("RETURN 1 AS one").await.unwrap();
    assert!(cursor.is_success().await.unwrap());
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "the timed-out statement stopped, took {:?}",
        started.elapsed()
    );
}

// ---------------------------------------------------------------------------
// An unavailable database: its own code over GWP (08I01) and Bolt
// ---------------------------------------------------------------------------

/// Closes the default database under its open sessions, as a restore or a
/// delete does.
#[cfg(any(feature = "gwp", feature = "bolt"))]
fn close_default(service: &grafeo_service::ServiceState) {
    service
        .databases()
        .get("default")
        .unwrap()
        .db()
        .close()
        .unwrap();
}

/// A database closed under a session is GQLSTATUS 08I01 (class 08,
/// connection exception, sent as gRPC `UNAVAILABLE`), for a commit and for a
/// statement, which were a plain transaction error and a syntax error (42001).
#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_unavailable_database_is_gqlstatus_08i01() {
    let service = grafeo_service::ServiceState::new_in_memory(300);
    let endpoint = serve_gwp(service.clone()).await;
    let conn = gwp::client::GqlConnection::connect(&endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();
    let mut tx = session.begin_transaction().await.unwrap();
    let mut cursor = tx.execute_simple("INSERT (:Probe)").await.unwrap();
    assert!(cursor.is_success().await.unwrap());
    close_default(&service);

    match tx.commit().await {
        Err(gwp::error::GqlError::Status { status }) => assert_eq!(status.code, "08I01"),
        other => panic!("expected 08I01 from the commit, got {other:?}"),
    }
    let mut cursor = session
        .execute("RETURN 1 AS one", std::collections::HashMap::new())
        .await
        .unwrap();
    assert!(!cursor.is_success().await.unwrap());
    let summary = cursor.summary().await.unwrap().cloned().unwrap();
    assert_eq!(summary.status.unwrap().code, "08I01");
}

/// A database closed under a session is the transient `DatabaseUnavailable`
/// over Bolt, for a commit and for a statement.
#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_unavailable_database_is_a_transient_error() {
    let service = grafeo_service::ServiceState::new_in_memory(300);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    drop(listener);
    let backend = grafeo_boltr::GrafeoBackend::new(service.clone()).with_advertise_addr(addr);
    tokio::spawn(async move {
        grafeo_boltr::serve(backend, addr, grafeo_boltr::BoltrOptions::default())
            .await
            .unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let mut session = boltr::client::BoltSession::connect(addr).await.unwrap();
    session.begin().await.unwrap();
    let _summary = session.run("CREATE (:Probe)").await.unwrap();
    close_default(&service);

    let unavailable = "Neo.TransientError.General.DatabaseUnavailable";
    // The client keeps only the message of a failed COMMIT, so read its
    // FAILURE: `code` up to Bolt 5.6, `neo4j_code` from 5.7.
    let conn = session.connection();
    conn.send(&boltr::message::ClientMessage::Commit)
        .await
        .unwrap();
    match conn.recv().await.unwrap() {
        boltr::message::ServerMessage::Failure { metadata } => {
            let code = metadata
                .get("neo4j_code")
                .or_else(|| metadata.get("code"))
                .and_then(|v| v.as_str());
            assert_eq!(code, Some(unavailable), "{metadata:?}");
        }
        other => panic!("expected a FAILURE from the commit, got {other:?}"),
    }
    let mut session = boltr::client::BoltSession::connect(addr).await.unwrap();
    match session.run("RETURN 1 AS one").await {
        Err(boltr::BoltError::Query { code, .. }) => assert_eq!(code, unavailable),
        other => panic!("expected a FAILURE from the statement, got {other:?}"),
    }
}

/// The concurrent MERGE conflict over Bolt is a transient error, which drivers
/// retry in a managed transaction.
#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_concurrent_merge_is_a_transient_error() {
    let (_http, bolt_addr) = spawn_server_with_bolt().await;
    let mut older = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();
    let mut younger = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();
    older.begin().await.unwrap();
    younger.begin().await.unwrap();
    let _summary = older.run("MERGE (:Key {id: 1})").await.unwrap();

    let code = match younger.run("MERGE (:Key {id: 1})").await {
        Err(boltr::BoltError::Query { code, .. }) => code,
        Err(other) => panic!("expected a FAILURE with a code, got {other:?}"),
        Ok(_) => {
            older.commit().await.unwrap();
            match younger.commit().await {
                Err(boltr::BoltError::Query { code, .. }) => code,
                other => panic!("expected a FAILURE with a code, got {other:?}"),
            }
        }
    };
    assert_eq!(code, "Neo.TransientError.Transaction.Outdated");
}

/// Two SPARQL transactions delete one triple: since grafeo 0.6.3 the second
/// fails with `GRAFEO-T001` (at its delete or at its commit), which HTTP
/// answers as a 409 `conflict`. A write that changes nothing in its snapshot
/// (inserting a triple it already holds) records nothing and does not
/// conflict, so the case is two deletes.
#[cfg(all(feature = "sparql", feature = "triple-store"))]
#[tokio::test]
async fn http_conflicting_sparql_updates_are_409() {
    let base = spawn_server().await;
    let client = Client::new();
    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({"name": "rdf-tx", "database_type": "Rdf"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let triple = "<http://ex.org/a> <http://ex.org/p> <http://ex.org/b>";
    let begin = || async {
        let resp = client
            .post(format!("{base}/tx/begin"))
            .json(&json!({"database": "rdf-tx"}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let body: Value = resp.json().await.unwrap();
        body["session_id"].as_str().unwrap().to_string()
    };
    let load = begin().await;
    let insert = format!("INSERT DATA {{ {triple} }}");
    let (status, body) = http_tx_query_in(&client, &base, &load, "sparql", &insert).await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = http_commit(&client, &base, &load).await;
    assert_eq!(status, 200, "{body}");

    let first = begin().await;
    let second = begin().await;
    let delete = format!("DELETE DATA {{ {triple} }}");
    let (status, body) = http_tx_query_in(&client, &base, &first, "sparql", &delete).await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = http_tx_query_in(&client, &base, &second, "sparql", &delete).await;
    let conflict = if status == 409 {
        body
    } else {
        assert_eq!(status, 200, "{body}");
        let (status, body) = http_commit(&client, &base, &first).await;
        assert_eq!(status, 200, "{body}");
        let (status, body) = http_commit(&client, &base, &second).await;
        assert_eq!(status, 409, "the second commit conflicts: {body}");
        body
    };
    assert_eq!(conflict["error"], "conflict", "{conflict}");
    let _ = http_commit(&client, &base, &first).await;
    let _ = http_commit(&client, &base, &second).await;

    let check = begin().await;
    let (status, body) = http_tx_query_in(
        &client,
        &base,
        &check,
        "sparql",
        &format!("ASK {{ {triple} }}"),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["rows"][0][0], false, "the delete stands: {body}");
}

// ---------------------------------------------------------------------------
// Query language names
// ---------------------------------------------------------------------------

/// An unknown language is a 400 that names it and the supported ones; it ran
/// as GQL before 0.6.
#[tokio::test]
async fn unknown_language_is_400() {
    let base = spawn_server().await;
    let client = Client::new();
    for language in ["aql", "cyper", ""] {
        let resp = client
            .post(format!("{base}/query"))
            .json(&json!({"query": "RETURN 1 AS x", "language": language}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 400, "language {language:?}");
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["error"], "bad_request");
        let detail = body["detail"].as_str().unwrap();
        assert!(
            detail.contains(&format!("unsupported language '{language}'"))
                && detail.contains("sql-pgq"),
            "{detail}"
        );
    }
}

/// Language names match without regard to case: `"Cypher"` runs as Cypher.
#[cfg(feature = "cypher")]
#[tokio::test]
async fn language_names_ignore_case() {
    let base = spawn_server().await;
    let client = Client::new();
    for language in ["Cypher", "CYPHER", "cypher"] {
        let resp = client
            .post(format!("{base}/query"))
            .json(&json!({"query": "RETURN toInteger('7') AS x", "language": language}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200, "language {language:?}");
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["rows"][0][0], 7, "{body}");
    }
}

/// A batch with an unknown language fails before anything runs.
#[tokio::test]
async fn batch_with_unknown_language_is_400() {
    let base = spawn_server().await;
    let client = Client::new();
    let resp = client
        .post(format!("{base}/batch"))
        .json(&json!({"queries": [
            {"query": "INSERT (:Batch)"},
            {"query": "RETURN 1", "language": "aql"}
        ]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
    let body: Value = resp.json().await.unwrap();
    assert!(
        body["detail"]
            .as_str()
            .unwrap()
            .contains("query at index 1 failed: unsupported language 'aql'"),
        "{body}"
    );
    let resp = client
        .post(format!("{base}/query"))
        .json(&json!({"query": "MATCH (n:Batch) RETURN count(n) AS c"}))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"][0][0], 0, "nothing ran: {body}");
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_unknown_language_is_refused() {
    let (_http, bolt_addr) = spawn_server_with_bolt().await;
    let mut conn = boltr::client::BoltConnection::connect(bolt_addr)
        .await
        .unwrap();
    conn.hello(boltr::types::BoltDict::new()).await.unwrap();
    conn.logon("none", None, None).await.unwrap();
    let extra = boltr::types::BoltDict::from([(
        "language".to_string(),
        boltr::types::BoltValue::String("aql".to_string()),
    )]);
    let err = conn
        .run("RETURN 1", std::collections::HashMap::new(), extra)
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("unsupported language 'aql'"),
        "{err}"
    );
}

/// Bolt runs Cypher unless the `language` extra names another language:
/// Neo4j drivers cannot set it, and Cypher-only syntax used to fail as GQL.
#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_runs_cypher_by_default() {
    use boltr::types::{BoltDict, BoltValue};
    let (_http, bolt_addr) = spawn_server_with_bolt().await;
    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();
    for (statement, expected) in [
        ("WITH 1 AS x RETURN x", BoltValue::Integer(1)),
        (
            "CREATE (n:Projected {name: 'Alix', age: 30}) RETURN n {.name}",
            BoltValue::Dict(BoltDict::from([(
                "name".to_string(),
                BoltValue::String("Alix".to_string()),
            )])),
        ),
        (
            "RETURN [x IN range(1, 3) | x * 2]",
            BoltValue::List(vec![
                BoltValue::Integer(2),
                BoltValue::Integer(4),
                BoltValue::Integer(6),
            ]),
        ),
        ("RETURN 1.5", BoltValue::Float(1.5)),
    ] {
        let result = session
            .run(statement)
            .await
            .unwrap_or_else(|e| panic!("{statement}: {e}"));
        assert_eq!(result.records[0][0], expected, "{statement}");
    }

    let params = std::collections::HashMap::from([("x".to_string(), BoltValue::Integer(41))]);
    let result = session
        .run_with_params("WITH $x AS x RETURN x + 1", params, BoltDict::new())
        .await
        .unwrap();
    assert_eq!(result.records[0][0], BoltValue::Integer(42));

    // The extra still selects GQL, whose INSERT Cypher does not have.
    let gql = BoltDict::from([("language".to_string(), BoltValue::String("gql".into()))]);
    let inserted = session
        .run_with_params(
            "INSERT (:InsertedOverBolt)",
            std::collections::HashMap::new(),
            gql,
        )
        .await
        .unwrap();
    let Some(BoltValue::Dict(stats)) = inserted.summary.get("stats") else {
        panic!("expected a stats dict in {:?}", inserted.summary);
    };
    assert_eq!(stats.get("nodes-created"), Some(&BoltValue::Integer(1)));
    session.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// Exact decimals (engine 0.6: a GQL number with a point is a decimal)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn http_returns_a_decimal_with_its_scale() {
    let base = spawn_server().await;
    let resp = Client::new()
        .post(format!("{base}/query"))
        .json(&json!({"query": "RETURN 1.50 AS d, 0.1 + 0.2 = 0.3 AS exact"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["rows"][0][0], json!({"$decimal": "1.50"}), "{body}");
    assert_eq!(body["rows"][0][1], true, "{body}");
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_returns_a_decimal() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();
    let mut cursor = session
        .execute("RETURN 1.50 AS d", std::collections::HashMap::new())
        .await
        .unwrap();
    let rows = cursor.collect_rows().await.unwrap();
    match &rows[0][0] {
        gwp::types::Value::Decimal { unscaled, scale } => {
            assert_eq!(unscaled, &vec![0x00, 0x96], "150");
            assert_eq!(*scale, 2);
        }
        other => panic!("expected a decimal, got {other:?}"),
    }
    session.close().await.unwrap();
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_returns_a_decimal_as_its_text() {
    let (_http, bolt_addr) = spawn_server_with_bolt().await;
    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();
    // A decimal literal is GQL's; Bolt's default Cypher reads 1.50 as a float.
    let gql = boltr::types::BoltDict::from([(
        "language".to_string(),
        boltr::types::BoltValue::String("gql".to_string()),
    )]);
    let result = session
        .run_with_params("RETURN 1.50 AS d", std::collections::HashMap::new(), gql)
        .await
        .unwrap();
    assert_eq!(
        result.records[0][0],
        boltr::types::BoltValue::String("1.50".to_string())
    );
}

// ---------------------------------------------------------------------------
// RDF terms (engine 0.6: SPARQL results hold typed terms)
// ---------------------------------------------------------------------------

/// Inserts an IRI, a tagged literal and a typed literal for the term tests.
async fn insert_rdf_terms(client: &Client, base: &str) {
    let resp = client
        .post(format!("{base}/sparql"))
        .json(&json!({"query": "PREFIX ex: <http://example.org/> INSERT DATA { ex:alix ex:name \"Alix\"@en . ex:alix ex:age 30 }"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "{}", resp.text().await.unwrap());
}

#[tokio::test]
async fn sparql_rows_hold_term_tags() {
    let base = spawn_server().await;
    let client = Client::new();
    insert_rdf_terms(&client, &base).await;
    let resp = client
        .post(format!("{base}/sparql"))
        .json(&json!({"query": "PREFIX ex: <http://example.org/> SELECT ?s ?name ?age WHERE { ?s ex:name ?name . ?s ex:age ?age }"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    let term = |term: Value| json!({ "$term": term });
    assert_eq!(
        body["rows"][0],
        json!([
            term(json!({"type": "uri", "value": "http://example.org/alix"})),
            term(json!({"type": "literal", "value": "Alix", "xml:lang": "en"})),
            term(json!({
                "type": "literal",
                "value": "30",
                "datatype": "http://www.w3.org/2001/XMLSchema#integer"
            })),
        ]),
        "{body}"
    );
}

#[tokio::test]
async fn sparql_results_json_keeps_the_terms() {
    let base = spawn_server().await;
    let client = Client::new();
    insert_rdf_terms(&client, &base).await;
    let resp = client
        .post(format!("{base}/db/default/sparql"))
        .header("content-type", "application/sparql-query")
        .header("accept", "application/sparql-results+json")
        .body("PREFIX ex: <http://example.org/> SELECT ?s ?name ?age WHERE { ?s ex:name ?name . ?s ex:age ?age }")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = serde_json::from_str(&resp.text().await.unwrap()).unwrap();
    let binding = &body["results"]["bindings"][0];
    assert_eq!(
        binding["s"],
        json!({"type": "uri", "value": "http://example.org/alix"}),
        "{body}"
    );
    assert_eq!(
        binding["name"],
        json!({"type": "literal", "value": "Alix", "xml:lang": "en"}),
        "{body}"
    );
    assert_eq!(
        binding["age"],
        json!({"type": "literal", "value": "30", "datatype": "http://www.w3.org/2001/XMLSchema#integer"}),
        "{body}"
    );
}

#[tokio::test]
async fn graph_store_get_writes_the_terms_as_ntriples() {
    let base = spawn_server().await;
    let client = Client::new();
    insert_rdf_terms(&client, &base).await;
    let resp = client
        .get(format!("{base}/db/default/graph-store?default"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("<http://example.org/alix> <http://example.org/name> \"Alix\"@en ."),
        "{body}"
    );
}

/// The graphs the Graph Store tests write: the default one and a named one.
const GRAPHS: [&str; 2] = ["default", "graph=http://example.org/people"];

/// Sends `document` to the Graph Store's graph `graph` (a query string) and returns the answer.
async fn send_document(
    client: &Client,
    base: &str,
    method: reqwest::Method,
    graph: &str,
    (content_type, document): (&str, &str),
) -> reqwest::Response {
    client
        .request(method, format!("{base}/db/default/graph-store?{graph}"))
        .header("content-type", content_type)
        .body(document.to_string())
        .send()
        .await
        .unwrap()
}

/// The triples of the Graph Store's graph `graph`, as sorted lines of N-Triples.
async fn graph_lines(client: &Client, base: &str, graph: &str) -> Vec<String> {
    let resp = client
        .get(format!("{base}/db/default/graph-store?{graph}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();
    let mut lines: Vec<String> = body.lines().map(str::to_string).collect();
    lines.sort();
    lines
}

/// A server whose default graph holds Alix and whose named graph holds Gus.
async fn spawn_server_with_two_graphs(client: &Client) -> String {
    let base = spawn_server().await;
    for (graph, name) in GRAPHS.iter().zip(["Alix", "Gus"]) {
        let document = format!("<http://example.org/old> <http://example.org/name> \"{name}\" .");
        let resp = send_document(
            client,
            &base,
            reqwest::Method::PUT,
            graph,
            ("application/n-triples", &document),
        )
        .await;
        assert_eq!(resp.status(), 204, "{}", resp.text().await.unwrap());
    }
    base
}

/// A document with an error is refused whole: both graphs keep their triples.
#[tokio::test]
async fn a_refused_document_leaves_the_graphs_as_they_were() {
    let client = Client::new();
    let base = spawn_server_with_two_graphs(&client).await;
    let before = [
        graph_lines(&client, &base, GRAPHS[0]).await,
        graph_lines(&client, &base, GRAPHS[1]).await,
    ];
    assert!(before[0][0].contains("Alix") && before[1][0].contains("Gus"));

    let refused = [
        // A triple without an object, alone and after a good one.
        (
            "application/n-triples",
            "<http://example.org/mia> <http://example.org/name> .",
        ),
        (
            "application/n-triples",
            "<http://example.org/mia> <http://example.org/name> \"Mia\" .\nno triple",
        ),
        // A broken escape.
        (
            "application/n-triples",
            r#"<http://example.org/mia> <http://example.org/name> "Mia\u12" ."#,
        ),
        (
            "text/turtle",
            "@prefix ex: <http://example.org/> .\nex:mia ex:name \"Mia\\u12\" .",
        ),
        // Characters no IRI may hold, also as an escape, in each place of an IRI.
        (
            "application/n-triples",
            "<http://example.org/mi a> <http://example.org/name> \"Mia\" .",
        ),
        (
            "application/n-triples",
            "<http://example.org/mia> <http://example.org/na<me> \"Mia\" .",
        ),
        (
            "application/n-triples",
            "<http://example.org/mia> <http://example.org/knows> <http://example.org/ju\nles> .",
        ),
        (
            "application/n-triples",
            r#"<http://example.org/mia\u0020w> <http://example.org/name> "Mia" ."#,
        ),
        (
            "application/n-triples",
            r"<http://example.org/mia> <http://example.org/knows> <http://example.org/a\u003Eb> .",
        ),
        (
            "application/n-triples",
            "<http://example.org/mia> <http://example.org/age> \"30\"^^<http://example.org/a ge> .",
        ),
        (
            "text/turtle",
            "@prefix ex: <http://example.org/a b/> .\nex:mia ex:name \"Mia\" .",
        ),
        // No language tag: the parser takes it, and the insert after the drop refuses it.
        (
            "application/n-triples",
            "<http://example.org/mia> <http://example.org/name> \"Mia\"@en-- .",
        ),
        // No end of the string, no such prefix, a stray brace.
        (
            "text/turtle",
            "@prefix ex: <http://example.org/> .\nex:mia ex:name \"Mia",
        ),
        ("text/turtle", "ex:mia ex:name \"Mia\" ."),
        (
            "text/turtle",
            "@prefix ex: <http://example.org/> .\nex:mia ex:name \"Mia\" . }",
        ),
    ];
    for method in [reqwest::Method::PUT, reqwest::Method::POST] {
        for graph in GRAPHS {
            for document in refused {
                let resp = send_document(&client, &base, method.clone(), graph, document).await;
                let case = format!("{method} {graph} {document:?}");
                assert_eq!(resp.status(), 400, "{case}");
                for (graph, before) in GRAPHS.iter().zip(&before) {
                    assert_eq!(
                        graph_lines(&client, &base, graph).await,
                        *before,
                        "{graph} after {case}"
                    );
                }
            }
        }
    }
}

/// A document that takes the database past its memory limit is refused with the engine's message,
/// and the graph keeps its triples.
#[tokio::test]
async fn a_document_past_the_memory_limit_leaves_the_graph_as_it_was() {
    let client = Client::new();
    let base = spawn_server().await;
    let resp = client
        .post(format!("{base}/db"))
        .json(&json!({
            "name": "small",
            "options": { "memory_limit_bytes": 16 * 1024 * 1024 }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let url = format!("{base}/db/small/graph-store?default");
    let send = |method: reqwest::Method, document: &str| {
        client
            .request(method, &url)
            .header("content-type", "application/n-triples")
            .body(document.to_string())
            .send()
    };
    let old = "<http://example.org/old> <http://example.org/name> \"Alix\" .\n";
    let resp = send(reqwest::Method::PUT, old).await.unwrap();
    assert_eq!(resp.status(), 204);

    let large = (0..20_000)
        .map(|i| format!("<http://example.org/{i}> <http://example.org/name> \"Gus {i}\" .\n"))
        .collect::<Vec<_>>()
        .concat();
    for method in [reqwest::Method::PUT, reqwest::Method::POST] {
        let resp = send(method.clone(), &large).await.unwrap();
        assert_eq!(resp.status(), 400, "{method}");
        let body: Value = resp.json().await.unwrap();
        let detail = body["detail"].as_str().unwrap();
        assert!(detail.contains("GRAFEO-S001"), "{method}: {detail}");
        let graph = client.get(&url).send().await.unwrap();
        assert_eq!(graph.text().await.unwrap(), old, "{method}");
    }
}

/// A `PUT` replaces the graph it names with the document, and leaves the other graph alone.
#[tokio::test]
async fn a_put_replaces_one_graph_with_the_document() {
    let triple = |name: &str, object: &str| {
        format!("<http://example.org/mia> <http://example.org/{name}> {object} .")
    };
    let documents = [
        (
            (
                "application/n-triples; charset=utf-8",
                "# People\n<http://example.org/mia> <http://example.org/name> \"Mia\" . # her name\n\n\
                 <http://example.org/mia> <http://example.org/city> \"K\\u00F6ln\" .\n",
            ),
            vec![triple("city", "\"Köln\""), triple("name", "\"Mia\"")],
        ),
        // Two triples on one line: N-Triples doesn't allow it, so at least neither may go missing.
        (
            (
                "application/n-triples",
                "<http://example.org/mia> <http://example.org/name> \"Mia\" . \
                 <http://example.org/mia> <http://example.org/city> \"Paris\" .",
            ),
            vec![triple("city", "\"Paris\""), triple("name", "\"Mia\"")],
        ),
        // Turtle's own forms: a list of predicates and objects, a directive in either spelling, one
        // inside a string, and an IRI beside a prefix of the same name.
        (
            (
                "text/turtle",
                "@prefix ex: <http://example.org/> . PREFIX urn: <http://example.org/urn/>\n\
                 ex:mia ex:knows ex:jules , <urn:x:1> ;\n  ex:note \"\"\"one\n@prefix two\"\"\" .\n",
            ),
            vec![
                triple("knows", "<http://example.org/jules>"),
                triple("knows", "<urn:x:1>"),
                triple("note", "\"one\\n@prefix two\""),
            ],
        ),
        // A document without a triple empties the graph.
        (("text/turtle", "# nobody\n"), vec![]),
    ];
    for (i, graph) in GRAPHS.into_iter().enumerate() {
        for (document, want) in &documents {
            let client = Client::new();
            let base = spawn_server_with_two_graphs(&client).await;
            let other = GRAPHS[1 - i];
            let before = graph_lines(&client, &base, other).await;
            let resp = send_document(&client, &base, reqwest::Method::PUT, graph, *document).await;
            let case = format!("{graph} {document:?}");
            assert_eq!(resp.status(), 204, "{case}: {}", resp.text().await.unwrap());
            assert_eq!(graph_lines(&client, &base, graph).await, *want, "{case}");
            assert_eq!(graph_lines(&client, &base, other).await, before, "{case}");
        }
    }
}

/// A `POST` adds the document to the graph. A blank node's label is its document's own, so the
/// same document sent twice gives two nodes.
#[tokio::test]
async fn a_post_adds_the_document_to_the_graph() {
    for content_type in ["application/n-triples", "text/turtle"] {
        for (graph, name) in GRAPHS.into_iter().zip(["Alix", "Gus"]) {
            let client = Client::new();
            let base = spawn_server_with_two_graphs(&client).await;
            for _ in 0..2 {
                let resp = send_document(
                    &client,
                    &base,
                    reqwest::Method::POST,
                    graph,
                    (
                        content_type,
                        "_:b <http://example.org/name> \"Mia\" .\n\
                         _:b <http://example.org/knows> _:b .\n",
                    ),
                )
                .await;
                assert_eq!(resp.status(), 204, "{}", resp.text().await.unwrap());
            }
            let lines = graph_lines(&client, &base, graph).await;
            assert_eq!(lines.len(), 5, "{content_type} {graph}: {lines:?}");
            assert!(lines.iter().any(|line| line.contains(name)), "{lines:?}");
            let nodes: std::collections::BTreeSet<&str> = lines
                .iter()
                .filter(|line| line.starts_with("_:"))
                .filter_map(|line| line.split(' ').next())
                .collect();
            assert_eq!(nodes.len(), 2, "{content_type} {graph}: {lines:?}");
            for line in lines.iter().filter(|line| line.contains("knows")) {
                let terms: Vec<&str> = line.split(' ').collect();
                assert_eq!(terms[0], terms[2], "one node within a document: {line}");
            }
        }
    }
}

/// A `POST` that names no graph makes one for the document; a refused document makes none.
#[tokio::test]
async fn a_post_without_a_graph_makes_one_only_for_a_good_document() {
    let state = grafeo_server::AppState::new_in_memory(300);
    let base = spawn_server_from_state(state.clone()).await;
    let client = Client::new();
    let graphs = || {
        let db = state.databases().get("default").unwrap().db();
        match db.rdf_schema() {
            grafeo_engine::SchemaInfo::Rdf(schema) => schema.named_graphs,
            other => panic!("{other:?}"),
        }
    };
    let post = |document: &'static str| {
        client
            .post(format!("{base}/db/default/graph-store"))
            .header("content-type", "text/turtle")
            .body(document)
            .send()
    };

    assert_eq!(post("no triple").await.unwrap().status(), 400);
    assert_eq!(graphs(), Vec::<String>::new());

    let resp = post("<http://example.org/mia> <http://example.org/name> \"Mia\" .")
        .await
        .unwrap();
    assert_eq!(resp.status(), 201);
    let location = resp.headers()["location"].to_str().unwrap().to_string();
    let (_, graph) = location.split_once('?').unwrap();
    assert_eq!(graphs(), [graph.strip_prefix("graph=").unwrap()]);
    let made = client.get(format!("{base}{location}")).send().await;
    assert_eq!(made.unwrap().status(), 200, "{location}");
    assert_eq!(
        graph_lines(&client, &base, graph).await,
        ["<http://example.org/mia> <http://example.org/name> \"Mia\" ."]
    );

    // Without a triple the graph is there, empty.
    assert_eq!(post("").await.unwrap().status(), 201);
    assert_eq!(graphs().len(), 2);
}

/// Documents put at once into a graph that isn't there yet: each takes its turn, so the graph
/// ends with one of them, whole.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn documents_put_at_once_into_a_new_graph_do_not_mix() {
    let client = Client::new();
    let base = spawn_server().await;
    for round in 0..20 {
        let graph = format!("graph=http://example.org/round/{round}");
        let puts = ["Alix", "Gus", "Mia", "Jules"].map(|name| {
            let (client, base, graph) = (client.clone(), base.clone(), graph.clone());
            tokio::spawn(async move {
                let document: String = (0..50)
                    .map(|i| {
                        format!(
                            "<http://example.org/{name}/{i}> <http://example.org/of> \"{name}\" .\n"
                        )
                    })
                    .collect::<Vec<_>>()
                    .concat();
                let content = ("application/n-triples", document.as_str());
                send_document(&client, &base, reqwest::Method::PUT, &graph, content)
                    .await
                    .status()
            })
        });
        for put in puts {
            assert_eq!(put.await.unwrap(), 204, "round {round}");
        }
        let lines = graph_lines(&client, &base, &graph).await;
        let name = lines[0].rsplit('"').nth(1).unwrap();
        assert!(
            lines.len() == 50 && lines.iter().all(|line| line.contains(name)),
            "round {round}: {} triples, not only {name}'s",
            lines.len()
        );
    }
}

/// While a graph is replaced again and again, a reader sees one document or the other, whole.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reader_sees_the_old_document_or_the_new_one() {
    let client = Client::new();
    let base = spawn_server().await;
    let document = |name: &str| -> String {
        (0..200)
            .map(|i| format!("<http://example.org/{i}> <http://example.org/name> \"{name}\" ."))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let documents = [document("Alix"), document("Gus")];
    let put = |i: usize| {
        let (client, base, document) = (client.clone(), base.clone(), documents[i % 2].clone());
        async move {
            let content = ("application/n-triples", document.as_str());
            let resp =
                send_document(&client, &base, reqwest::Method::PUT, GRAPHS[1], content).await;
            assert_eq!(resp.status(), 204);
        }
    };
    put(0).await;
    let writer = tokio::spawn({
        let puts: Vec<_> = (1..40).map(put).collect();
        async move {
            for put in puts {
                put.await;
            }
        }
    });
    while !writer.is_finished() {
        let lines = graph_lines(&client, &base, GRAPHS[1]).await;
        let of_alix = lines.iter().filter(|line| line.contains("Alix")).count();
        assert_eq!(lines.len(), 200);
        assert!(
            of_alix == 0 || of_alix == 200,
            "{of_alix} of 200 are Alix's"
        );
    }
    writer.await.unwrap();
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_returns_rdf_terms_as_plain_values() {
    let (http, bolt_addr) = spawn_server_with_bolt().await;
    insert_rdf_terms(&Client::new(), &http).await;
    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();
    let sparql = boltr::types::BoltDict::from([(
        "language".to_string(),
        boltr::types::BoltValue::String("sparql".to_string()),
    )]);
    let result = session
        .run_with_params(
            "PREFIX ex: <http://example.org/> SELECT ?s ?name WHERE { ?s ex:name ?name }",
            std::collections::HashMap::new(),
            sparql,
        )
        .await
        .unwrap();
    assert_eq!(
        result.records[0],
        vec![
            boltr::types::BoltValue::String("http://example.org/alix".to_string()),
            boltr::types::BoltValue::String("Alix".to_string()),
        ]
    );
    session.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// GWP catalog: IF NOT EXISTS, OR REPLACE and IF EXISTS (#80)
// ---------------------------------------------------------------------------

/// A catalog `CreateGraph` of an in-memory LPG graph with the given flags.
#[cfg(feature = "gwp")]
fn gwp_graph(name: &str, if_not_exists: bool, or_replace: bool) -> gwp::server::CreateGraphConfig {
    gwp::server::CreateGraphConfig {
        schema: "default".to_string(),
        name: name.to_string(),
        if_not_exists,
        or_replace,
        type_spec: None,
        copy_of: None,
        storage_mode: "inmemory".to_string(),
        memory_limit_bytes: None,
        backward_edges: None,
        threads: None,
        wal_enabled: None,
        wal_durability: None,
    }
}

/// The gRPC code of a catalog error.
#[cfg(feature = "gwp")]
fn grpc_code(err: &gwp::error::GqlError) -> tonic::Code {
    match err {
        gwp::error::GqlError::Grpc(status) => status.code(),
        other => panic!("expected a gRPC error, got {other:?}"),
    }
}

/// Inserts one node into engine graph `graph` of the default database.
#[cfg(feature = "gwp")]
async fn insert_one_node(gwp_endpoint: &str, graph: &str) {
    let conn = gwp::client::GqlConnection::connect(gwp_endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();
    session.set_graph(graph).await.unwrap();
    session.execute_simple("INSERT (:Kept)").await.unwrap();
    session.close().await.unwrap();
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_create_graph_if_not_exists_keeps_an_existing_graph() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut catalog = conn.create_catalog_client();

    let created = catalog
        .create_graph(gwp_graph("g80", true, false))
        .await
        .unwrap();
    assert_eq!(created.name, "g80");
    insert_one_node(&gwp_endpoint, "g80").await;

    let again = catalog
        .create_graph(gwp_graph("g80", true, false))
        .await
        .expect("IF NOT EXISTS on an existing graph succeeds");
    assert_eq!(again.node_count, 1, "the existing graph is kept");

    let err = catalog
        .create_graph(gwp_graph("g80", false, false))
        .await
        .unwrap_err();
    assert_eq!(grpc_code(&err), tonic::Code::AlreadyExists);
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_create_graph_or_replace_replaces_the_graph() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut catalog = conn.create_catalog_client();

    catalog
        .create_graph(gwp_graph("g80", false, true))
        .await
        .expect("OR REPLACE creates a missing graph");
    insert_one_node(&gwp_endpoint, "g80").await;

    let replaced = catalog
        .create_graph(gwp_graph("g80", false, true))
        .await
        .expect("OR REPLACE on an existing graph succeeds");
    assert_eq!(replaced.node_count, 0, "the graph is a new, empty one");
    let graphs = catalog.list_graphs("default").await.unwrap();
    assert_eq!(graphs.iter().filter(|g| g.name == "g80").count(), 1);
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_create_graph_refuses_or_replace_with_if_not_exists() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut catalog = conn.create_catalog_client();

    let err = catalog
        .create_graph(gwp_graph("g80", true, true))
        .await
        .unwrap_err();
    assert_eq!(grpc_code(&err), tonic::Code::InvalidArgument);
    let graphs = catalog.list_graphs("default").await.unwrap();
    assert!(
        graphs.iter().all(|g| g.name != "g80"),
        "nothing was created"
    );
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_drop_graph_if_exists_on_a_missing_graph() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut catalog = conn.create_catalog_client();

    let existed = catalog
        .drop_graph("default", "nope", true)
        .await
        .expect("IF EXISTS on a missing graph succeeds");
    assert!(!existed, "a missing graph did not exist");

    let err = catalog
        .drop_graph("default", "nope", false)
        .await
        .unwrap_err();
    assert_eq!(grpc_code(&err), tonic::Code::NotFound);

    catalog
        .create_graph(gwp_graph("g80", false, false))
        .await
        .unwrap();
    assert!(catalog.drop_graph("default", "g80", true).await.unwrap());
}

// ---------------------------------------------------------------------------
// GWP sessions follow ISO/IEC 39075: graph and schema are session state inside
// one database (`_database`), and session commands keep an open transaction
// ---------------------------------------------------------------------------

/// Counts the nodes with `label` in database `db` over HTTP.
#[cfg(feature = "gwp")]
async fn http_count(http: &str, db: &str, label: &str) -> i64 {
    let resp = Client::new()
        .post(format!("{http}/query"))
        .json(&json!({"query": format!("MATCH (n:{label}) RETURN count(n)"), "database": db}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    body["rows"][0][0].as_i64().unwrap()
}

/// Creates database `name` over HTTP.
#[cfg(feature = "gwp")]
async fn http_create_db(http: &str, name: &str) {
    let resp = Client::new()
        .post(format!("{http}/db"))
        .json(&json!({"name": name}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "{}", resp.text().await.unwrap());
}

/// The GQLSTATUS of a GWP error.
#[cfg(feature = "gwp")]
fn gql_status(err: &gwp::error::GqlError) -> String {
    match err {
        gwp::error::GqlError::Status { status } => status.code.clone(),
        other => panic!("expected a GQLSTATUS error, got {other:?}"),
    }
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_set_graph_selects_a_graph_of_the_database() {
    let (http, gwp_endpoint) = spawn_server_with_gwp().await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();
    session.execute_simple("CREATE GRAPH sales").await.unwrap();

    session.set_graph("sales").await.expect("an engine graph");
    session.execute_simple("INSERT (:InSales)").await.unwrap();
    assert_eq!(
        http_count(&http, "default", "InSales").await,
        0,
        "not in the default graph"
    );
    let mut cursor = session
        .execute_simple("MATCH (n:InSales) RETURN count(n)")
        .await
        .unwrap();
    let rows = cursor.collect_rows().await.unwrap();
    assert!(
        matches!(rows[0][0], gwp::types::Value::Integer(1)),
        "{rows:?}"
    );

    let err = session.set_graph("nope").await.unwrap_err();
    assert_eq!(
        gql_status(&err),
        "42002",
        "an unknown graph is an invalid reference"
    );
    session.close().await.unwrap();
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_session_commands_keep_the_open_transaction() {
    let (http, gwp_endpoint) = spawn_server_with_gwp().await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();
    session.execute_simple("CREATE GRAPH side").await.unwrap();

    let mut tx = session.begin_transaction().await.unwrap();
    tx.execute_simple("INSERT (:Kept)").await.unwrap();
    session
        .set_graph("side")
        .await
        .expect("SESSION SET GRAPH inside a transaction");
    session.set_schema("default").await.unwrap();
    session
        .reset()
        .await
        .expect("SESSION RESET inside a transaction");
    tx.commit()
        .await
        .expect("the transaction survived the session commands");

    assert_eq!(http_count(&http, "default", "Kept").await, 1);
    session.close().await.unwrap();
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_database_parameter_selects_the_database() {
    let (http, gwp_endpoint) = spawn_server_with_gwp().await;
    http_create_db(&http, "other").await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();

    session.set_parameter("_database", "other").await.unwrap();
    session.execute_simple("INSERT (:InOther)").await.unwrap();
    assert_eq!(http_count(&http, "other", "InOther").await, 1);
    assert_eq!(http_count(&http, "default", "InOther").await, 0);

    session.reset().await.unwrap();
    session
        .execute_simple("INSERT (:StillOther)")
        .await
        .unwrap();
    assert_eq!(
        http_count(&http, "other", "StillOther").await,
        1,
        "a reset keeps the database"
    );

    assert!(session.set_parameter("_database", "nope").await.is_err());
    session.close().await.unwrap();
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_database_switch_with_open_transaction_is_25g01() {
    let (http, gwp_endpoint) = spawn_server_with_gwp().await;
    http_create_db(&http, "other").await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();

    let mut tx = session.begin_transaction().await.unwrap();
    tx.execute_simple("INSERT (:BeforeSwitch)").await.unwrap();
    let err = session
        .set_parameter("_database", "other")
        .await
        .unwrap_err();
    assert_eq!(
        gql_status(&err),
        "25G01",
        "a transaction cannot span two databases"
    );
    tx.commit().await.expect("the transaction is still open");
    assert_eq!(http_count(&http, "default", "BeforeSwitch").await, 1);
    session.close().await.unwrap();
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_handshake_reports_grafeodb() {
    let addr = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap()
    };
    let backend = grafeo_gwp::GrafeoBackend::new(grafeo_service::ServiceState::new_in_memory(300));
    tokio::spawn(async move {
        grafeo_gwp::serve(backend, addr, grafeo_gwp::GwpOptions::default())
            .await
            .unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let mut client =
        gwp::proto::session_service_client::SessionServiceClient::connect(format!("http://{addr}"))
            .await
            .unwrap();
    let resp = client
        .handshake(gwp::proto::HandshakeRequest {
            protocol_version: 1,
            credentials: None,
            client_info: std::collections::HashMap::new(),
        })
        .await
        .unwrap()
        .into_inner();
    let info = resp.server_info.expect("server info");
    assert_eq!(info.name, "GrafeoDB");
    assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
}

#[cfg(all(feature = "gwp", feature = "auth"))]
#[tokio::test]
async fn gwp_auth_catalog_needs_a_session() {
    let gwp_endpoint = spawn_gwp_with_auth("catalog-token").await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();

    let mut without_session = conn.create_catalog_client();
    assert!(
        without_session.list_graphs("default").await.is_err(),
        "with authentication on, a catalog call without a session has no identity"
    );

    let session = conn
        .create_session_with_credentials(gwp::proto::AuthCredentials {
            method: Some(gwp::proto::auth_credentials::Method::BearerToken(
                "catalog-token".to_string(),
            )),
        })
        .await
        .unwrap();
    let mut catalog = session.catalog();
    catalog
        .create_graph(gwp_graph("authorized", false, false))
        .await
        .expect("a session-bound catalog call acts as the session");
    assert_eq!(
        graph_names(&catalog.list_graphs("default").await.unwrap()),
        vec!["authorized"]
    );
    session.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// Points, timestamps and warnings (grafeo 0.6.4)
// ---------------------------------------------------------------------------

/// Runs one GQL query over HTTP with parameters and returns the JSON body.
async fn query_json(base: &str, query: &str, params: Value) -> Value {
    let resp = Client::new()
        .post(format!("{base}/query"))
        .json(&json!({"query": query, "params": params}))
        .send()
        .await
        .unwrap();
    let status = resp.status();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(status, 200, "{body}");
    body
}

#[tokio::test]
async fn points_go_in_and_out_as_point_tags() {
    let base = spawn_server().await;
    let body = query_json(
        &base,
        "CREATE (n:Place {name: 'Amsterdam', loc: $amsterdam}) \
         RETURN n.loc AS amsterdam, $summit AS summit, $grid AS grid, $refused AS refused",
        json!({
            "amsterdam": {"$point": {"crs": "WGS-84", "longitude": 4.9041, "latitude": 52.3676}},
            "summit": {"$point": {"x": 6.8652, "y": 45.8326, "z": 4805.59, "srid": 4979}},
            "grid": {"$point": {"x": 3, "y": -0.5}},
            "refused": {"$point": {"x": 1.0}},
        }),
    )
    .await;
    assert_eq!(
        body["rows"][0],
        json!([
            {"$point": {"crs": "wgs-84", "longitude": 4.9041, "latitude": 52.3676}},
            {"$point": {"crs": "wgs-84-3d", "longitude": 6.8652, "latitude": 45.8326, "height": 4805.59}},
            {"$point": {"crs": "cartesian", "x": 3.0, "y": -0.5}},
            {"$point": {"x": 1.0}},
        ]),
        "{body}"
    );
    // The stored point reads back as a point.
    let body = query_json(
        &base,
        "MATCH (n:Place) WHERE n.loc = $loc RETURN n.name, n.loc.latitude",
        json!({"loc": {"$point": {"longitude": 4.9041, "latitude": 52.3676}}}),
    )
    .await;
    assert_eq!(body["rows"], json!([["Amsterdam", 52.3676]]), "{body}");
}

#[cfg(feature = "spatial")]
#[tokio::test]
async fn point_functions_return_point_tags() {
    let base = spawn_server().await;
    let body = query_json(
        &base,
        "RETURN point({x: 1, y: 2, z: 3}) AS p, \
         distance(point({longitude: 0, latitude: 0}), point({longitude: 0, latitude: 0})) AS d",
        json!({}),
    )
    .await;
    assert_eq!(
        body["rows"][0],
        json!([{"$point": {"crs": "cartesian-3d", "x": 1.0, "y": 2.0, "z": 3.0}}, 0.0]),
        "{body}"
    );
}

#[tokio::test]
async fn timestamps_go_in_and_out_as_micros() {
    let base = spawn_server().await;
    let body = query_json(
        &base,
        "RETURN $t AS t",
        json!({"t": {"$timestamp_us": 1_705_314_600_123_456_i64}}),
    )
    .await;
    assert_eq!(
        body["rows"][0][0],
        json!({"$timestamp_us": 1_705_314_600_123_456_i64}),
        "{body}"
    );
}

#[tokio::test]
async fn tagged_values_go_in_and_out_as_grafeo_writes_them() {
    let base = spawn_server().await;
    let tags = json!({
        "b": {"$bytes": "AQID/w=="},
        "z": {"$zoned_datetime": "2024-06-15T10:30:00+05:30"},
        "f": {"$float": "-Infinity"},
    });
    let body = query_json(&base, "RETURN $b AS b, $z AS z, $f AS f", tags.clone()).await;
    assert_eq!(
        body["rows"][0],
        json!([tags["b"], tags["z"], tags["f"]]),
        "{body}"
    );
    query_json(&base, "INSERT (:A {n: 1})-[:R]->(:B {n: 2})", json!({})).await;
    let body = query_json(&base, "MATCH p = (:A)-[:R]->(:B) RETURN p", json!({})).await;
    let path = &body["rows"][0][0]["$path"];
    assert_eq!(path["nodes"].as_array().map(Vec::len), Some(2), "{body}");
    assert_eq!(path["edges"].as_array().map(Vec::len), Some(1), "{body}");
}

#[tokio::test]
async fn params_are_plain_json_values() {
    let base = spawn_server().await;
    let body = query_json(
        &base,
        "RETURN $name AS name, $age + 1 AS next, $tags AS tags",
        json!({"name": "Alix", "age": 30, "tags": ["a", "b"]}),
    )
    .await;
    assert_eq!(body["rows"][0], json!(["Alix", 31, ["a", "b"]]), "{body}");
    let resp = Client::new()
        .post(format!("{base}/query"))
        .json(&json!({"query": "RETURN 1", "params": [1, 2]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400);
}

#[tokio::test]
async fn query_responses_list_their_warnings() {
    let base = spawn_server().await;
    let body = query_json(&base, "RETURN 1 AS one", json!({})).await;
    assert_eq!(body["warnings"], json!([]), "{body}");

    let body = query_json(
        &base,
        "RETURN [1] + [2] AS l, ZONED DATETIME '2024-01-15T10:30:00+01:00' AS z",
        json!({}),
    )
    .await;
    let warnings = body["warnings"].as_array().unwrap();
    let codes: Vec<&str> = warnings
        .iter()
        .map(|w| w["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, ["01X01", "01X02"], "{body}");
    assert!(
        warnings.iter().all(|w| w["kind"] == "deprecation"),
        "{body}"
    );
    assert!(
        warnings[1]["message"].as_str().unwrap().contains("`||`"),
        "{body}"
    );

    // The batch endpoint carries them per statement.
    let resp = Client::new()
        .post(format!("{base}/batch"))
        .json(&json!({"queries": [{"query": "RETURN 1"}, {"query": "RETURN [1] + [2]"}]}))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["results"][0]["warnings"], json!([]), "{body}");
    assert_eq!(body["results"][1]["warnings"][0]["code"], "01X02", "{body}");
}

#[tokio::test]
async fn health_says_whether_credentials_and_tokens_are_kept() {
    let base = spawn_server().await;
    let body: Value = Client::new()
        .get(format!("{base}/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        body["auth"],
        json!({"credentials": false, "basic": false, "token_store": false}),
        "{body}"
    );
    assert_eq!(body["backups"], false, "{body}");

    let (with_backups, _data, _backups) = spawn_server_with_backup().await;
    let body: Value = Client::new()
        .get(format!("{with_backups}/health"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["backups"], true, "{body}");
}

#[cfg(feature = "auth")]
#[tokio::test]
async fn health_flags_follow_the_auth_configuration() {
    let health = |base: String| async move {
        let body: Value = Client::new()
            .get(format!("{base}/health"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        [
            body["auth"]["credentials"].clone(),
            body["auth"]["basic"].clone(),
            body["auth"]["token_store"].clone(),
        ]
    };
    let token_only = spawn_server_with_auth("secret-token").await;
    assert_eq!(
        health(token_only).await,
        [true, false, false].map(Value::from)
    );
    let basic = spawn_server_with_basic_auth("admin", "secret").await;
    assert_eq!(health(basic).await, [true, true, false].map(Value::from));
    let (with_store, _, _) = spawn_server_with_token_store("admin-token", vec![]).await;
    assert_eq!(
        health(with_store).await,
        [true, false, true].map(Value::from)
    );
}

#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_points_and_timestamps_round_trip() {
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();
    let field = |name: &str, value: gwp::types::Value| gwp::types::Field {
        name: name.to_string(),
        value,
    };
    let point = gwp::types::Value::Record(gwp::types::Record {
        fields: vec![field(
            "$point",
            gwp::types::Value::Record(gwp::types::Record {
                fields: vec![
                    field("crs", gwp::types::Value::String("cartesian".to_string())),
                    field("x", gwp::types::Value::Float(3.0)),
                    field("y", gwp::types::Value::Float(-0.5)),
                ],
            }),
        )],
    });
    let timestamp = gwp::types::Value::LocalDateTime(gwp::types::LocalDateTime {
        date: gwp::types::Date {
            year: 2024,
            month: 1,
            day: 15,
        },
        time: gwp::types::LocalTime {
            hour: 10,
            minute: 30,
            second: 0,
            nanosecond: 123_456_000,
        },
    });
    let params = std::collections::HashMap::from([
        ("p".to_string(), point.clone()),
        ("t".to_string(), timestamp.clone()),
    ]);
    let mut cursor = session
        .execute("RETURN $p AS p, $t AS t, $p.x AS x", params)
        .await
        .unwrap();
    let rows = cursor.collect_rows().await.unwrap();
    assert_eq!(
        rows[0],
        vec![point, timestamp, gwp::types::Value::Float(3.0)]
    );
    session.close().await.unwrap();
}

/// A parameter grafeo cannot represent is an error that names it, also inside a list or a record,
/// where the value used to be left out without an error.
#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_refuses_a_parameter_grafeo_cannot_represent() {
    use gwp::types::{Date, Field, LocalDateTime, LocalTime, Record, Value};
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();
    let new_year = |year| {
        Value::LocalDateTime(LocalDateTime {
            date: Date {
                year,
                month: 1,
                day: 1,
            },
            time: LocalTime {
                hour: 0,
                minute: 0,
                second: 0,
                nanosecond: 0,
            },
        })
    };
    let past_the_last = new_year(300_000);
    let in_a_record = Value::Record(Record {
        fields: vec![Field {
            name: "at".to_string(),
            value: past_the_last.clone(),
        }],
    });

    for value in [
        past_the_last.clone(),
        Value::List(vec![new_year(2024), past_the_last]),
        in_a_record,
        Value::UnsignedInteger(1 << 63),
    ] {
        let params = std::collections::HashMap::from([
            ("good".to_string(), Value::Integer(1)),
            ("bad".to_string(), value),
        ]);
        let mut cursor = session
            .execute("RETURN $good AS good, $bad AS bad", params)
            .await
            .unwrap();
        let status = cursor.summary().await.unwrap().cloned().unwrap().status;
        let status = status.unwrap();
        assert_eq!(
            (status.code.as_str(), status.message.as_str()),
            (
                gwp::status::DATA_EXCEPTION,
                "parameter $bad holds a value that grafeo cannot represent"
            )
        );
    }
    session.close().await.unwrap();
}

/// A duration longer than GWP can hold fails the statement, and the session goes on.
#[cfg(feature = "gwp")]
#[tokio::test]
async fn gwp_refuses_to_send_a_duration_it_cannot_hold() {
    use gwp::types::{Duration, Value};
    let (_http, gwp_endpoint) = spawn_server_with_gwp().await;
    let conn = gwp::client::GqlConnection::connect(&gwp_endpoint)
        .await
        .unwrap();
    let mut session = conn.create_session().await.unwrap();

    let mut cursor = session
        .execute_simple("RETURN DURATION 'P200000D' AS span")
        .await
        .unwrap();
    let status = cursor.summary().await.unwrap().cloned().unwrap().status;
    let status = status.unwrap();
    assert_eq!(
        (status.code.as_str(), status.message.as_str()),
        (
            gwp::status::DATA_EXCEPTION,
            "column `span` holds a value that GWP cannot represent"
        )
    );

    let mut cursor = session
        .execute_simple("RETURN DURATION 'P100000D' AS span")
        .await
        .unwrap();
    let rows = cursor.collect_rows().await.unwrap();
    let days = Duration {
        months: 0,
        nanoseconds: 100_000 * 86_400_000_000_000,
    };
    assert_eq!(rows, vec![vec![Value::Duration(days)]]);
    session.close().await.unwrap();
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_points_and_timestamps_round_trip() {
    use boltr::types::{BoltLocalDateTime, BoltPoint2D, BoltPoint3D, BoltValue};
    let (_http, bolt_addr) = spawn_server_with_bolt().await;
    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();
    let wgs84 = BoltValue::Point2D(BoltPoint2D {
        srid: 4326,
        x: 4.9041,
        y: 52.3676,
    });
    let cartesian_3d = BoltValue::Point3D(BoltPoint3D {
        srid: 9157,
        x: 0.1,
        y: 0.2,
        z: 0.3,
    });
    let timestamp = BoltValue::LocalDateTime(BoltLocalDateTime {
        seconds: 1_705_314_600,
        nanoseconds: 123_456_000,
    });
    let params = std::collections::HashMap::from([
        ("p".to_string(), wgs84.clone()),
        ("q".to_string(), cartesian_3d.clone()),
        ("t".to_string(), timestamp.clone()),
    ]);
    let result = session
        .run_with_params(
            "RETURN $p AS p, $q AS q, $t AS t, $p.latitude AS lat",
            params,
            boltr::types::BoltDict::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        result.records[0],
        vec![wgs84, cartesian_3d, timestamp, BoltValue::Float(52.3676)]
    );
    session.close().await.unwrap();
}

// ---------------------------------------------------------------------------
// A query past its timeout: 504, and the engine stops it
// ---------------------------------------------------------------------------

const PAST_ONE_SECOND: &str = "FOR x IN range(1, 300000000) FILTER x % 7 = 99 RETURN count(x) AS c";

#[tokio::test]
async fn a_query_past_its_timeout_is_a_504() {
    let base = spawn_server().await;
    let started = std::time::Instant::now();
    let resp = Client::new()
        .post(format!("{base}/query"))
        .json(&json!({"query": PAST_ONE_SECOND, "timeout_ms": 1000}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 504);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["error"], "timeout");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

#[tokio::test]
async fn a_transaction_statement_past_its_timeout_stops_and_frees_the_transaction() {
    let base = spawn_server().await;
    let client = Client::new();
    let body: Value = client
        .post(format!("{base}/tx/begin"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = body["session_id"].as_str().unwrap().to_string();

    let resp = client
        .post(format!("{base}/tx/query"))
        .header("X-Session-Id", &session_id)
        .json(&json!({"query": PAST_ONE_SECOND, "timeout_ms": 1000}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 504);

    // The next statement waits for the session the timed-out one held: at once only if the engine stopped it.
    let started = std::time::Instant::now();
    let resp = client
        .post(format!("{base}/tx/query"))
        .header("X-Session-Id", &session_id)
        .json(&json!({"query": "RETURN 1 AS one"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "the timed-out statement stopped, took {:?}",
        started.elapsed()
    );
}

/// A transaction statement that waited for the session past its timeout does
/// not run: its caller had a 504, so its write must not land in the
/// transaction. It ran once the session was free, with a fresh deadline.
#[tokio::test]
async fn a_statement_that_waited_past_its_timeout_does_not_run() {
    let base = spawn_server().await;
    let client = Client::new();
    let body: Value = client
        .post(format!("{base}/tx/begin"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = body["session_id"].as_str().unwrap().to_string();
    let statement = |query: &str, timeout_ms: u64| {
        client
            .post(format!("{base}/tx/query"))
            .header("X-Session-Id", &session_id)
            .json(&json!({"query": query, "timeout_ms": timeout_ms}))
            .send()
    };

    // The slow statement holds the session for a second; the late one waits for it past its own 300 ms.
    let late = async {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        statement("INSERT (:Late)", 300).await
    };
    let (slow, late) = tokio::join!(statement(PAST_ONE_SECOND, 1000), late);
    assert_eq!(slow.unwrap().status(), 504);
    assert_eq!(late.unwrap().status(), 504);

    // By now the late statement has had the session, and done nothing with it.
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let body: Value = statement("MATCH (n:Late) RETURN count(n) AS c", 5000)
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["rows"][0][0], 0, "{body}");
}

/// A zoned datetime reaches a driver as its instant: Bolt 5 counts DateTime
/// seconds in UTC, so 10:30+05:30 is 05:00 UTC. They used to be the local
/// wall clock, which drivers showed as 16:00+05:30.
#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_sends_a_zoned_datetime_as_its_utc_instant() {
    use boltr::types::{BoltDateTime, BoltDict, BoltValue};
    let (_http, bolt_addr) = spawn_server_with_bolt().await;
    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();
    let expected = BoltValue::DateTime(BoltDateTime {
        seconds: 1_718_427_600,
        nanoseconds: 0,
        tz_offset_seconds: 19_800,
    });
    let gql = BoltDict::from([("language".to_string(), BoltValue::String("gql".into()))]);
    for (statement, extra) in [
        (
            "RETURN datetime('2024-06-15T10:30:00+05:30')",
            BoltDict::new(),
        ),
        ("RETURN ZONED_DATETIME('2024-06-15T10:30:00+05:30')", gql),
    ] {
        let result = session
            .run_with_params(statement, std::collections::HashMap::new(), extra)
            .await
            .unwrap_or_else(|e| panic!("{statement}: {e}"));
        assert_eq!(result.records[0][0], expected, "{statement}");
    }
    session.close().await.unwrap();
}

/// A zoned datetime parameter (a Python aware datetime, a JS driver
/// DateTime) arrives as one; it used to be dropped, so the statement failed
/// with `Missing parameter: $v`. A zone grafeo cannot hold is a client error
/// that names the parameter.
#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_takes_zoned_datetime_parameters() {
    use boltr::types::{BoltDateTime, BoltDateTimeZoneId, BoltDict, BoltValue};
    let (_http, bolt_addr) = spawn_server_with_bolt().await;
    let mut session = boltr::client::BoltSession::connect(bolt_addr)
        .await
        .unwrap();
    let aware = BoltValue::DateTime(BoltDateTime {
        seconds: 1_718_427_600,
        nanoseconds: 0,
        tz_offset_seconds: 19_800,
    });
    let utc = BoltValue::DateTimeZoneId(BoltDateTimeZoneId {
        seconds: 1_718_427_600,
        nanoseconds: 0,
        tz_id: "UTC".to_string(),
    });
    let params =
        std::collections::HashMap::from([("v".to_string(), aware.clone()), ("u".to_string(), utc)]);
    let result = session
        .run_with_params(
            "RETURN $v AS v, $v = datetime('2024-06-15T10:30:00+05:30') AS same, $u = $v AS instant",
            params,
            BoltDict::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        result.records[0],
        vec![aware, BoltValue::Boolean(true), BoltValue::Boolean(true)]
    );

    let amsterdam = std::collections::HashMap::from([(
        "v".to_string(),
        BoltValue::DateTimeZoneId(BoltDateTimeZoneId {
            seconds: 1_718_427_600,
            nanoseconds: 0,
            tz_id: "Europe/Amsterdam".to_string(),
        }),
    )]);
    match session
        .run_with_params("RETURN $v AS v", amsterdam, BoltDict::new())
        .await
    {
        Err(boltr::BoltError::Query { code, message }) => {
            assert_eq!(code, "Neo.ClientError.Request.Invalid");
            assert!(
                message.contains("$v") && message.contains("Europe/Amsterdam"),
                "{message}"
            );
        }
        other => panic!("expected a client error, got {other:?}"),
    }
}

/// `--query-timeout` holds on Bolt: a statement past it fails with
/// `TransactionTimedOut` (it used to run to completion), and the engine
/// stops it, so the session answers again right after RESET.
#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_enforces_the_query_timeout() {
    let config = grafeo_service::ServiceConfig {
        data_dir: None,
        read_only: false,
        allow_external_access: false,
        session_ttl: 300,
        query_timeout: 1,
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
        replication_mode: grafeo_service::replication::ReplicationMode::Standalone,
        backup_dir: None,
        backup_retention: None,
        audit: None,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    drop(listener);
    let backend = grafeo_boltr::GrafeoBackend::new(grafeo_service::ServiceState::new(&config))
        .with_advertise_addr(addr);
    tokio::spawn(async move {
        grafeo_boltr::serve(backend, addr, grafeo_boltr::BoltrOptions::default())
            .await
            .unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let mut session = boltr::client::BoltSession::connect(addr).await.unwrap();
    let started = std::time::Instant::now();
    // 100 million rows: minutes in a debug build without the timeout.
    let slow = "UNWIND range(1, 10000) AS a UNWIND range(1, 10000) AS b \
                WITH a, b WHERE (a * b) % 7 = 99 RETURN count(*)";
    match session.run(slow).await {
        Err(boltr::BoltError::Query { code, .. }) => {
            assert_eq!(code, "Neo.ClientError.Transaction.TransactionTimedOut");
        }
        other => panic!("expected a timeout, got {other:?}"),
    }
    session.reset().await.unwrap();
    let result = session.run("RETURN 1 AS one").await.unwrap();
    assert_eq!(result.records[0][0], boltr::types::BoltValue::Integer(1));
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(15),
        "the statement kept running: {elapsed:?}"
    );
    session.close().await.unwrap();
}

/// A validation over shapes with a nested path answers its report.
#[cfg(feature = "shacl")]
#[tokio::test]
async fn shacl_validation_takes_a_nested_path() {
    let base = spawn_server().await;
    let client = Client::new();
    // Only the whole path leads from <urn:n> to <urn:o>.
    let data = "<urn:n> <urn:q> <urn:m> . <urn:o> <urn:r> <urn:m> .";
    let shapes = "@prefix sh: <http://www.w3.org/ns/shacl#> . \
                  <urn:S> a sh:NodeShape ; sh:targetNode <urn:n> ; sh:property \
                  [ sh:path ( <urn:q> [ sh:inversePath <urn:r> ] ) ; sh:hasValue <urn:o> ] .";
    for (graph, document) in [("default", data), ("graph=urn:shapes", shapes)] {
        let put = client
            .put(format!("{base}/db/default/graph-store?{graph}"))
            .header("content-type", "text/turtle")
            .body(document)
            .send()
            .await
            .unwrap();
        assert!(put.status().is_success(), "{}", put.status());
    }

    let resp = client
        .post(format!("{base}/admin/default/validate/shacl"))
        .json(&json!({ "shapes_graph": "urn:shapes" }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let report: Value = resp.json().await.unwrap();
    assert_eq!(report["conforms"], true, "{report}");
}
