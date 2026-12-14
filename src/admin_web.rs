// Copyright 2026 Tree xie.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! 内置运维台（`/admin`）静态资源挂载模块。
//!
//! 启用 `embed-admin` feature 时，通过 `rust-embed` 将 `admin/dist/` 嵌入二进制并只挂载于 `/admin` 子路径下，
//! 不占用根路径 `/` 也不拦截 `/api/*` 的 404 语义。

use axum::Router;
use tibba_error::Error as BaseError;

#[cfg(feature = "embed-admin")]
const ADMIN_MOUNT_PATH: &str = "/admin";

#[cfg(feature = "embed-admin")]
#[derive(rust_embed::RustEmbed)]
#[folder = "admin/dist/"]
#[exclude = "README.md"]
struct WebAssets;

#[cfg(feature = "embed-admin")]
fn is_asset_like_path(path: &str) -> bool {
    path.starts_with("assets/") || path.rsplit('/').next().is_some_and(|seg| seg.contains('.'))
}

#[cfg(feature = "embed-admin")]
fn serve_embedded(raw_path: &str) -> axum::response::Response {
    use axum::body::Bytes;
    use axum::http::{StatusCode, header};
    use axum::response::IntoResponse;

    let path = raw_path.trim_start_matches('/');
    let target = if path.is_empty() { "index.html" } else { path };

    if let Some(file) = WebAssets::get(target) {
        let cache_control = if target.starts_with("assets/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        };
        return (
            [
                (header::CONTENT_TYPE, file.metadata.mimetype().to_string()),
                (header::CACHE_CONTROL, cache_control.to_string()),
            ],
            Bytes::copy_from_slice(&file.data),
        )
            .into_response();
    }

    if is_asset_like_path(target) {
        return StatusCode::NOT_FOUND.into_response();
    }

    match WebAssets::get("index.html") {
        Some(file) => (
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()),
                (header::CACHE_CONTROL, "no-cache".to_string()),
            ],
            Bytes::copy_from_slice(&file.data),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(feature = "embed-admin")]
fn validate_api_prefix(api_prefix: Option<&str>) -> Result<(), BaseError> {
    let prefix = api_prefix.unwrap_or_default().trim();
    if prefix.is_empty()
        || prefix == "/"
        || prefix == ADMIN_MOUNT_PATH
        || prefix.starts_with("/admin/")
    {
        return Err(BaseError::new(
            "basic.prefix must be non-empty and not '/admin' when embed-admin is enabled",
        )
        .with_category("admin_web")
        .with_sub_category("prefix_conflict")
        .with_status(500));
    }
    Ok(())
}

/// 启用 `embed-admin` 时在 `/admin` 挂载内嵌运维台 SPA；未启用时原样返回。
pub fn mount_admin_web(app: Router, api_prefix: Option<&str>) -> Result<Router, BaseError> {
    #[cfg(feature = "embed-admin")]
    {
        use axum::http::Uri;
        use axum::routing::get;

        validate_api_prefix(api_prefix)?;
        let admin_spa = Router::new()
            .route("/", get(|| async { serve_embedded("index.html") }))
            .fallback(|uri: Uri| async move { serve_embedded(uri.path()) });
        Ok(app
            .nest(ADMIN_MOUNT_PATH, admin_spa)
            .route("/admin/", get(|| async { serve_embedded("index.html") })))
    }
    #[cfg(not(feature = "embed-admin"))]
    {
        let _ = api_prefix;
        Ok(app)
    }
}

#[cfg(all(test, feature = "embed-admin"))]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode, header};
    use axum::routing::get;
    use tower::ServiceExt;

    #[test]
    fn prefix_validation_rejects_empty_and_admin_conflicts() {
        for invalid in [
            None,
            Some(""),
            Some("  "),
            Some("/"),
            Some("/admin"),
            Some("/admin/v1"),
        ] {
            let err = validate_api_prefix(invalid).expect_err("should reject conflicting prefix");
            assert_eq!(err.sub_category(), Some("prefix_conflict"));
        }
        assert!(validate_api_prefix(Some("/api")).is_ok());
        assert!(validate_api_prefix(Some("/v1")).is_ok());
    }

    #[test]
    fn asset_like_paths_do_not_fallback_to_index_html() {
        assert!(is_asset_like_path("assets/index.js"));
        assert!(is_asset_like_path("assets/missing"));
        assert!(is_asset_like_path("favicon.ico"));
        assert!(is_asset_like_path("README.md"));
        assert!(!is_asset_like_path("users"));
        assert!(!is_asset_like_path("apps/list"));
    }

    #[tokio::test]
    async fn embedded_admin_routes_preserve_root_and_api_404s() {
        let api = Router::new().route("/ping", get(|| async { "pong" }));
        let base = Router::new().nest("/api", api);
        let app = mount_admin_web(base, Some("/api")).expect("mount admin web");

        for (uri, expected) in [
            ("/", StatusCode::NOT_FOUND),
            ("/unknown", StatusCode::NOT_FOUND),
            ("/api/unknown", StatusCode::NOT_FOUND),
            ("/api/ping", StatusCode::OK),
            ("/admin/assets/missing.js", StatusCode::NOT_FOUND),
            ("/admin/README.md", StatusCode::NOT_FOUND),
        ] {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(Method::GET)
                        .uri(uri)
                        .body(Body::empty())
                        .expect("req"),
                )
                .await
                .expect("resp");
            assert_eq!(resp.status(), expected, "unexpected status for {uri}");
        }

        if WebAssets::get("index.html").is_some() {
            for spa_uri in ["/admin", "/admin/", "/admin/users"] {
                let resp = app
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method(Method::GET)
                            .uri(spa_uri)
                            .body(Body::empty())
                            .expect("req"),
                    )
                    .await
                    .expect("resp");
                assert_eq!(resp.status(), StatusCode::OK, "spa path {spa_uri}");
                let ct = resp
                    .headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                assert!(ct.contains("text/html"), "content-type for {spa_uri}: {ct}");
            }
        }
    }
}
