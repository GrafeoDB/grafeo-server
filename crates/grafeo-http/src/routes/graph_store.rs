//! W3C SPARQL 1.1 Graph Store HTTP Protocol.
//!
//! Implements [Graph Store Protocol](https://www.w3.org/TR/sparql11-http-rdf-update/)
//! for RESTful CRUD on RDF named graphs.
//!
//! Reads, drops and creates run as their SPARQL equivalents. The document of
//! a `PUT` or `POST` is read by the library's RDF parser, and its triples are
//! written in the same transaction as the drop or the create.
//!
//! Endpoints: `GET/PUT/POST/DELETE/HEAD /db/{name}/graph-store`
//!
//! Graph identification via query parameters:
//! - `?default` targets the default graph
//! - `?graph=<iri>` targets a named graph

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};

use grafeo_service::query::{QueryService, is_legal_iri};

use crate::error::ApiError;
use crate::middleware::auth_context::AuthContext;
use crate::state::AppState;

// ---------------------------------------------------------------------------
// Query parameters
// ---------------------------------------------------------------------------

/// Graph identification parameters.
#[derive(serde::Deserialize, Default)]
pub struct GraphStoreParams {
    /// If present (any value or empty), targets the default graph.
    pub default: Option<String>,
    /// IRI of a named graph.
    pub graph: Option<String>,
}

enum GraphTarget {
    Default,
    Named(String),
}

fn resolve_target(params: &GraphStoreParams) -> Result<GraphTarget, ApiError> {
    if params.default.is_some() {
        Ok(GraphTarget::Default)
    } else if let Some(ref iri) = params.graph {
        if iri.is_empty() {
            return Err(ApiError::bad_request("?graph= parameter must not be empty"));
        }
        // The IRI goes into the statement between angle brackets, where
        // another character could end it and add statement text.
        if !is_legal_iri(iri) {
            return Err(ApiError::bad_request(
                r#"?graph= must be an IRI without spaces or any of <>"{}|^`\"#,
            ));
        }
        Ok(GraphTarget::Named(iri.clone()))
    } else {
        Err(ApiError::bad_request(
            "must specify ?default or ?graph=<iri>",
        ))
    }
}

// ---------------------------------------------------------------------------
// Content negotiation
// ---------------------------------------------------------------------------

const CT_TURTLE: &str = "text/turtle";
const CT_NTRIPLES: &str = "application/n-triples";

// ---------------------------------------------------------------------------
// GET /db/{name}/graph-store
// ---------------------------------------------------------------------------

/// Retrieve graph content as N-Triples.
///
/// Uses `CONSTRUCT { ?s ?p ?o } WHERE { ... }` under the hood.
pub async fn graph_store_get(
    State(state): State<AppState>,
    Path(db_name): Path<String>,
    Query(params): Query<GraphStoreParams>,
    auth: AuthContext,
    _headers: HeaderMap,
) -> Result<Response, ApiError> {
    auth.check_db_access(&db_name)?;
    let target = resolve_target(&params)?;

    let sparql = match target {
        GraphTarget::Default => "CONSTRUCT { ?s ?p ?o } WHERE { ?s ?p ?o }".to_string(),
        GraphTarget::Named(ref iri) => {
            format!("CONSTRUCT {{ ?s ?p ?o }} WHERE {{ GRAPH <{iri}> {{ ?s ?p ?o }} }}")
        }
    };

    let timeout = state.effective_timeout(None);
    let identity = auth.identity();

    let result = QueryService::execute_with_audit(
        state.databases(),
        state.metrics(),
        &db_name,
        &sparql,
        Some("sparql"),
        None,
        timeout,
        grafeo_service::remote::RemotePolicy {
            // A read: never a write, whoever makes the browser send it.
            read_only: true,
            ..state.service().remote_policy()
        },
        Some(identity),
        state.audit_ref("http", auth.actor()),
    )
    .await?;

    // CONSTRUCT results come back as rows with columns [subject, predicate, object].
    // Serialize as N-Triples.
    let mut body = String::new();
    for row in result.rows() {
        if row.len() >= 3 {
            let s = value_to_nt_term(&row[0]);
            let p = value_to_nt_term(&row[1]);
            let o = value_to_nt_term(&row[2]);
            use std::fmt::Write;
            let _ = writeln!(body, "{s} {p} {o} .");
        }
    }

    // Return as N-Triples (most interoperable, no prefix management needed).
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header("content-type", CT_NTRIPLES)
        .body(axum::body::Body::from(body))
        .expect("valid response"))
}

