// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Let's Encrypt HTTP-01 challenge endpoint. When `[tls] acme_webroot` is set, edge-http
//! serves `/.well-known/acme-challenge/<token>` from that directory on the plain HTTP listener,
//! so `certbot --webroot` can issue and renew the certificate with zero downtime.

use std::path::PathBuf;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::http::header;
use axum::response::Response;
use axum::routing::get;

/// A router serving the ACME HTTP-01 challenge files from `webroot`. Mount it on the plain HTTP
/// listener (see `spawn_region_ping`).
pub fn challenge_router(webroot: PathBuf) -> Router {
    Router::new()
        .route("/.well-known/acme-challenge/{token}", get(challenge))
        .with_state(webroot)
}

/// Serves one challenge token from `<webroot>/.well-known/acme-challenge/<token>`. Anything that
/// is not a valid base64url token, or a file that does not exist, is a 404.
async fn challenge(State(webroot): State<PathBuf>, Path(token): Path<String>) -> Response {
    if !is_valid_token(&token) {
        return not_found();
    }
    let path = webroot
        .join(".well-known")
        .join("acme-challenge")
        .join(&token);
    match std::fs::read(&path) {
        Ok(contents) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/plain")
            .body(Body::from(contents))
            .unwrap_or_else(|_| Response::new(Body::empty())),
        Err(_) => not_found(),
    }
}

/// ACME tokens are base64url: ASCII alphanumeric plus `-` and `_`. Anything else — especially
/// `..` or a path separator — is rejected, so a token can never escape the webroot.
fn is_valid_token(token: &str) -> bool {
    !token.is_empty()
        && token.len() <= 128
        && token
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn not_found() -> Response {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .body(Body::from("not found"))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Body as AxumBody;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use std::io::Write;
    use tower::ServiceExt;

    fn webroot_with(token: &str, contents: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let challenge_dir = dir.path().join(".well-known").join("acme-challenge");
        std::fs::create_dir_all(&challenge_dir).unwrap();
        let mut file = std::fs::File::create(challenge_dir.join(token)).unwrap();
        file.write_all(contents.as_bytes()).unwrap();
        dir
    }

    async fn get_token(router: Router, token: &str) -> (StatusCode, String) {
        let response = router
            .oneshot(
                Request::builder()
                    .uri(format!("/.well-known/acme-challenge/{token}"))
                    .body(AxumBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn serves_a_valid_token() {
        let dir = webroot_with("abc123DEF_-", "the-token-value");
        let router = challenge_router(dir.path().to_path_buf());
        let (status, body) = get_token(router, "abc123DEF_-").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, "the-token-value");
    }

    #[tokio::test]
    async fn missing_token_is_404() {
        let dir = tempfile::tempdir().unwrap();
        let router = challenge_router(dir.path().to_path_buf());
        let (status, _) = get_token(router, "nonexistent").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn traversal_token_is_404() {
        let dir = tempfile::tempdir().unwrap();
        let router = challenge_router(dir.path().to_path_buf());
        // `..` and separators are not valid base64url tokens.
        let (status, _) = get_token(router, "..").await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[test]
    fn token_validation() {
        assert!(is_valid_token("abc123"));
        assert!(is_valid_token("a-b_c"));
        assert!(!is_valid_token(""));
        assert!(!is_valid_token("has space"));
        assert!(!is_valid_token("slash/here"));
        assert!(!is_valid_token(".."));
        assert!(!is_valid_token(&"x".repeat(129)));
    }

    #[tokio::test]
    async fn merged_router_serves_challenge_and_keeps_ping_fallback() {
        let dir = webroot_with("merged-tok", "merged-value");
        let webroot = dir.path().to_path_buf();

        // The ACME challenge route is reachable after the merge.
        let (status, body) = get_token(
            nw_login::region_ping::plain_router(None).merge(challenge_router(webroot.clone())),
            "merged-tok",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, "merged-value");

        // A non-challenge path from a non-DynamoDB host still falls through to the
        // region-ping fallback, proving merge preserved the custom fallback.
        let response = nw_login::region_ping::plain_router(None)
            .merge(challenge_router(webroot))
            .oneshot(
                Request::builder()
                    .uri("/anything-else")
                    .header("host", "example.com")
                    .body(AxumBody::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::MISDIRECTED_REQUEST);
    }
}
