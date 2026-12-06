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

//! 应用凭证 query HMAC 签名认证中间件（`app_auth`）。
//!
//! ## 协议（ADR-0003）
//! - 触发：请求 query 中包含 `app_id` 参数（否则直通交由后续会话中间件处理）。
//! - 校验：`app_id`、`app_ts`、`app_sign` 三者非空且唯一；`|now - app_ts| <= 60` 秒；
//!   Redis `get_or_set` 缓存（键 `app:cred:<app_id>`，TTL 60s，支持负缓存）命中且 `status == 1`；
//!   [`ClientIp`] 命中 `allowed_ips` CIDR（否则 403）；解密后的 `app_secret` 校验
//!   `HMAC-SHA256(app_secret, "{app_id}\n{app_ts}\n{METHOD}\n{PATH}")` 通过。
//! - 成功后：从请求 URI 的 query 中剥离三个认证参数（保留其余业务参数与原始编码顺序），
//!   写入 [`AppPrincipal`] 与 [`VerifiedNonCookieAuth`] 扩展，向 [`CTX`] 写入 `app_id`，
//!   并以 Redis 60s 锁节流异步刷新 `last_used_at`。

use crate::{ClientIp, LOG_TARGET, VerifiedNonCookieAuth};
use axum::extract::{Request, State};
use axum::http::Uri;
use axum::middleware::Next;
use axum::response::Response;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tibba_auth::AppPrincipal;
use tibba_cache::RedisCache;
use tibba_error::Error as BaseError;
use tibba_runtime::CTX;
use tibba_util::{
    APP_ID_PARAM, APP_SIGN_PARAM, APP_TS_PARAM, parse_ip_net, timestamp, verify_app_request,
};
use tracing::{debug, warn};
use urlencoding::decode;
use zeroize::Zeroizing;

type Result<T, E = BaseError> = std::result::Result<T, E>;

/// 异步回调返回的装箱 Future。
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 应用 Auth 错误分类（与 ADR-0003 / 实施规格一致）。
const APP_AUTH_CATEGORY: &str = "app_auth";
/// 时间戳合法时间窗（±60 秒）。
const APP_TS_WINDOW_SECS: u64 = 60;
/// 应用凭证 Redis 缓存 TTL（秒）。
const APP_CRED_CACHE_TTL_SECS: u64 = 60;
/// `last_used_at` 更新节流周期（秒）。
const APP_USED_THROTTLE_SECS: u64 = 60;

/// 缓存到 Redis 中的应用凭证快照。
#[derive(Clone, Serialize, Deserialize)]
pub struct CachedAppCredential {
    pub app_id: String,
    pub secret_ciphertext: String,
    pub permissions: Vec<String>,
    pub allowed_ips: Vec<String>,
    pub status: i16,
}

impl fmt::Debug for CachedAppCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedAppCredential")
            .field("app_id", &self.app_id)
            .field("secret_ciphertext", &"[REDACTED]")
            .field("permissions_count", &self.permissions.len())
            .field("allowed_ips_count", &self.allowed_ips.len())
            .field("status", &self.status)
            .finish()
    }
}

/// Redis 缓存包装结构：明确区分「缓存为空（不存在的 app_id）」与「缓存未命中」。
#[derive(Serialize, Deserialize)]
struct CachedAppSlot {
    credential: Option<CachedAppCredential>,
}

/// 根据 `app_id` 从持久层加载启用中的应用凭证；不存在或已软删返回 `Ok(None)`。
pub type AppCredentialLoader =
    Arc<dyn Fn(String) -> BoxFuture<'static, Result<Option<CachedAppCredential>>> + Send + Sync>;

/// 使用业务层密钥解密 `secret_ciphertext`（参数：`secret_ciphertext`, `app_id`）。
pub type AppSecretUnsealer = Arc<dyn Fn(&str, &str) -> Result<Zeroizing<String>> + Send + Sync>;

/// 异步刷新应用最近调用时间 `last_used_at`（失败仅记告警，不影响主请求）。
pub type AppLastUsedUpdater = Arc<dyn Fn(String) -> BoxFuture<'static, Result<()>> + Send + Sync>;