// ---------------------------------------------------------------------------
// HEAD /db/{name}/graph-store
// ---------------------------------------------------------------------------

/// Check if a graph exists (no body).
pub async fn graph_store_head(
    State(state): State<AppState>,
    Path(db_name): Path<String>,
    Query(params): Query<GraphStoreParams>,
    auth: AuthContext,
) -> Result<Response, ApiError> {
    auth.check_db_access(&db_name)?;
    let target = resolve_target(&params)?;

    let sparql = match target {
        GraphTarget::Default => "ASK { ?s ?p ?o }".to_string(),
        GraphTarget::Named(ref iri) => {
            format!("ASK {{ GRAPH <{iri}> {{ ?s ?p ?o }} }}")
        }
    };

    let timeout = state.effective_timeout(None);
    let identity = auth.identity();

    // If the query succeeds, the graph exists (or is the default graph).
    let result = QueryService::execute_with_audit(
        state.databases(),
        state.metrics(),
        &db_name,
        &sparql,
        Some("sparql"),
        None,
        timeout,
        grafeo_service::remote::RemotePolicy {
            // A read: never a write, whoever makes the browser send it.
            read_only: true,
            ..state.service().remote_policy()
        },
        Some(identity),
        state.audit_ref("http", auth.actor()),
    )
    .await?;

    // For default graph, always 200. For named, check if ASK returned true.
    match target {
        GraphTarget::Default => Ok(StatusCode::OK.into_response()),
        GraphTarget::Named(_) => {
            // ASK returns a single boolean row. If true, graph has data.
            let has_data = result
                .rows()
                .first()
                .and_then(|row| row.first())
                .and_then(|v| {
                    if let grafeo_common::Value::Bool(b) = *v {
                        Some(b)
                    } else {
                        None
                    }
                })
                .unwrap_or(false);

            if has_data {
                Ok(StatusCode::OK.into_response())
            } else {
                Ok(StatusCode::NOT_FOUND.into_response())
            }
        }
    }
}

// ---------------------------------------------------------------------------
// PUT /db/{name}/graph-store
// ---------------------------------------------------------------------------

