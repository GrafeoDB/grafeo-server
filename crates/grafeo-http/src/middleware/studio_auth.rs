//! Studio auth response augmentation.
//!
//! Adds `WWW-Authenticate: Basic realm="Grafeo Studio"` to 401 responses
//! on Studio routes so browsers show a native credential prompt instead
//! of the JSON error body that `auth_middleware` returns for API routes.
//!
//! Layered on the Studio router in `main.rs` outside `auth_middleware` so
//! it sees the 401 response and can mutate headers before the client receives
//! it.

use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;

/// The Studio's Basic challenge. The API's 401 for a same-origin browser
/// request carries the same realm (`auth_middleware`), so a browser that
/// logged in on a Studio page reuses that login for the Studio's API calls.
pub const STUDIO_CHALLENGE: &str = r#"Basic realm="Grafeo Studio", charset="UTF-8""#;

/// Adds the Studio's challenge to a Studio page's 401, on a host name the
/// server answers on only: a DNS-rebinding page under its own name gets no
/// login prompt (see `auth_middleware`).
pub async fn studio_www_authenticate(
    State(state): State<crate::state::AppState>,
    req: Request,
    next: Next,
) -> Response {
    let answered = super::cross_site::request_host_is_answered(&req, state.trusted_hosts());
    let mut response = next.run(req).await;
    if answered
        && response.status() == StatusCode::UNAUTHORIZED
        && !response.headers().contains_key(header::WWW_AUTHENTICATE)
    {
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static(STUDIO_CHALLENGE),
        );
    }
    response
}

/// Wraps a router with the auth middleware and the Studio-specific
/// WWW-Authenticate response wrapper. Used by `main.rs` to gate Studio
/// behind the same auth layer as the API routes, while keeping browser
/// credential prompts working on 401s.
///
/// When auth is not configured at runtime, `auth_middleware` is a
/// pass-through, so this function is safe to call unconditionally
/// whenever the `auth` feature is compiled in.
///
/// The Basic challenge is added only where a Basic login can succeed: a
/// token-only server refuses the Studio with a plain 401, since a browser
/// prompt for a user name and password could never get through.
pub fn wrap_with_auth(router: axum::Router, state: crate::state::AppState) -> axum::Router {
    let basic = state.auth().is_some_and(|auth| auth.basic_enabled());
    let router = router.layer(axum::middleware::from_fn_with_state(
        state.clone(),
        crate::middleware::auth::auth_middleware,
    ));
    if basic {
        router.layer(axum::middleware::from_fn_with_state(
            state,
            studio_www_authenticate,
        ))
    } else {
        router
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use tower::ServiceExt;

    async fn unauthorized() -> Response {
        StatusCode::UNAUTHORIZED.into_response()
    }

    async fn ok() -> Response {
        StatusCode::OK.into_response()
    }

    async fn unauthorized_with_header() -> Response {
        let mut resp = StatusCode::UNAUTHORIZED.into_response();
        resp.headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        resp
    }

    #[tokio::test]
    async fn adds_header_on_401() {
        let app = Router::new().route("/", get(unauthorized)).layer(
            axum::middleware::from_fn_with_state(
                crate::state::AppState::new_in_memory(300),
                studio_www_authenticate,
            ),
        );

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header(header::HOST, "localhost:7474")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            resp.headers().get(header::WWW_AUTHENTICATE).unwrap(),
            r#"Basic realm="Grafeo Studio", charset="UTF-8""#
        );

        // A request that names no host (HTTP/1.0 without `Host`) gets no
        // prompt: its name can't be checked.
        let resp = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert!(resp.headers().get(header::WWW_AUTHENTICATE).is_none());
    }

    #[tokio::test]
    async fn leaves_200_untouched() {
        let app = Router::new()
            .route("/", get(ok))
            .layer(axum::middleware::from_fn_with_state(
                crate::state::AppState::new_in_memory(300),
                studio_www_authenticate,
            ));

        let resp = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get(header::WWW_AUTHENTICATE).is_none());
    }

    #[tokio::test]
    async fn preserves_existing_header() {
        let app = Router::new()
            .route("/", get(unauthorized_with_header))
            .layer(axum::middleware::from_fn_with_state(
                crate::state::AppState::new_in_memory(300),
                studio_www_authenticate,
            ));

        let resp = app
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            resp.headers().get(header::WWW_AUTHENTICATE).unwrap(),
            "Bearer"
        );
    }
}