/// `app_auth` 中间件状态。
#[derive(Clone)]
pub struct AppAuthState {
    cache: &'static RedisCache,
    loader: AppCredentialLoader,
    unsealer: AppSecretUnsealer,
    last_used_updater: Option<AppLastUsedUpdater>,
}

impl fmt::Debug for AppAuthState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppAuthState")
            .field("has_last_used_updater", &self.last_used_updater.is_some())
            .finish_non_exhaustive()
    }
}

impl AppAuthState {
    /// 构造应用签名认证中间件状态。
    #[must_use]
    pub fn new(
        cache: &'static RedisCache,
        loader: AppCredentialLoader,
        unsealer: AppSecretUnsealer,
    ) -> Self {
        Self {
            cache,
            loader,
            unsealer,
            last_used_updater: None,
        }
    }

    /// 配置 `last_used_at` 异步节流更新回调。
    #[must_use]
    pub fn with_last_used_updater(mut self, updater: AppLastUsedUpdater) -> Self {
        self.last_used_updater = Some(updater);
        self
    }
}

/// 返回指定 `app_id` 在 Redis 中的凭证缓存键：`app:cred:<app_id>`。
#[must_use]
pub fn app_credential_cache_key(app_id: &str) -> String {
    format!("app:cred:{app_id}")
}

fn app_auth_error(status: u16, sub_category: &str, message: &str) -> BaseError {
    BaseError::new(message)
        .with_category(APP_AUTH_CATEGORY)
        .with_sub_category(sub_category)
        .with_status(status)
        .with_exception(false)
}

fn canonicalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(_) => ip,
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
    }
}

fn is_ip_allowed(client_ip: IpAddr, allowed_ips: &[String]) -> bool {
    let client_ip = canonicalize_ip(client_ip);
    allowed_ips.iter().any(|cidr| {
        parse_ip_net(cidr)
            .map(|net| net.contains(&client_ip))
            .unwrap_or(false)
    })
}

struct ParsedAppQuery<'a> {
    app_id: String,
    app_ts: i64,
    app_sign: String,
    remaining_segments: Vec<&'a str>,
}

/// 检测并解析 query 中的应用签名三参数，同时收集其余业务 query 原始片段。
/// 若 query 中完全不含 `app_id` 参数，返回 `Ok(None)` 交由后续会话中间件处理。
fn parse_app_query(raw_query: Option<&str>) -> Result<Option<ParsedAppQuery<'_>>> {
    let Some(query) = raw_query else {
        return Ok(None);
    };

    let mut has_app_id = false;
    let mut app_id: Option<String> = None;
    let mut app_ts_str: Option<String> = None;
    let mut app_sign: Option<String> = None;
    let mut remaining_segments = Vec::new();

    for seg in query.split('&') {
        if seg.is_empty() {
            continue;
        }
        let (raw_k, raw_v) = seg.split_once('=').unwrap_or((seg, ""));
        let key = decode(raw_k)
            .map_err(|_| app_auth_error(401, "invalid_auth", "invalid app auth parameter"))?;

        match key.as_ref() {
            APP_ID_PARAM => {
                has_app_id = true;
                if app_id.is_some() {
                    return Err(app_auth_error(
                        401,
                        "invalid_auth",
                        "invalid app auth parameter",
                    ));
                }
                let val = decode(raw_v)
                    .map_err(|_| app_auth_error(401, "invalid_auth", "invalid app auth parameter"))?
                    .into_owned();
                if val.is_empty() {
                    return Err(app_auth_error(
                        401,
                        "missing_auth",
                        "missing app auth parameter",
                    ));
                }
                app_id = Some(val);
            }
            APP_TS_PARAM => {
                if app_ts_str.is_some() {
                    return Err(app_auth_error(
                        401,
                        "invalid_auth",
                        "invalid app auth parameter",
                    ));
                }
                let val = decode(raw_v)
                    .map_err(|_| app_auth_error(401, "invalid_auth", "invalid app auth parameter"))?
                    .into_owned();
                if val.is_empty() {
                    return Err(app_auth_error(
                        401,
                        "missing_auth",
                        "missing app auth parameter",
                    ));
                }
                app_ts_str = Some(val);
            }
            APP_SIGN_PARAM => {
                if app_sign.is_some() {
                    return Err(app_auth_error(
                        401,
                        "invalid_auth",
                        "invalid app auth parameter",
                    ));
                }
                let val = decode(raw_v)
                    .map_err(|_| app_auth_error(401, "invalid_auth", "invalid app auth parameter"))?
                    .into_owned();
                if val.is_empty() {
                    return Err(app_auth_error(
                        401,
                        "missing_auth",
                        "missing app auth parameter",
                    ));
                }
                app_sign = Some(val);
            }
            _ => remaining_segments.push(seg),
        }
    }

    if !has_app_id {
        return Ok(None);
    }

    let (Some(app_id), Some(app_ts_str), Some(app_sign)) = (app_id, app_ts_str, app_sign) else {
        return Err(app_auth_error(
            401,
            "missing_auth",
            "missing app auth parameter",
        ));
    };

    let app_ts = app_ts_str
        .parse::<i64>()
        .map_err(|_| app_auth_error(401, "invalid_auth", "invalid app auth parameter"))?;

    Ok(Some(ParsedAppQuery {
        app_id,
        app_ts,
        app_sign,
        remaining_segments,
    }))
}

