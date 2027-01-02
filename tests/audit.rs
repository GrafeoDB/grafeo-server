#![cfg(all(feature = "http", feature = "auth"))]
//! Audit log (#84): failed authentication is recorded with the source IP,
//! token and database lifecycle events name the actor, and write statements
//! are recorded only with `--audit-data-changes`. Events are JSON lines in
//! the audit log file; token plaintexts are never logged.

use std::net::SocketAddr;
use std::path::PathBuf;

use reqwest::{Client, StatusCode};
use serde_json::{Value, json};
use tokio::net::TcpListener;

const ROOT: &str = "root-token";

/// Boots a server with a token store (bootstrap token `ROOT`) and the audit
/// log written to a file. Returns the base URL, the audit log path and the
/// tempdir keeping both alive.
/// Boots a server with a token store (bootstrap token `ROOT`) and the audit
/// log written to a file. Returns the base URL, the audit log path, the
/// tempdir keeping both alive, and the state (to flush the audit writer).
async fn spawn_audit(
    data_changes: bool,
) -> (String, PathBuf, tempfile::TempDir, grafeo_server::AppState) {
    let dir = tempfile::tempdir().unwrap();
    let audit_path = dir.path().join("audit.log");
    let store =
        grafeo_service::token_store::TokenStore::load(dir.path().join("tokens.json")).unwrap();
    let provider = grafeo_service::auth::AuthProvider::with_token_store(
        Some(ROOT.to_string()),
        None,
        None,
        std::sync::Arc::new(store),
    )
    .unwrap();
    let service = grafeo_service::ServiceState::new_in_memory_with_auth_provider(300, provider)
        .with_audit(grafeo_service::audit::AuditConfig {
            log_file: Some(audit_path.clone()),
            data_changes,
            ..Default::default()
        })
        .unwrap();
    let state = grafeo_server::AppState::new(
        service,
        vec![],
        grafeo_service::types::EnabledFeatures::default(),
    );
    let app = grafeo_server::router(state.clone());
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
    (format!("http://{addr}"), audit_path, dir, state)
}

