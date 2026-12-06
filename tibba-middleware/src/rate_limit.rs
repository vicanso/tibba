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

//! 基于 Redis 的跨实例速率限制中间件。
//!
//! 与现有 `user_tracker`（账号粒度并发计数）正交：
//! - `user_tracker`：登录态/账号维度的并发上限，存 Redis
//! - [`RedisIpRateLimit`]：**IP 维度**的跨实例滑动/固定窗口速率限制（用于登录、注册等端点）
//! - [`RedisRateLimit`]：**主体维度**的跨实例速率限制（User / App，匿名回退 IP）

use crate::{ClientIp, Error, LOG_TARGET};
use axum::extract::{Request, State};
use axum::http::{HeaderValue, header};
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum::response::Response;
use std::time::Duration;
use tibba_auth::Principal;
use tibba_cache::RedisCache;
use tibba_error::Error as BaseError;
use tracing::debug;

type Result<T, E = BaseError> = std::result::Result<T, E>;

/// Redis 限流的窗口算法。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RedisWindow {
    /// 滑动窗口（默认）：有序集合逐条记录请求时刻，按真实时间窗判定。
    ///
    /// 没有边界效应，代价是每个 key 存最多 `max` 条时间戳。
    #[default]
    Sliding,
    /// 固定窗口：单计数器 + TTL，最省内存。
    ///
    /// **代价**：窗口交界处最多可放行接近**两倍**配额——窗口末尾打满一轮，
    /// 跨过边界立刻又能打满一轮。`max` 很大、内存敏感、且能接受这个偏差时才选它。
    Fixed,
}

/// 基于 Redis 的 IP 限流状态：跨实例共享配额。
///
/// 多副本部署下所有实例读写同一份 Redis 状态，配额不会因扩容而放大。
///
/// 默认走**滑动窗口**（[`RedisWindow::Sliding`]）。此前只有固定窗口，
/// 在窗口交界处会放行接近两倍配额——对登录、发信这类正是要防爆破的端点，
/// 这个偏差不能忽略。需要旧行为用 [`Self::with_window`]。
#[derive(Clone)]
pub struct RedisIpRateLimit {
    cache: &'static RedisCache,
    /// 命名空间，区分不同端点的配额桶（如 "login" / "email"）。
    label: &'static str,
    /// 窗口内允许的最大请求数。
    max: i64,
    /// 计数窗口长度。
    window: Duration,
    /// 窗口算法，默认滑动窗口。
    strategy: RedisWindow,
}

impl RedisIpRateLimit {
    /// `label` 用于隔离不同端点的计数键；`max` 为窗口内上限；`window` 为窗口长度。
    #[must_use]
    pub fn new(
        cache: &'static RedisCache,
        label: &'static str,
        max: i64,
        window: Duration,
    ) -> Self {
        Self {
            cache,
            label,
            max,
            window,
            strategy: RedisWindow::default(),
        }
    }

    /// 选择窗口算法，支持链式调用。默认 [`RedisWindow::Sliding`]。
    #[must_use]
    pub fn with_window(mut self, strategy: RedisWindow) -> Self {
        self.strategy = strategy;
        self
    }
}

/// 中间件：按 client IP 在 Redis 窗口内计数，超限返回 429。跨实例共享配额。
///
/// 被拒时带上 `Retry-After` 响应头（秒）：客户端据此知道该等多久，而不是立刻重试
/// 把已经过载的端点继续打满。滑动窗口能给出精确到毫秒的等待时长（最老一条记录
/// 何时滑出窗口），固定窗口只能给出整个窗口长度作为保守上界。
///
/// Redis 不可用时错误上抛（fail-closed，宁可拒绝也不放过高频请求）；本应用
/// 会话本就强依赖 Redis，故不额外引入可用性耦合。
pub async fn redis_ip_rate_limit(
    State(state): State<RedisIpRateLimit>,
    ClientIp(ip): ClientIp,
    req: Request,
    next: Next,
) -> Result<Response> {
    let key = format!("rate:{}:{ip}", state.label);
    if let Some(resp) =
        check_redis_rate_limit(state.cache, state.strategy, &key, state.max, state.window).await?
    {
        debug!(target: LOG_TARGET, ip = %ip, label = state.label, "redis ip rate limit hit");
        return Ok(resp);
    }
    Ok(next.run(req).await)
}

/// 基于 Redis 的主体维度限流配置：有主体按 `user:<id>` / `app:<app_id>` 独立计数，
/// 匿名访客回退为 `ip:<ClientIp>`。各分组配额 `<= 0` 表示不限制。
#[derive(Clone)]
pub struct RedisRateLimit {
    cache: &'static RedisCache,
    label: &'static str,
    user_max: i64,
    app_max: i64,
    anonymous_max: i64,
    window: Duration,
    strategy: RedisWindow,
}

impl RedisRateLimit {
    /// 以默认配额（user=600、app=1200、anonymous=120）构造主体维度限流器。
    #[must_use]
    pub fn new(cache: &'static RedisCache, label: &'static str, window: Duration) -> Self {
        Self {
            cache,
            label,
            user_max: 600,
            app_max: 1200,
            anonymous_max: 120,
            window,
            strategy: RedisWindow::default(),
        }
    }

