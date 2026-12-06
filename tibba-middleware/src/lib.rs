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

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::HeaderMap;
use axum::http::request::Parts;
use ipnet::IpNet;
use snafu::Snafu;
use std::net::{IpAddr, SocketAddr};
use std::sync::OnceLock;
use tibba_error::Error as BaseError;
use tibba_util::canonicalize_ip_net;

/// 该 crate 所有日志事件的 tracing target。
/// 可通过 `RUST_LOG=tibba:middleware=info`（或 `debug`）进行过滤。
pub(crate) const LOG_TARGET: &str = "tibba:middleware";

#[derive(Debug, Snafu)]
pub enum Error {
    /// 并发请求或频次超限，对应 HTTP 429。
    #[snafu(display("too many requests, limit: {limit}, current: {current}"))]
    TooManyRequests { limit: i64, current: i64 },
    /// CSRF cookie 缺失（首次访问 / 客户端未先取 token）。HTTP 403。
    #[snafu(display("csrf cookie missing"))]
    CsrfCookieMissing,
    /// CSRF 请求头缺失（未把 token 放进 X-CSRF-Token）。HTTP 403。
    #[snafu(display("csrf header missing"))]
    CsrfHeaderMissing,
    /// CSRF cookie 与 header token 不一致，疑似伪造请求。HTTP 403。
    #[snafu(display("csrf token mismatch"))]
    CsrfMismatch,
    /// IP 速率限制触发。HTTP 429。
    #[snafu(display("rate limited (quota: {quota})"))]
    RateLimited { quota: String },
    /// 响应 body 超过 idempotency 缓存上限，无法安全缓存。HTTP 503。
    #[snafu(display("idempotency body too large (limit {limit_bytes} bytes)"))]
    IdempotencyBodyTooLarge { limit_bytes: usize },
    /// `Idempotency-Key` 格式无效或超长。HTTP 400。
    #[snafu(display("invalid idempotency key"))]
    IdempotencyInvalidKey,
    /// 同作用域同 `Idempotency-Key` 请求仍在执行中。HTTP 409。
    #[snafu(display("idempotent request already in progress"))]
    IdempotencyConflict,
}

impl From<Error> for BaseError {
    fn from(val: Error) -> Self {
        let err = match val {
            Error::TooManyRequests { limit, current } => BaseError::new(format!(
                "too many requests, limit: {limit}, current: {current}"
            ))
            .with_sub_category("too_many_requests")
            .with_status(429)
            .with_exception(false),
            // 三种 CSRF 失败统一 403，sub_category 区分具体原因方便排障
            Error::CsrfCookieMissing => BaseError::new("csrf cookie missing")
                .with_sub_category("csrf_cookie_missing")
                .with_status(403)
                .with_exception(false),
            Error::CsrfHeaderMissing => BaseError::new("csrf header missing")
                .with_sub_category("csrf_header_missing")
                .with_status(403)
                .with_exception(false),
            Error::CsrfMismatch => BaseError::new("csrf token mismatch")
                .with_sub_category("csrf_mismatch")
                .with_status(403)
                .with_exception(false),
            Error::RateLimited { quota } => {
                BaseError::new(format!("rate limited (quota: {quota})"))
                    .with_sub_category("rate_limited")
                    .with_status(429)
                    .with_exception(false)
            }
            Error::IdempotencyBodyTooLarge { limit_bytes } => BaseError::new(format!(
                "idempotency body too large (limit {limit_bytes} bytes)"
            ))
            .with_sub_category("idempotency_body_too_large")
            .with_status(503)
            .with_exception(true),
            Error::IdempotencyInvalidKey => BaseError::new("invalid idempotency key")
                .with_sub_category("idempotency_invalid_key")
                .with_status(400)
                .with_exception(false),
            Error::IdempotencyConflict => BaseError::new("idempotent request already in progress")
                .with_sub_category("idempotency_conflict")
                .with_status(409)
                .with_exception(false),
        };
        err.with_category("middleware")
    }
}

/// 稳定的 64 位 FNV-1a 哈希，用于缩短并隔离幂等/限流 Redis 键中的不可信输入。
pub(crate) fn fnv1a_64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    bytes.iter().fold(OFFSET_BASIS, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(PRIME)
    })
}

/// 全局可信反向代理网段集合；未调用 [`set_trusted_proxies`] 时默认为空（仅认 TCP 对端 IP）。
static TRUSTED_PROXIES: OnceLock<Vec<IpNet>> = OnceLock::new();