fn build_stripped_uri(uri: &Uri, remaining_segments: &[&str]) -> Result<Uri> {
    let path = uri.path();
    let path_and_query = if remaining_segments.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{}", remaining_segments.join("&"))
    };
    let mut parts = uri.clone().into_parts();
    parts.path_and_query =
        Some(path_and_query.parse().map_err(|e| {
            app_auth_error(400, "invalid_uri", &format!("invalid stripped uri: {e}"))
        })?);
    Uri::from_parts(parts)
        .map_err(|e| app_auth_error(400, "invalid_uri", &format!("rebuild uri failed: {e}")))
}

/// 应用签名认证中间件：
/// - query 含 `app_id` 时触发应用签名认证（不再走 Cookie/Bearer 用户会话）；
/// - 否则直通。
pub async fn app_auth(
    State(state): State<AppAuthState>,
    ClientIp(ip): ClientIp,
    mut req: Request,
    next: Next,
) -> Result<Response> {
    debug!(target: LOG_TARGET, "--> app_auth");

    let (parsed, stripped_uri) = {
        let Some(parsed) = parse_app_query(req.uri().query())? else {
            return Ok(next.run(req).await);
        };
        let stripped_uri = build_stripped_uri(req.uri(), &parsed.remaining_segments)?;
        (parsed, stripped_uri)
    };

    if timestamp().abs_diff(parsed.app_ts) > APP_TS_WINDOW_SECS {
        return Err(app_auth_error(
            401,
            "expired_timestamp",
            "expired app timestamp",
        ));
    }

    let cache_key = app_credential_cache_key(&parsed.app_id);
    let loader = state.loader.clone();
    let app_id_for_load = parsed.app_id.clone();
    let slot: CachedAppSlot = state
        .cache
        .get_or_set(
            &cache_key,
            Some(Duration::from_secs(APP_CRED_CACHE_TTL_SECS)),
            move || async move {
                let credential = loader(app_id_for_load).await?;
                Ok(CachedAppSlot { credential })
            },
        )
        .await?;

    // 不存在或已禁用的应用统一返回与签名失败相同的 401，防止枚举
    let Some(cred) = slot.credential.filter(|c| c.status == 1) else {
        return Err(app_auth_error(
            401,
            "invalid_signature",
            "invalid app signature",
        ));
    };

    if !is_ip_allowed(ip, &cred.allowed_ips) {
        return Err(app_auth_error(
            403,
            "ip_not_allowed",
            "client ip is not allowed",
        ));
    }

    let app_secret = (state.unsealer)(&cred.secret_ciphertext, &cred.app_id)?;
    let valid = verify_app_request(
        app_secret.as_str(),
        &parsed.app_id,
        parsed.app_ts,
        req.method().as_str(),
        req.uri().path(),
        &parsed.app_sign,
    )?;
    if !valid {
        return Err(app_auth_error(
            401,
            "invalid_signature",
            "invalid app signature",
        ));
    }

    // 验签通过后剥离认证 query 参数，并注入 App 主体与非 Cookie 鉴权标记
    *req.uri_mut() = stripped_uri;
    req.extensions_mut()
        .insert(AppPrincipal::new(cred.app_id.clone(), cred.permissions));
    req.extensions_mut().insert(VerifiedNonCookieAuth);
    let _ = CTX.try_with(|ctx| ctx.set_app_id(&cred.app_id));

    // 以 60s Redis 锁节流异步刷新 last_used_at；失败仅记日志
    if let Some(updater) = state.last_used_updater.clone() {
        let used_key = format!("app:used:{}", cred.app_id);
        match state
            .cache
            .lock(&used_key, Some(Duration::from_secs(APP_USED_THROTTLE_SECS)))
            .await
        {
            Ok(true) => {
                let app_id = cred.app_id.clone();
                tokio::spawn(async move {
                    if let Err(e) = updater(app_id.clone()).await {
                        warn!(target: LOG_TARGET, app_id, error = %e, "update app last_used_at failed");
                    }
                });
            }
            Ok(false) => {}
            Err(e) => {
                warn!(target: LOG_TARGET, app_id = cred.app_id, error = %e, "acquire app last_used_at lock failed");
            }
        }
    }

    Ok(next.run(req).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Body;
    use axum::extract::ConnectInfo;
    use axum::http::{Method, Request as HttpRequest, StatusCode};
    use axum::middleware::from_fn_with_state;
    use axum::routing::get;
    use pretty_assertions::assert_eq;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tibba_auth::Principal;
    use tibba_cache::new_redis_client;
    use tibba_config::Config;
    use tibba_util::sign_app_request;
    use tower::ServiceExt;

    fn test_cache() -> &'static RedisCache {
        let cfg = Config::builder()
            .add_toml("uri = \"redis://127.0.0.1:6379\"")
            .build()
            .expect("config");
        let client = Box::leak(Box::new(new_redis_client(&cfg).expect("test redis client")));
        Box::leak(Box::new(
            RedisCache::new(client).with_prefix("test:app_auth:"),
        ))
    }

    fn test_state(cred: Option<CachedAppCredential>, load_calls: Arc<AtomicUsize>) -> AppAuthState {
        let loader: AppCredentialLoader = Arc::new(move |_app_id| {
            let cred = cred.clone();
            let load_calls = load_calls.clone();
            Box::pin(async move {
                load_calls.fetch_add(1, Ordering::SeqCst);
                Ok(cred)
            })
        });
        let unsealer: AppSecretUnsealer =
            Arc::new(|cipher, _app_id| Ok(Zeroizing::new(cipher.to_string())));
        AppAuthState::new(test_cache(), loader, unsealer)
    }

    fn unique_app_id(suffix: &str) -> String {
        format!("app_{suffix}_{}", tibba_util::uuid())
    }

    #[test]
    fn parse_and_strip_preserves_remaining_query_order_and_encoding() {
        let uri: Uri = "/api/notes?keyword=hello%20world&app_id=app_1&page=2&app_ts=1700000000&sort=-id&app_sign=abc"
            .parse()
            .expect("uri");
        let parsed = parse_app_query(uri.query()).expect("parse").expect("some");
        assert_eq!(parsed.app_id, "app_1");
        assert_eq!(parsed.app_ts, 1_700_000_000);
        assert_eq!(parsed.app_sign, "abc");
        let stripped = build_stripped_uri(&uri, &parsed.remaining_segments).expect("strip");
        assert_eq!(
            stripped.to_string(),
            "/api/notes?keyword=hello%20world&page=2&sort=-id"
        );
    }

    #[test]
    fn canonicalize_v4_mapped_ip_matches_v4_cidr() {
        let mapped: IpAddr = "::ffff:127.0.0.1".parse().expect("ip");
        assert!(is_ip_allowed(mapped, &["127.0.0.0/8".to_string()]));
        assert!(!is_ip_allowed(mapped, &["10.0.0.0/8".to_string()]));
    }

    #[tokio::test]
    async fn passthrough_without_app_id_and_reject_missing_or_expired() {
        let calls = Arc::new(AtomicUsize::new(0));
        let state = test_state(None, calls);
        let app = Router::new()
            .route("/api/ping", get(|| async { "ok" }))
            .layer(from_fn_with_state(state, app_auth));

        // 无 app_id 时直通
        let mut req = HttpRequest::builder()
            .uri("/api/ping?x=1")
            .body(Body::empty())
            .expect("req");
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 8080))));
        let resp = app.clone().oneshot(req).await.expect("resp");
        assert_eq!(resp.status(), StatusCode::OK);

        // 缺失 app_sign -> 401
        let mut req = HttpRequest::builder()
            .uri("/api/ping?app_id=app_test&app_ts=1700000000")
            .body(Body::empty())
            .expect("req");
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 8080))));
        let resp = app.clone().oneshot(req).await.expect("resp");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // 过期时间戳 -> 401
        let mut req = HttpRequest::builder()
            .uri("/api/ping?app_id=app_test&app_ts=1000&app_sign=deadbeef")
            .body(Body::empty())
            .expect("req");
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 8080))));
        let resp = app.oneshot(req).await.expect("resp");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn valid_sign_strips_auth_query_and_disallowed_ip_returns_403() {
        let app_id = unique_app_id("valid");
        let secret = "super-secret-value";
        let calls = Arc::new(AtomicUsize::new(0));
        let cred = CachedAppCredential {
            app_id: app_id.clone(),
            secret_ciphertext: secret.to_string(),
            permissions: vec!["note:read".to_string()],
            allowed_ips: vec!["10.1.0.0/16".to_string()],
            status: 1,
        };
        let state = test_state(Some(cred), calls);

        let app = Router::new()
            .route(
                "/api/items",
                get(|principal: Principal, uri: Uri| async move {
                    assert!(matches!(principal, Principal::App(_)));
                    uri.query().unwrap_or("").to_string()
                }),
            )
            .layer(from_fn_with_state(state, app_auth));

        let ts = timestamp();
        let sign = sign_app_request(secret, &app_id, ts, "GET", "/api/items").expect("sign");
        let raw_uri =
            format!("/api/items?keyword=a%20b&app_id={app_id}&app_ts={ts}&app_sign={sign}&page=3");

        // 允许网段内的 IP -> 200，handler 仅见其余 query 参数
        let mut ok_req = HttpRequest::builder()
            .method(Method::GET)
            .uri(&raw_uri)
            .body(Body::empty())
            .expect("req");
        ok_req
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([10, 1, 2, 3], 9000))));
        let ok_resp = app.clone().oneshot(ok_req).await.expect("resp");
        assert_eq!(ok_resp.status(), StatusCode::OK);
        let body = http_body_util::BodyExt::collect(ok_resp.into_body())
            .await
            .expect("body")
            .to_bytes();
        assert_eq!(
            std::str::from_utf8(&body).expect("utf8"),
            "keyword=a%20b&page=3"
        );

        // 白名单外 IP -> 403
        let mut denied_req = HttpRequest::builder()
            .method(Method::GET)
            .uri(&raw_uri)
            .body(Body::empty())
            .expect("req");
        denied_req
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([192, 168, 1, 10], 9000))));
        let denied_resp = app.oneshot(denied_req).await.expect("resp");
        assert_eq!(denied_resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn nonexistent_app_is_negatively_cached() {
        let app_id = unique_app_id("missing");
        let calls = Arc::new(AtomicUsize::new(0));
        let state = test_state(None, calls.clone());
        let app = Router::new()
            .route("/api/ping", get(|| async { "ok" }))
            .layer(from_fn_with_state(state, app_auth));

        let ts = timestamp();
        let uri = format!("/api/ping?app_id={app_id}&app_ts={ts}&app_sign=deadbeef");
        for _ in 0..2 {
            let mut req = HttpRequest::builder()
                .uri(&uri)
                .body(Body::empty())
                .expect("req");
            req.extensions_mut()
                .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 8080))));
            let resp = app.clone().oneshot(req).await.expect("resp");
            assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