/// Replace graph content with the document, in one transaction: a document
/// with an error leaves the graph as it was.
pub async fn graph_store_put(
    State(state): State<AppState>,
    Path(db_name): Path<String>,
    Query(params): Query<GraphStoreParams>,
    auth: AuthContext,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth.check_db_access(&db_name)?;
    let target = resolve_target(&params)?;
    let drop = match &target {
        GraphTarget::Default => "DROP SILENT DEFAULT".to_string(),
        GraphTarget::Named(iri) => format!("DROP SILENT GRAPH <{iri}>"),
    };
    write_document(&state, &db_name, &auth, Some(drop), target, &headers, &body).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

// ---------------------------------------------------------------------------
// POST /db/{name}/graph-store
// ---------------------------------------------------------------------------

/// Merge triples into a graph.
///
/// Without `?default` or `?graph=`, creates a new named graph and returns
/// `201 Created` with a `Location` header.
pub async fn graph_store_post(
    State(state): State<AppState>,
    Path(db_name): Path<String>,
    Query(params): Query<GraphStoreParams>,
    auth: AuthContext,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    auth.check_db_access(&db_name)?;

    // No target params: create a new named graph.
    if params.default.is_none() && params.graph.is_none() {
        let iri = format!("urn:grafeo:graph:{}", uuid::Uuid::new_v4());
        let create = format!("CREATE GRAPH <{iri}>");
        let target = GraphTarget::Named(iri.clone());
        write_document(
            &state,
            &db_name,
            &auth,
            Some(create),
            target,
            &headers,
            &body,
        )
        .await?;
        return Ok(Response::builder()
            .status(StatusCode::CREATED)
            .header("location", format!("/db/{db_name}/graph-store?graph={iri}"))
            .body(axum::body::Body::empty())
            .expect("valid response"));
    }

    let target = resolve_target(&params)?;
    write_document(&state, &db_name, &auth, None, target, &headers, &body).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Runs `first` (a SPARQL update) and writes the request's document into
/// `target`, as one transaction.
async fn write_document(
    state: &AppState,
    db_name: &str,
    auth: &AuthContext,
    first: Option<String>,
    target: GraphTarget,
    headers: &HeaderMap,
    body: &Bytes,
) -> Result<(), ApiError> {
    check_content_type(headers, body)?;
    let text = std::str::from_utf8(body)
        .map_err(|_| ApiError::bad_request("request body is not valid UTF-8"))?;
    let graph = match target {
        GraphTarget::Default => None,
        GraphTarget::Named(iri) => Some(iri),
    };
    QueryService::write_graph(
        state.databases(),
        state.metrics(),
        db_name,
        first,
        graph,
        text.to_string(),
        state.effective_timeout(None),
        state.service().remote_policy(),
        Some(auth.identity()),
        state.audit_ref("http", auth.actor()),
    )
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// DELETE /db/{name}/graph-store
// ---------------------------------------------------------------------------

/// Drop or clear a graph.
pub async fn graph_store_delete(
    State(state): State<AppState>,
    Path(db_name): Path<String>,
    Query(params): Query<GraphStoreParams>,
    auth: AuthContext,
) -> Result<Response, ApiError> {
    auth.check_db_access(&db_name)?;
    let target = resolve_target(&params)?;

    let sparql = match target {
        GraphTarget::Default => "DROP DEFAULT".to_string(),
        GraphTarget::Named(ref iri) => format!("DROP GRAPH <{iri}>"),
    };

    let timeout = state.effective_timeout(None);
    let identity = auth.identity();

    let result = QueryService::execute_with_audit(
        state.databases(),
        state.metrics(),
        &db_name,
        &sparql,
        Some("sparql"),
        None,
        timeout,
        state.service().remote_policy(),
        Some(identity),
        state.audit_ref("http", auth.actor()),
    )
    .await;

    match result {
        Ok(_) => Ok(StatusCode::NO_CONTENT.into_response()),
        Err(e) => {
            // If the graph didn't exist, return 404.
            let msg = e.to_string();
            if msg.contains("not found") || msg.contains("does not exist") {
                Ok(StatusCode::NOT_FOUND.into_response())
            } else {
                Err(ApiError::from(e))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Body parsing
// ---------------------------------------------------------------------------

/// Refuses a document whose `Content-Type` is neither N-Triples nor Turtle. One
/// without a type is read as N-Triples.
fn check_content_type(headers: &HeaderMap, body: &Bytes) -> Result<(), ApiError> {
    let content_type = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or(CT_NTRIPLES);
    match content_type.split(';').next().unwrap_or_default().trim() {
        _ if body.is_empty() => Ok(()),
        CT_NTRIPLES | CT_TURTLE => Ok(()),
        other => Err(ApiError::bad_request(format!(
            "unsupported Content-Type: {other}. \
             Expected application/n-triples or text/turtle"
        ))),
    }
}

/// Returns `true` if the string looks like an absolute IRI (has a scheme
/// followed by `:`).  Covers common schemes such as `http`, `https`, `urn`,
/// `ftp`, `mailto`, `file`, `doi`, `geo`, etc.
fn is_iri(s: &str) -> bool {
    // An absolute IRI starts with a scheme: one or more ASCII letters,
    // optionally followed by digits/`+`/`-`/`.`, then `:`.
    match s.find(':') {
        Some(pos) if pos > 0 => s[..pos].bytes().enumerate().all(|(i, b)| {
            b.is_ascii_alphabetic()
                || (i > 0 && (b.is_ascii_digit() || b == b'+' || b == b'-' || b == b'.'))
        }),
        _ => false,
    }
}

/// Converts a Grafeo `Value` to an N-Triples term string.
#[allow(clippy::match_same_arms)]
pub(crate) fn value_to_nt_term(value: &grafeo_common::Value) -> String {
    use grafeo_common::Value;
    match value {
        Value::String(s) => {
            let s_str = s.to_string();
            if is_iri(&s_str) {
                format!("<{s_str}>")
            } else if s_str.starts_with("_:") {
                s_str
            } else {
                // Escape the string for N-Triples.
                let escaped = s_str
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('\n', "\\n")
                    .replace('\r', "\\r")
                    .replace('\t', "\\t");
                format!("\"{escaped}\"")
            }
        }
        Value::Int64(i) => {
            format!("\"{i}\"^^<http://www.w3.org/2001/XMLSchema#integer>")
        }
        Value::Float64(f) => {
            format!("\"{f}\"^^<http://www.w3.org/2001/XMLSchema#double>")
        }
        Value::Bool(b) => {
            format!("\"{b}\"^^<http://www.w3.org/2001/XMLSchema#boolean>")
        }
        Value::RdfTerm(term) => term.to_ntriples(),
        _ => {
            let s = format!("{value:?}");
            let escaped = s.replace('"', "\\\"");
            format!("\"{escaped}\"")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    use crate::AppState;

    fn app() -> axum::Router {
        let state = AppState::new_in_memory(300);
        crate::test_router(state)
    }

    /// SPARQL may not be enabled in per-crate tests; accept both 200-level and
    /// 400 (feature-disabled) as valid HTTP-layer results.
    fn is_ok_or_sparql_disabled(status: StatusCode) -> bool {
        status.is_success()
            || status == StatusCode::NO_CONTENT
            || status == StatusCode::CREATED
            || status == StatusCode::BAD_REQUEST
    }

    // -----------------------------------------------------------------------
    // resolve_target — parameter validation (pure HTTP layer)
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn missing_graph_params_returns_400() {
        let resp = app()
            .oneshot(
                Request::get("/db/default/graph-store")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn empty_graph_iri_returns_400() {
        let resp = app()
            .oneshot(
                Request::get("/db/default/graph-store?graph=")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    // -----------------------------------------------------------------------
    // GET /db/{name}/graph-store
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn get_default_graph() {
        let resp = app()
            .oneshot(
                Request::get("/db/default/graph-store?default")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(
            is_ok_or_sparql_disabled(resp.status()),
            "unexpected: {}",
            resp.status()
        );
        if resp.status() == StatusCode::OK {
            let ct = resp
                .headers()
                .get("content-type")
                .unwrap()
                .to_str()
                .unwrap();
            assert!(ct.contains("n-triples"), "ct: {ct}");
        }
    }

    #[tokio::test]
    async fn get_named_graph() {
        let resp = app()
            .oneshot(
                Request::get("/db/default/graph-store?graph=http://example.org/g1")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(is_ok_or_sparql_disabled(resp.status()));
    }

    #[tokio::test]
    async fn get_nonexistent_database() {
        let resp = app()
            .oneshot(
                Request::get("/db/nonexistent/graph-store?default")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(resp.status() == StatusCode::NOT_FOUND || resp.status() == StatusCode::BAD_REQUEST);
    }

    // -----------------------------------------------------------------------
    // HEAD /db/{name}/graph-store
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn head_default_graph() {
        let resp = app()
            .oneshot(
                Request::head("/db/default/graph-store?default")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(is_ok_or_sparql_disabled(resp.status()));
    }

    #[tokio::test]
    async fn head_missing_params() {
        let resp = app()
            .oneshot(
                Request::head("/db/default/graph-store")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    // -----------------------------------------------------------------------
    // PUT /db/{name}/graph-store
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn put_default_graph_empty_body() {
        let resp = app()
            .oneshot(
                Request::put("/db/default/graph-store?default")
                    .header("content-type", "application/n-triples")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(is_ok_or_sparql_disabled(resp.status()));
    }

    #[tokio::test]
    async fn put_missing_params() {
        let resp = app()
            .oneshot(
                Request::put("/db/default/graph-store")
                    .header("content-type", "application/n-triples")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn put_unsupported_content_type() {
        let resp = app()
            .oneshot(
                Request::put("/db/default/graph-store?default")
                    .header("content-type", "application/rdf+xml")
                    .body(Body::from("<rdf:RDF/>"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    // -----------------------------------------------------------------------
    // POST /db/{name}/graph-store
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn post_creates_new_graph_without_params() {
        let resp = app()
            .oneshot(
                Request::post("/db/default/graph-store")
                    .header("content-type", "application/n-triples")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        // Without ?default or ?graph=, POST creates a new graph (201) or
        // 400 if sparql is disabled.
        assert!(
            resp.status() == StatusCode::CREATED || resp.status() == StatusCode::BAD_REQUEST,
            "unexpected: {}",
            resp.status()
        );
        if resp.status() == StatusCode::CREATED {
            assert!(resp.headers().contains_key("location"));
        }
    }

    #[tokio::test]
    async fn post_merge_into_default_graph() {
        let resp = app()
            .oneshot(
                Request::post("/db/default/graph-store?default")
                    .header("content-type", "application/n-triples")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(is_ok_or_sparql_disabled(resp.status()));
    }

    // -----------------------------------------------------------------------
    // DELETE /db/{name}/graph-store
    // -----------------------------------------------------------------------

    #[tokio::test]
    async fn delete_missing_params() {
        let resp = app()
            .oneshot(
                Request::delete("/db/default/graph-store")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn delete_default_graph() {
        let resp = app()
            .oneshot(
                Request::delete("/db/default/graph-store?default")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(is_ok_or_sparql_disabled(resp.status()));
    }

    // -----------------------------------------------------------------------
    // value_to_nt_term (pure function tests)
    // -----------------------------------------------------------------------

    #[test]
    fn nt_term_iri() {
        let v = grafeo_common::Value::String("http://example.org/s".into());
        assert_eq!(value_to_nt_term(&v), "<http://example.org/s>");
    }

    #[test]
    fn nt_term_blank_node() {
        let v = grafeo_common::Value::String("_:b0".into());
        assert_eq!(value_to_nt_term(&v), "_:b0");
    }

    #[test]
    fn nt_term_plain_string() {
        let v = grafeo_common::Value::String("hello world".into());
        assert_eq!(value_to_nt_term(&v), "\"hello world\"");
    }

    #[test]
    fn nt_term_string_with_quotes() {
        let v = grafeo_common::Value::String("say \"hi\"".into());
        assert_eq!(value_to_nt_term(&v), "\"say \\\"hi\\\"\"");
    }

    #[test]
    fn nt_term_integer() {
        let v = grafeo_common::Value::Int64(42);
        assert_eq!(
            value_to_nt_term(&v),
            "\"42\"^^<http://www.w3.org/2001/XMLSchema#integer>"
        );
    }

    #[test]
    fn nt_term_float() {
        let v = grafeo_common::Value::Float64(1.5);
        assert_eq!(
            value_to_nt_term(&v),
            "\"1.5\"^^<http://www.w3.org/2001/XMLSchema#double>"
        );
    }

    #[test]
    fn nt_term_boolean() {
        let v = grafeo_common::Value::Bool(true);
        assert_eq!(
            value_to_nt_term(&v),
            "\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>"
        );
    }
}