/// 设置全局可信反向代理 CIDR 集合（进程启动时调用一次）。
pub fn set_trusted_proxies(nets: Vec<IpNet>) {
    let normalized = nets.into_iter().map(canonicalize_ip_net).collect();
    let _ = TRUSTED_PROXIES.set(normalized);
}

fn is_in_trusted_proxies(ip: IpAddr, trusted_proxies: &[IpNet]) -> bool {
    let canonical = ip.to_canonical();
    trusted_proxies.iter().any(|net| net.contains(&canonical))
}

/// 按给定可信代理列表从 `peer` 与请求头解析真实客户端 IP。
///
/// 规则：
/// - 若 `peer` 为 `None`，返回 `None`；
/// - 若 `peer` 不在 `trusted_proxies` 中，忽略一切转发头，直接返回规范化后的 `peer`；
/// - 若 `peer` 可信，从右往左解析 `X-Forwarded-For`：
///   跳过属于可信集合的地址，遇到第一个不可信地址立即返回；
///   遇到无法解析的条目则终止遍历，取其右侧最后一个已解析地址；
///   全部可信或无 XFF（或最右条目即不可解析）时回退 `X-Real-Ip` → `peer`。
#[must_use]
pub fn resolve_client_ip_with_proxies(
    peer: Option<IpAddr>,
    headers: &HeaderMap,
    trusted_proxies: &[IpNet],
) -> Option<IpAddr> {
    let peer_ip = peer?.to_canonical();
    if !is_in_trusted_proxies(peer_ip, trusted_proxies) {
        return Some(peer_ip);
    }

    let mut xff_last_valid: Option<IpAddr> = None;
    let mut xff_stopped_unparseable = false;
    let xff_headers: Vec<&str> = headers
        .get_all("X-Forwarded-For")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect();

    'outer: for header_val in xff_headers.into_iter().rev() {
        for raw_entry in header_val.rsplit(',') {
            let trimmed = raw_entry.trim();
            let Ok(parsed) = trimmed.parse::<IpAddr>() else {
                xff_stopped_unparseable = true;
                break 'outer;
            };
            let canonical = parsed.to_canonical();
            if !is_in_trusted_proxies(canonical, trusted_proxies) {
                return Some(canonical);
            }
            xff_last_valid = Some(canonical);
        }
    }

    if xff_stopped_unparseable && let Some(valid) = xff_last_valid {
        return Some(valid);
    }

    headers
        .get("X-Real-Ip")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .and_then(|s| s.parse::<IpAddr>().ok())
        .map(|ip| ip.to_canonical())
        .or(Some(peer_ip))
}

/// 使用全局可信代理集合解析真实客户端 IP。
#[must_use]
pub fn resolve_client_ip(peer: Option<IpAddr>, headers: &HeaderMap) -> Option<IpAddr> {
    let trusted = TRUSTED_PROXIES.get().map_or(&[][..], Vec::as_slice);
    resolve_client_ip_with_proxies(peer, headers, trusted)
}

#[derive(Debug, Clone, Copy)]
pub struct ClientIp(pub IpAddr);

impl<S> FromRequestParts<S> for ClientIp
where
    S: Sync,
{
    type Rejection = tibba_error::Error;

    async fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> std::result::Result<Self, Self::Rejection> {
        let peer_ip = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(addr)| addr.ip());

        resolve_client_ip(peer_ip, &parts.headers)
            .map(ClientIp)
            .ok_or_else(|| BaseError::new("Client IP address could not be determined"))
    }
}

mod app_auth;
mod common;
mod cors;
mod csrf;
mod entry;
mod http_cache;
mod idempotency;
mod limit;
mod rate_limit;
mod request_id;
mod security_headers;
mod stack;
mod stats;
#[cfg(feature = "otel")]
mod trace;
mod tracker;

pub use app_auth::*;
pub use common::*;
pub use cors::*;
pub use csrf::*;
pub use entry::*;
pub use http_cache::*;
pub use idempotency::*;
pub use limit::*;
pub use rate_limit::*;
pub use request_id::*;
pub use security_headers::*;
pub use stack::*;
pub use stats::*;
#[cfg(feature = "otel")]
pub use trace::*;
pub use tracker::*;

#[cfg(test)]
mod tests {
    use super::{BaseError, Error, resolve_client_ip, resolve_client_ip_with_proxies};
    use axum::http::{HeaderMap, HeaderValue};
    use ipnet::IpNet;
    use pretty_assertions::assert_eq;
    use std::net::IpAddr;

    fn ip(s: &str) -> IpAddr {
        s.parse().expect("valid ip")
    }

