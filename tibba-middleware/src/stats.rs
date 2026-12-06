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

use super::{ClientIp, LOG_TARGET, RequestId};
use axum::extract::Request;
use axum::extract::State;
use axum::middleware::Next;
use axum::response::Response;
use metrics::counter;
use scopeguard::defer;
use std::borrow::Cow;
use std::sync::Arc;
use tibba_error::Error;
use tibba_runtime::{AppState, CTX};
use tibba_util::get_header_value;
use tracing::{debug, info};
use urlencoding::decode;

/// 累计 HTTP 请求数，按响应状态分桶。
/// 与 `http_inflight` 一同覆盖了原 `total_requests` / `error_requests` /
/// `peak_processing` 三个字段的统计需求。
const METRIC_HTTP_REQUESTS_TOTAL: &str = "http_requests_total";

/// 把状态码归一化为低基数桶，避免标签爆炸：
/// 1xx / 2xx / 3xx → "ok"；4xx / 5xx → "error"；其它 → "other"。
fn status_bucket(status: u16) -> &'static str {
    match status {
        100..=399 => "ok",
        400..=599 => "error",
        _ => "other",
    }
}

// Custom Result type for error handling
type Result<T> = std::result::Result<T, Error>;

/// Statistics middleware that logs request/response information
///
/// This middleware captures and logs:
/// - Request metadata (URI, method, headers)
/// - Client information (IP, forwarded headers)
/// - Response status and timing
/// - Error details when applicable
/// - Processing statistics
///
/// # Arguments
/// * `State(state)` - Application state for processing stats
/// * `ClientIp(ip)` - Client IP address
/// * `req` - The incoming request
/// * `next` - The next middleware in the chain
pub async fn stats(
    State(state): State<&AppState>,
    ClientIp(ip): ClientIp,
    req: Request,
    next: Next,
) -> Result<Response> {
    // Log middleware entry
    debug!(target: LOG_TARGET, "--> stats");
    // Ensure exit logging happens even if processing panics
    defer!(debug!(target: LOG_TARGET, "<-- stats"););

    // Decode URI for logging (handles URL-encoded characters)
    let uri_str = req.uri().to_string();
    let uri: Cow<str> = decode(&uri_str).unwrap_or(Cow::from(&uri_str));
    let request_id = req
        .extensions()
        .get::<RequestId>()
        .map(|r| r.0.clone())
        .unwrap_or_default();

    // Collect request information
    let method = req.method().clone();
    let headers = req.headers();
    let x_forwarded_for = get_header_value(headers, "X-Forwarded-For")
        .unwrap_or_default()
        .to_string();
    let referrer = get_header_value(headers, "Referer")
        .unwrap_or_default()
        .to_string();
    let user_agent = get_header_value(headers, "User-Agent")
        .unwrap_or_default()
        .to_string();

    // Process the request
    let res = next.run(req).await;
    let status = res.status().as_u16();
    let ctx = CTX.try_with(Arc::clone).ok();
    let device_id = ctx.as_deref().map_or("", |c| c.device_id.as_str());
    let trace_id = ctx.as_deref().map_or("", |c| c.trace_id.as_str());
    let account = ctx.as_deref().map(|c| c.get_account());
    let account_str = account.as_deref().map_or("", String::as_str);
    let app_id = ctx.as_deref().map(|c| c.get_app_id());
    let app_id_str = app_id.as_deref().map_or("", String::as_str);
    let elapsed = ctx.as_deref().map_or(0, |c| c.elapsed_ms());

    // 累计请求数，按桶记录以保持标签低基数
    counter!(METRIC_HTTP_REQUESTS_TOTAL, "status" => status_bucket(status)).increment(1);

    // Extract error message for 4xx/5xx responses
    let message = if status >= 400 {
        // 从 response extensions 中提取错误信息
        res.extensions()
            .get::<Error>()
            .map(|err| err.message().to_string())
    } else {
        None
    };

    // Log comprehensive request/response information
    info!(
        target: LOG_TARGET,
        request_id = request_id.as_str(),
        device_id,                               // Device identification
        trace_id,                                // Request trace ID
        account = account_str,                   // Account ID
        app_id = app_id_str,                     // App credential ID
        ip = %ip,                                // Client IP
        processing = state.get_processing(),     // Current processing count
        x_forwarded_for,                         // Forwarded IP chain
        referrer,                                // Request referrer
        user_agent,                              // Client user agent
        method = %method,                        // HTTP method
        uri = uri.as_ref(),                      // Request URI
        status,                                  // Response status code
        elapsed,                                 // Request processing time (ms)
        error = message,                         // Error message if any
    );

    Ok(res)
}