    #[must_use]
    pub fn with_user_max(mut self, max: i64) -> Self {
        self.user_max = max;
        self
    }

    #[must_use]
    pub fn with_app_max(mut self, max: i64) -> Self {
        self.app_max = max;
        self
    }

    #[must_use]
    pub fn with_anonymous_max(mut self, max: i64) -> Self {
        self.anonymous_max = max;
        self
    }

    #[must_use]
    pub fn with_window(mut self, strategy: RedisWindow) -> Self {
        self.strategy = strategy;
        self
    }
}

/// 中间件：按请求主体（User / App，匿名回退 IP）进行跨实例 Redis 速率限制，超限返回 429。
pub async fn redis_rate_limit(
    State(state): State<RedisRateLimit>,
    ClientIp(ip): ClientIp,
    req: Request,
    next: Next,
) -> Result<Response> {
    let (mut parts, body) = req.into_parts();
    let principal = Principal::try_from_parts(&mut parts).await?;
    let req = Request::from_parts(parts, body);

    let (scope, max) = match principal {
        Some(ref p @ Principal::User(_)) => (p.scope_key(), state.user_max),
        Some(ref p @ Principal::App(_)) => (p.scope_key(), state.app_max),
        None => (format!("ip:{ip}"), state.anonymous_max),
    };

    if max <= 0 {
        return Ok(next.run(req).await);
    }

    let key = format!("rate:{}:{scope}", state.label);
    if let Some(resp) =
        check_redis_rate_limit(state.cache, state.strategy, &key, max, state.window).await?
    {
        debug!(target: LOG_TARGET, scope, label = state.label, "redis principal rate limit hit");
        return Ok(resp);
    }
    Ok(next.run(req).await)
}

async fn check_redis_rate_limit(
    cache: &'static RedisCache,
    strategy: RedisWindow,
    key: &str,
    max: i64,
    window: Duration,
) -> Result<Option<Response>> {
    let (allowed, retry_after) = match strategy {
        RedisWindow::Sliding => {
            let status = cache.rate_limit_sliding(key, max, window).await?;
            (status.allowed, status.retry_after)
        }
        RedisWindow::Fixed => {
            // incr 原子自增并在首次设窗口 TTL（见 RedisCache::incr）
            let count = cache.incr(key, 1, Some(window)).await?;
            // 固定窗口拿不到「本主体窗口何时结束」，只能给窗口长度这个上界
            (count <= max, Some(window))
        }
    };

    if allowed {
        return Ok(None);
    }

    let err: BaseError = Error::RateLimited {
        quota: format!("{max}/{}s", window.as_secs()),
    }
    .into();
    // 直接构造响应而非 `Err(..)?`：要在错误响应上补 Retry-After 头。
    // 完整 Error 仍随 into_response 进入 extensions，tracker / 日志不受影响。
    let mut res = err.into_response();
    if let Some(value) = retry_after_header(retry_after) {
        res.headers_mut().insert(header::RETRY_AFTER, value);
    }
    Ok(Some(res))
}

/// 把等待时长渲染成 `Retry-After` 头值（秒，向上取整，至少 1）。
///
/// 规范只接受整秒或 HTTP-date；亚秒等待向上取整到 1 秒——报 `0` 等于邀请客户端
/// 立刻重试，比不给这个头更糟。
fn retry_after_header(retry_after: Option<Duration>) -> Option<HeaderValue> {
    let wait = retry_after?;
    let secs = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
    HeaderValue::from_str(&secs.max(1).to_string()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn header_value(d: Option<Duration>) -> Option<String> {
        retry_after_header(d).map(|v| v.to_str().unwrap_or_default().to_string())
    }

    /// `Retry-After` 只接受整秒，亚秒等待必须向上取整——
    /// 报 0 等于邀请客户端立刻重试，比不给这个头更糟。
    #[test]
    fn retry_after_rounds_up_to_whole_seconds() {
        assert_eq!(
            header_value(Some(Duration::from_millis(1))).as_deref(),
            Some("1")
        );
        assert_eq!(
            header_value(Some(Duration::from_millis(999))).as_deref(),
            Some("1")
        );
        assert_eq!(
            header_value(Some(Duration::from_secs(1))).as_deref(),
            Some("1")
        );
        assert_eq!(
            header_value(Some(Duration::from_millis(1001))).as_deref(),
            Some("2")
        );
        assert_eq!(
            header_value(Some(Duration::from_secs(60))).as_deref(),
            Some("60")
        );
        // 零等待同样至少给 1 秒
        assert_eq!(header_value(Some(Duration::ZERO)).as_deref(), Some("1"));
    }

    #[test]
    fn no_retry_hint_yields_no_header() {
        assert_eq!(header_value(None), None);
    }

    /// 默认必须是滑动窗口：固定窗口在交界处会放行接近两倍配额，
    /// 而这个中间件正是挂在登录 / 发信这类要防爆破的端点上。
    #[test]
    fn default_strategy_is_sliding() {
        assert_eq!(RedisWindow::default(), RedisWindow::Sliding);
    }
}