    fn net(s: &str) -> IpNet {
        tibba_util::parse_ip_net(s).expect("valid cidr")
    }

    #[test]
    fn unconfigured_trusted_proxies_ignores_forwarded_headers() {
        let mut headers = HeaderMap::new();
        headers.insert("X-Forwarded-For", HeaderValue::from_static("1.2.3.4"));
        headers.insert("X-Real-Ip", HeaderValue::from_static("5.6.7.8"));
        // 即便是私网对端，未显式配置 trusted_proxies 时也不采信任何转发头
        assert_eq!(
            resolve_client_ip(Some(ip("10.0.0.5")), &headers),
            Some(ip("10.0.0.5"))
        );
        assert_eq!(
            resolve_client_ip_with_proxies(Some(ip("127.0.0.1")), &headers, &[]),
            Some(ip("127.0.0.1"))
        );
    }

    #[test]
    fn trusted_proxy_parses_xff_from_right_to_left() {
        let proxies = vec![net("10.0.0.0/24")];
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Forwarded-For",
            HeaderValue::from_static("1.2.3.4, 10.0.0.9"),
        );
        assert_eq!(
            resolve_client_ip_with_proxies(Some(ip("10.0.0.1")), &headers, &proxies),
            Some(ip("1.2.3.4"))
        );

        // 最右不可信直接取最右（左侧伪造垃圾串不被采信）
        let mut forged = HeaderMap::new();
        forged.insert(
            "X-Forwarded-For",
            HeaderValue::from_static("forged-garbage, 5.6.7.8"),
        );
        assert_eq!(
            resolve_client_ip_with_proxies(Some(ip("10.0.0.1")), &forged, &proxies),
            Some(ip("5.6.7.8"))
        );

        // 遇到无法解析条目时终止并取其右侧最后一个已解析地址
        let mut partial_garbage = HeaderMap::new();
        partial_garbage.insert(
            "X-Forwarded-For",
            HeaderValue::from_static("forged-garbage, 10.0.0.9"),
        );
        assert_eq!(
            resolve_client_ip_with_proxies(Some(ip("10.0.0.1")), &partial_garbage, &proxies),
            Some(ip("10.0.0.9"))
        );
    }

    #[test]
    fn handles_ipv4_mapped_ipv6_peer_and_all_trusted_fallback() {
        let proxies = vec![net("10.0.0.0/24")];
        let mut headers = HeaderMap::new();
        headers.insert(
            "X-Forwarded-For",
            HeaderValue::from_static("1.2.3.4, 10.0.0.9"),
        );
        // IPv4-mapped IPv6 对端可命中 IPv4 可信网段
        assert_eq!(
            resolve_client_ip_with_proxies(Some(ip("::ffff:10.0.0.1")), &headers, &proxies),
            Some(ip("1.2.3.4"))
        );
        // 不可信 IPv4-mapped IPv6 对端直接返回规范 IPv4
        assert_eq!(
            resolve_client_ip_with_proxies(Some(ip("::ffff:8.8.8.8")), &headers, &proxies),
            Some(ip("8.8.8.8"))
        );

        // 全部 XFF 均在可信集合内：回退 X-Real-Ip，再回退 peer
        let mut all_trusted = HeaderMap::new();
        all_trusted.insert(
            "X-Forwarded-For",
            HeaderValue::from_static("10.0.0.8, 10.0.0.9"),
        );
        all_trusted.insert("X-Real-Ip", HeaderValue::from_static("203.0.113.5"));
        assert_eq!(
            resolve_client_ip_with_proxies(Some(ip("10.0.0.1")), &all_trusted, &proxies),
            Some(ip("203.0.113.5"))
        );

        all_trusted.remove("X-Real-Ip");
        assert_eq!(
            resolve_client_ip_with_proxies(Some(ip("10.0.0.1")), &all_trusted, &proxies),
            Some(ip("10.0.0.1"))
        );
    }

    #[test]
    fn error_status_and_exception_mapping() {
        let too_many = BaseError::from(Error::TooManyRequests {
            limit: 5,
            current: 6,
        });
        assert_eq!(too_many.status(), 429);
        assert!(!too_many.is_exception());

        let conflict = BaseError::from(Error::IdempotencyConflict);
        assert_eq!(conflict.status(), 409);
        assert_eq!(conflict.sub_category(), Some("idempotency_conflict"));
        assert!(!conflict.is_exception());

        let invalid_key = BaseError::from(Error::IdempotencyInvalidKey);
        assert_eq!(invalid_key.status(), 400);
        assert!(!invalid_key.is_exception());
    }
}