/// Reads the audit log file as parsed JSON lines, after flushing the writer
/// thread so every logged event is on disk.
fn audit_lines(path: &std::path::Path, state: &grafeo_server::AppState) -> Vec<Value> {
    state.audit().unwrap().flush();
    let content = std::fs::read_to_string(path).unwrap_or_default();
    content
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn bearer(client: &Client, base: &str, path: &str, token: &str) -> reqwest::RequestBuilder {
    client
        .get(format!("{base}{path}"))
        .header("Authorization", format!("Bearer {token}"))
}

#[tokio::test]
async fn auth_failure_is_logged_with_source_ip() {
    let (base, audit_path, _dir, state) = spawn_audit(false).await;
    let client = Client::new();

    let resp = bearer(&client, &base, "/db", "wrong-token")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    let lines = audit_lines(&audit_path, &state);
    let event = lines
        .iter()
        .find(|l| l["event"] == "auth_failure")
        .expect("an auth_failure event");
    assert_eq!(event["transport"], "http");
    assert_eq!(event["source_ip"], "127.0.0.1");
    assert!(event["detail"].as_str().unwrap().contains("GET /db"));
    assert!(event["ts"].as_str().unwrap().ends_with('Z'));
}

/// A failed Bolt LOGON is recorded with the source IP too, as over HTTP
/// (boltr 0.4 hands the validator the connection's peer address).
/// Serves the state's databases over Bolt too.
#[cfg(feature = "bolt")]
async fn spawn_bolt(state: &grafeo_server::AppState) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bolt_addr: SocketAddr = listener.local_addr().unwrap();
    drop(listener);
    let service = state.service().clone();
    let options = grafeo_boltr::BoltrOptions {
        auth_provider: service.auth().map(std::sync::Arc::clone),
        audit: service.audit().map(std::sync::Arc::clone),
        ..Default::default()
    };
    let backend = grafeo_boltr::GrafeoBackend::new(service).with_advertise_addr(bolt_addr);
    tokio::spawn(async move {
        grafeo_boltr::serve(backend, bolt_addr, options)
            .await
            .unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    bolt_addr
}

#[cfg(feature = "bolt")]
#[tokio::test]
async fn bolt_auth_failure_is_logged_with_source_ip() {
    let (_base, audit_path, _dir, state) = spawn_audit(false).await;

    let bolt_addr = spawn_bolt(&state).await;
    let refused = boltr::client::BoltSession::connect_basic(bolt_addr, "mallory", "guess").await;
    assert!(refused.is_err(), "wrong credentials are refused");

    // Exactly one event: boltr and the validator both seeing the refusal
    // must not audit it twice.
    let lines = audit_lines(&audit_path, &state);
    let events: Vec<&Value> = lines
        .iter()
        .filter(|l| l["event"] == "auth_failure" && l["transport"] == "bolt")
        .collect();
    assert_eq!(events.len(), 1, "one Bolt auth_failure event: {lines:?}");
    assert_eq!(events[0]["source_ip"], "127.0.0.1", "{}", events[0]);
    assert_eq!(events[0]["detail"], "invalid credentials");
}

#[tokio::test]
async fn access_denied_is_logged_with_actor() {
    let (base, audit_path, _dir, state) = spawn_audit(false).await;
    let client = Client::new();

    // A read-only token cannot create databases (#82): 403, audited.
    let store_resp = client
        .post(format!("{base}/admin/tokens"))
        .header("Authorization", format!("Bearer {ROOT}"))
        .json(&json!({"name": "ro", "scope": {"role": "read-only"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(store_resp.status(), StatusCode::OK);
    let ro_token = store_resp.json::<Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    let resp = client
        .post(format!("{base}/db"))
        .header("Authorization", format!("Bearer {ro_token}"))
        .json(&json!({"name": "nope"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let lines = audit_lines(&audit_path, &state);
    let event = lines
        .iter()
        .find(|l| l["event"] == "access_denied")
        .expect("an access_denied event");
    assert_eq!(event["actor"], "ro");
    assert_eq!(event["transport"], "http");
    assert_eq!(event["source_ip"], "127.0.0.1");
}

#[tokio::test]
async fn token_lifecycle_is_logged_without_the_plaintext() {
    let (base, audit_path, _dir, state) = spawn_audit(false).await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/admin/tokens"))
        .header("Authorization", format!("Bearer {ROOT}"))
        .json(&json!({"name": "ci", "scope": {"role": "read-write"}}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.json::<Value>().await.unwrap();
    let id = body["id"].as_str().unwrap().to_string();
    let plaintext = body["token"].as_str().unwrap().to_string();

    let resp = client
        .delete(format!("{base}/admin/tokens/{id}"))
        .header("Authorization", format!("Bearer {ROOT}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let lines = audit_lines(&audit_path, &state);
    let created = lines
        .iter()
        .find(|l| l["event"] == "token_created")
        .expect("a token_created event");
    assert!(created["detail"].as_str().unwrap().contains("ci"));
    let revoked = lines
        .iter()
        .find(|l| l["event"] == "token_revoked")
        .expect("a token_revoked event");
    assert!(revoked["detail"].as_str().unwrap().contains(&id));

    let raw = std::fs::read_to_string(&audit_path).unwrap();
    assert!(
        !raw.contains(&plaintext),
        "the plaintext token is never logged"
    );
}

#[tokio::test]
async fn database_lifecycle_is_logged() {
    let (base, audit_path, _dir, state) = spawn_audit(false).await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/db"))
        .header("Authorization", format!("Bearer {ROOT}"))
        .json(&json!({"name": "auditdb"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = client
        .delete(format!("{base}/db/auditdb"))
        .header("Authorization", format!("Bearer {ROOT}"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let lines = audit_lines(&audit_path, &state);
    let created = lines
        .iter()
        .find(|l| l["event"] == "database_created")
        .expect("a database_created event");
    assert_eq!(created["database"], "auditdb");
    assert!(created["actor"].is_string());
    assert!(
        lines
            .iter()
            .any(|l| l["event"] == "database_deleted" && l["database"] == "auditdb")
    );
}

#[tokio::test]
async fn data_changes_are_logged_only_when_enabled() {
    let (base, audit_path, _dir, state) = spawn_audit(true).await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/query"))
        .header("Authorization", format!("Bearer {ROOT}"))
        .json(&json!({"query": "INSERT (:Person {name: 'Audit'})"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let lines = audit_lines(&audit_path, &state);
    let event = lines
        .iter()
        .find(|l| l["event"] == "data_change")
        .expect("a data_change event");
    assert_eq!(event["database"], "default");
    assert_eq!(event["transport"], "http");
    assert!(event["detail"].as_str().unwrap().contains("INSERT"));

    // With data changes off, a write is not audited.
    let (base2, audit_path2, _dir2, state2) = spawn_audit(false).await;
    let resp = client
        .post(format!("{base2}/query"))
        .header("Authorization", format!("Bearer {ROOT}"))
        .json(&json!({"query": "INSERT (:Person {name: 'Quiet'})"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        !audit_lines(&audit_path2, &state2)
            .iter()
            .any(|l| l["event"] == "data_change")
    );
}

#[tokio::test]
async fn batch_writes_are_audited_one_line_per_statement() {
    let (base, audit_path, _dir, state) = spawn_audit(true).await;
    let client = Client::new();

    let resp = client
        .post(format!("{base}/batch"))
        .header("Authorization", format!("Bearer {ROOT}"))
        .json(&json!({"queries": [
            {"query": "INSERT (:Person {name: 'A'})"},
            {"query": "MATCH (n) RETURN n LIMIT 1"},
            {"query": "INSERT (:Person {name: 'B'})"}
        ]}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::OK,
        "{}",
        resp.text().await.unwrap()
    );

    let lines = audit_lines(&audit_path, &state);
    let changes: Vec<&Value> = lines
        .iter()
        .filter(|l| l["event"] == "data_change")
        .collect();
    assert_eq!(
        changes.len(),
        2,
        "one data_change per updating statement: {lines:?}"
    );
    assert!(changes[0]["detail"].as_str().unwrap().contains("'A'"));
    assert!(changes[1]["detail"].as_str().unwrap().contains("'B'"));
    assert!(
        changes
            .iter()
            .all(|c| c["database"] == "default" && c["transport"] == "http")
    );
}

#[tokio::test]
async fn transaction_writes_are_audited_at_commit_not_at_rollback() {
    let (base, audit_path, _dir, state) = spawn_audit(true).await;
    let client = Client::new();
    let auth = format!("Bearer {ROOT}");

    // A rolled-back transaction logs nothing.
    let resp = client
        .post(format!("{base}/tx/begin"))
        .header("Authorization", &auth)
        .send()
        .await
        .unwrap();
    let sid = resp.json::<Value>().await.unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let resp = client
        .post(format!("{base}/tx/query"))
        .header("Authorization", &auth)
        .header("X-Session-Id", &sid)
        .json(&json!({"query": "INSERT (:Person {name: 'RolledBack'})"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let resp = client
        .post(format!("{base}/tx/rollback"))
        .header("Authorization", &auth)
        .header("X-Session-Id", &sid)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let lines = audit_lines(&audit_path, &state);
    assert!(
        !lines.iter().any(|l| l["event"] == "data_change"),
        "a rolled-back write must not be audited: {lines:?}"
    );

    // A committed transaction logs its writes at commit time.
    let resp = client
        .post(format!("{base}/tx/begin"))
        .header("Authorization", &auth)
        .send()
        .await
        .unwrap();
    let sid = resp.json::<Value>().await.unwrap()["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let resp = client
        .post(format!("{base}/tx/query"))
        .header("Authorization", &auth)
        .header("X-Session-Id", &sid)
        .json(&json!({"query": "INSERT (:Person {name: 'Committed'})"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    // Nothing logged yet: the statement ran, the commit has not.
    let lines = audit_lines(&audit_path, &state);
    assert!(
        !lines.iter().any(|l| l["event"] == "data_change"),
        "a write is audited at commit, not when it runs: {lines:?}"
    );
    let resp = client
        .post(format!("{base}/tx/commit"))
        .header("Authorization", &auth)
        .header("X-Session-Id", &sid)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let lines = audit_lines(&audit_path, &state);
    let changes: Vec<&Value> = lines
        .iter()
        .filter(|l| l["event"] == "data_change")
        .collect();
    assert_eq!(
        changes.len(),
        1,
        "the committed write is logged once: {lines:?}"
    );
    assert!(changes[0]["detail"].as_str().unwrap().contains("Committed"));
}

/// The details of the `data_change` events so far.
#[cfg(feature = "sparql")]
fn changes(path: &std::path::Path, state: &grafeo_server::AppState) -> Vec<String> {
    audit_lines(path, state)
        .iter()
        .filter(|l| l["event"] == "data_change")
        .map(|l| l["detail"].as_str().unwrap().to_string())
        .collect()
}

/// The engine counts no triples, so an update is known by its language and its empty result.
#[cfg(feature = "sparql")]
#[tokio::test]
async fn sparql_updates_are_audited_and_queries_are_not() {
    let (base, audit_path, _dir, state) = spawn_audit(true).await;
    let client = Client::new();
    let post = |path: &str, session: Option<&str>, body: Value| {
        let mut request = client
            .post(format!("{base}{path}"))
            .bearer_auth(ROOT)
            .json(&body);
        if let Some(id) = session {
            request = request.header("X-Session-Id", id);
        }
        async move {
            let response = request.send().await.unwrap();
            let status = response.status();
            let text = response.text().await.unwrap();
            assert_eq!(status, StatusCode::OK, "{text}");
            serde_json::from_str::<Value>(&text).unwrap_or_default()
        }
    };
    let insert = |name: &str| format!("INSERT DATA {{ <urn:{name}> <urn:knows> <urn:mia> }}");

    post("/sparql", None, json!({"query": insert("alix")})).await;
    for query in [
        "SELECT ?s WHERE { ?s <urn:knows> ?o }",
        "SELECT ?s WHERE { ?s <urn:hates> ?o }",
        "ASK { ?s <urn:hates> ?o }",
        "CONSTRUCT { ?s <urn:hates> ?o } WHERE { ?s <urn:hates> ?o }",
    ] {
        post("/sparql", None, json!({"query": query})).await;
    }
    let logged = changes(&audit_path, &state);
    assert_eq!(logged.len(), 1, "only the update: {logged:?}");
    assert!(logged[0].contains("urn:alix"), "{logged:?}");
    assert!(
        logged[0].ends_with("| RDF: triples are not counted"),
        "{logged:?}"
    );

    post(
        "/batch",
        None,
        json!({"queries": [
            {"query": "MATCH (n) RETURN n"},
            {"query": insert("gus"), "language": "sparql"},
        ]}),
    )
    .await;
    let logged = changes(&audit_path, &state);
    assert_eq!(logged.len(), 2, "{logged:?}");
    assert!(logged[1].contains("urn:gus"), "{logged:?}");

    for (end, name, expected) in [("rollback", "vincent", 2), ("commit", "jules", 3)] {
        let begun = post("/tx/begin", None, json!({})).await;
        let session = begun["session_id"].as_str().unwrap();
        let update = json!({"query": insert(name), "language": "sparql"});
        post("/tx/query", Some(session), update).await;
        post(&format!("/tx/{end}"), Some(session), json!({})).await;
        let logged = changes(&audit_path, &state);
        assert_eq!(logged.len(), expected, "after the {end}: {logged:?}");
    }
}

#[cfg(all(feature = "bolt", feature = "sparql"))]
#[tokio::test]
async fn sparql_updates_over_bolt_are_audited() {
    use boltr::types::{BoltDict, BoltValue};

    let (_base, audit_path, _dir, state) = spawn_audit(true).await;
    let bolt_addr = spawn_bolt(&state).await;
    let mut connection = boltr::client::BoltConnection::connect(bolt_addr)
        .await
        .unwrap();
    connection.hello(BoltDict::new()).await.unwrap();
    connection.logon("bearer", None, Some(ROOT)).await.unwrap();
    for statement in [
        "SELECT ?s WHERE { ?s ?p ?o }",
        "INSERT DATA { <urn:alix> <urn:knows> <urn:mia> }",
    ] {
        let sparql = BoltDict::from([("language".into(), BoltValue::String("sparql".into()))]);
        connection
            .run(statement, std::collections::HashMap::new(), sparql)
            .await
            .unwrap();
        connection.pull_all().await.unwrap();
    }
    let logged = changes(&audit_path, &state);
    assert_eq!(logged.len(), 1, "only the update: {logged:?}");
    assert!(logged[0].contains("urn:alix"), "{logged:?}");
}

#[cfg(feature = "sparql")]
#[tokio::test]
async fn graph_store_writes_are_audited() {
    let (base, audit_path, _dir, state) = spawn_audit(true).await;
    let client = Client::new();
    let send = |method: reqwest::Method, body: &'static str| {
        client
            .request(
                method,
                format!("{base}/db/default/graph-store?graph=urn:team"),
            )
            .bearer_auth(ROOT)
            .header("Content-Type", "application/n-triples")
            .body(body)
            .send()
    };

    let put = send(reqwest::Method::PUT, "<urn:alix> <urn:knows> <urn:mia> .").await;
    assert!(put.unwrap().status().is_success());
    let logged = changes(&audit_path, &state);
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(
        logged[0].contains("document of 1 triples into <urn:team>"),
        "{logged:?}"
    );

    let refused = send(reqwest::Method::PUT, "<urn:alix> nonsense").await;
    assert_eq!(refused.unwrap().status(), StatusCode::BAD_REQUEST);
    assert_eq!(changes(&audit_path, &state).len(), 1, "a refused write");

    let deleted = send(reqwest::Method::DELETE, "").await;
    assert!(deleted.unwrap().status().is_success());
    let logged = changes(&audit_path, &state);
    assert_eq!(logged.len(), 2, "{logged:?}");
    assert!(logged[1].contains("urn:team"), "{logged:?}");
}
