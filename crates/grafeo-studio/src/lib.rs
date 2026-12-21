//! Grafeo Studio — embedded web UI served from compiled-in static files.
//!
//! The `client/dist/` directory is embedded at compile time using `rust-embed`.
//! If the directory doesn't exist at build time (no UI built), endpoints
//! return 404 gracefully.
//!
//! Files go out compressed when the browser takes gzip, with an `etag` (a
//! hash of the file) and a `cache-control`: the hashed build output under
//! `assets/` is kept for a year, every other file (`index.html` above all,
//! which names the current assets) is checked with the server on each load.

use std::fmt::Write;

use axum::Router;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use rust_embed::Embed;
use tower_http::compression::CompressionLayer;

#[derive(Embed)]
#[folder = "../../client/dist/"]
#[prefix = ""]
struct UiAssets;

/// Creates a router that serves the embedded web UI.
pub fn router() -> Router {
    router_for::<UiAssets>()
}

/// The Studio's routes, serving the files of `E`.
fn router_for<E: Embed + Send + Sync + 'static>() -> Router {
    Router::new()
        .route("/", get(root_redirect))
        .route("/studio", get(studio_index::<E>))
        .route("/studio/", get(studio_index::<E>))
        .route("/studio/{*path}", get(studio_static::<E>))
        .layer(CompressionLayer::new())
}

async fn root_redirect() -> Redirect {
    Redirect::permanent("/studio/")
}

async fn studio_index<E: Embed>(request: HeaderMap) -> Response {
    serve_file::<E>("index.html", &request).unwrap_or_else(not_built)
}

async fn studio_static<E: Embed>(uri: Uri, request: HeaderMap) -> Response {
    let path = uri.path().trim_start_matches("/studio/");
    if let Some(file) = serve_file::<E>(path, &request) {
        return file;
    }
    // A name with an extension asks for a file, which is missing: index.html
    // in its place would reach a script or stylesheet tag as HTML. Client-side
    // routes never have one (a database name has no dot).
    if path
        .rsplit('/')
        .next()
        .is_some_and(|name| name.contains('.'))
    {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    }
    // SPA fallback: serve index.html for client-side routes
    serve_file::<E>("index.html", &request).unwrap_or_else(not_built)
}

fn not_built() -> Response {
    (StatusCode::NOT_FOUND, "UI not built").into_response()
}

/// No other site may frame a Studio page: framed, the Studio would run with
/// the browser's cached login while another page draws over it and steers the
/// clicks (a restore, a delete). The API's routes send the same refusal.
const FRAME_ANCESTORS: &str = "frame-ancestors 'none'";

/// Vite names every file under `assets/` by a hash of its content, so a file
/// never changes under its name; any other file may change with a new build.
fn cache_control(path: &str) -> &'static str {
    if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}

/// The file at `path` of `E`, or a 304 when the request's `If-None-Match`
/// names its `etag`. The `etag` is weak: the compression layer may send the
/// same file in another encoding.
fn serve_file<E: Embed>(path: &str, request: &HeaderMap) -> Option<Response> {
    let asset = E::get(path)?;
    let mut etag = String::from("W/\"");
    for byte in asset.metadata.sha256_hash() {
        write!(etag, "{byte:02x}").expect("writing to a String does not fail");
    }
    etag.push('"');
    let unchanged = request
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|tags| {
            tags.split(',').map(str::trim).any(|tag| {
                tag == "*" || tag.trim_start_matches("W/") == etag.trim_start_matches("W/")
            })
        });
    let mut response = if unchanged {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        (
            [(header::CONTENT_TYPE, mime.as_ref())],
            asset.data.into_owned(),
        )
            .into_response()
    };
    let headers = response.headers_mut();
    headers.insert(
        header::ETAG,
        HeaderValue::from_str(&etag).expect("a quoted hex digest is a valid header value"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control(path)),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(FRAME_ANCESTORS),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    Some(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    /// A built Studio in miniature: CI builds the server with an empty
    /// `client/dist`.
    #[derive(Embed)]
    #[folder = "fixtures/"]
    struct Fixtures;

    async fn fetch(path: &str, headers: &[(header::HeaderName, &str)]) -> Response {
        let mut req = Request::get(path);
        for (name, value) in headers {
            req = req.header(name, *value);
        }
        router_for::<Fixtures>()
            .oneshot(req.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    fn header_of<'a>(resp: &'a Response, name: &header::HeaderName) -> Option<&'a str> {
        resp.headers().get(name).and_then(|v| v.to_str().ok())
    }

    #[tokio::test]
    async fn hashed_assets_are_kept_and_index_html_is_checked() {
        let asset = fetch("/studio/assets/index-4f2a9c1e.js", &[]).await;
        assert_eq!(asset.status(), StatusCode::OK);
        assert_eq!(
            header_of(&asset, &header::CACHE_CONTROL),
            Some("public, max-age=31536000, immutable")
        );
        // index.html names the assets of the current build, whether asked
        // for by name, as the root or for a client-side route.
        for path in [
            "/studio/",
            "/studio/index.html",
            "/studio/databases/default",
        ] {
            let page = fetch(path, &[]).await;
            assert_eq!(page.status(), StatusCode::OK, "{path}");
            assert_eq!(
                header_of(&page, &header::CACHE_CONTROL),
                Some("no-cache"),
                "{path}"
            );
            assert_eq!(header_of(&page, &header::X_FRAME_OPTIONS), Some("DENY"));
        }
    }

    #[tokio::test]
    async fn a_missing_file_is_a_404_and_a_route_gets_the_page() {
        for path in [
            "/studio/nonexistent.js",
            "/studio/assets/index-00000000.css",
            "/studio/licenses/MISSING.txt",
        ] {
            let resp = fetch(path, &[]).await;
            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{path}");
            assert_ne!(
                header_of(&resp, &header::CONTENT_TYPE),
                Some("text/html"),
                "{path}"
            );
        }
        for path in ["/studio/databases/my-graph_2", "/studio/saved-queries"] {
            let resp = fetch(path, &[]).await;
            assert_eq!(resp.status(), StatusCode::OK, "{path}");
            assert_eq!(header_of(&resp, &header::CONTENT_TYPE), Some("text/html"));
        }
    }

    #[tokio::test]
    async fn an_unchanged_file_is_a_304_by_its_etag() {
        let first = fetch("/studio/assets/index-4f2a9c1e.js", &[]).await;
        let etag = header_of(&first, &header::ETAG).unwrap().to_string();
        assert!(etag.starts_with("W/\"") && etag.len() == 64 + 4, "{etag}");

        for tags in [etag.as_str(), &format!("W/\"other\", {etag}"), "*"] {
            let again = fetch(
                "/studio/assets/index-4f2a9c1e.js",
                &[(header::IF_NONE_MATCH, tags)],
            )
            .await;
            assert_eq!(again.status(), StatusCode::NOT_MODIFIED, "{tags}");
            assert_eq!(header_of(&again, &header::ETAG), Some(etag.as_str()));
            assert_eq!(
                header_of(&again, &header::CACHE_CONTROL),
                Some("public, max-age=31536000, immutable")
            );
        }

        // Another file's etag, or one of an older build, gets the file.
        let page = fetch("/studio/", &[(header::IF_NONE_MATCH, etag.as_str())]).await;
        assert_eq!(page.status(), StatusCode::OK);
        assert_ne!(header_of(&page, &header::ETAG), Some(etag.as_str()));
    }

    #[tokio::test]
    async fn files_go_out_compressed_when_the_browser_takes_gzip() {
        let plain = fetch("/studio/assets/index-4f2a9c1e.js", &[]).await;
        assert_eq!(header_of(&plain, &header::CONTENT_ENCODING), None);
        let gzip = fetch(
            "/studio/assets/index-4f2a9c1e.js",
            &[(header::ACCEPT_ENCODING, "gzip, deflate, br")],
        )
        .await;
        assert_eq!(gzip.status(), StatusCode::OK);
        assert_eq!(header_of(&gzip, &header::CONTENT_ENCODING), Some("gzip"));
        assert_eq!(
            header_of(&gzip, &header::ETAG),
            header_of(&plain, &header::ETAG)
        );
    }
}
