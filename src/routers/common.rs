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

//! 公共健康探针路由：`/healthz` 与 `/readyz`。

use axum::Router;
use axum::extract::State;
use axum::routing::get;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tibba_error::Error as BaseError;
use tibba_runtime::AppState;
use tokio::time::timeout;
use tracing::warn;
use utoipa::OpenApi;

type Result<T, E = BaseError> = std::result::Result<T, E>;

/// 该模块所有日志事件的 tracing target。
/// 可通过 `RUST_LOG=tibba:router:common=info`（或 `debug`）进行过滤。
const LOG_TARGET: &str = "tibba:router:common";

/// 错误分类标识，用于区分本路由模块产生的错误。
const ERROR_CATEGORY: &str = "common_router";

/// readiness 探针超时；超过即视为未就绪，K8s 会摘流量但**不**重启 Pod。
const READINESS_TIMEOUT: Duration = Duration::from_secs(2);

/// readiness 回调的 Future 类型。成功表示依赖可用，错误会被记录到响应。
pub type ReadinessFuture = Pin<Box<dyn Future<Output = Result<()>> + Send + 'static>>;
/// readiness 回调签名：无参，返回 [`ReadinessFuture`]。
/// 由调用方通过 [`CommonRouterParams::with_readiness`] 注入，通常包含 DB / Redis
/// 等外部依赖的轻量探活；未注入时 `/readyz` 仅检查 `state.is_running()`。
pub type ReadinessCheck = Arc<dyn Fn() -> ReadinessFuture + Send + Sync>;

/// Liveness 探针：仅检查应用自身是否处于运行态，**不**做任何外部 I/O。
/// K8s 失败时会重启 Pod，因此这里必须保持轻量、绝不依赖下游。
#[utoipa::path(
    get,
    path = "/healthz",
    tag = "common",
    responses(
        (status = 200, description = "服务存活", body = String),
        (status = 503, description = "服务未处于运行态")
    )
)]
async fn healthz(State(state): State<&'static AppState>) -> Result<&'static str> {
    if !state.is_running() {
        return Err(BaseError::new("server is not running")
            .with_category(ERROR_CATEGORY)
            .with_status(503));
    }
    Ok("ok")
}

/// Readiness 探针：先确认应用运行态，再调用注入的 readiness 回调（如 ping db / cache）；
/// 超时或失败均返回 503，由 K8s 摘流量但不重启 Pod。
#[utoipa::path(
    get,
    path = "/readyz",
    tag = "common",
    responses(
        (status = 200, description = "依赖就绪", body = String),
        (status = 503, description = "未运行 / 依赖检查失败 / 超时")
    )
)]
async fn readyz(
    State((state, check)): State<(&'static AppState, Option<ReadinessCheck>)>,
) -> Result<&'static str> {
    if !state.is_running() {
        return Err(BaseError::new("server is not running")
            .with_category(ERROR_CATEGORY)
            .with_status(503));
    }
    let Some(check) = check else {
        // 没有注入依赖检查时，readiness 与 liveness 等价
        return Ok("ready");
    };
    match timeout(READINESS_TIMEOUT, check()).await {
        Ok(Ok(())) => Ok("ready"),
        Ok(Err(err)) => {
            warn!(target: LOG_TARGET, error = %err, "readiness check failed");
            Err(BaseError::new(format!("readiness check failed: {err}"))
                .with_category(ERROR_CATEGORY)
                .with_status(503))
        }
        Err(_) => {
            warn!(
                target: LOG_TARGET,
                timeout_secs = READINESS_TIMEOUT.as_secs(),
                "readiness check timed out"
            );
            Err(BaseError::new(format!(
                "readiness check timed out after {}s",
                READINESS_TIMEOUT.as_secs()
            ))
            .with_category(ERROR_CATEGORY)
            .with_status(503))
        }
    }
}

/// 构建公共路由所需的参数。
pub struct CommonRouterParams {
    /// 全局应用状态
    state: &'static AppState,
    /// readiness 回调；`None` 时 `/readyz` 仅检查应用运行态。
    readiness: Option<ReadinessCheck>,
}

impl CommonRouterParams {
    /// 以必填的全局运行时状态构造公共路由参数。
    #[must_use]
    pub fn new(state: &'static AppState) -> Self {
        Self {
            state,
            readiness: None,
        }
    }

    /// 注入 readiness 探活回调，支持链式调用。
    #[must_use]
    pub fn with_readiness(mut self, readiness: ReadinessCheck) -> Self {
        self.readiness = Some(readiness);
        self
    }
}

/// 创建公共路由，包含以下端点：
/// - `GET /healthz` — Liveness 探针（仅检查 `AppState`，失败由 K8s 重启 Pod）
/// - `GET /readyz` — Readiness 探针（含依赖检查，2s 超时，失败由 K8s 摘流量）
pub fn new_common_router(params: CommonRouterParams) -> Router {
    Router::new()
        .route("/healthz", get(healthz).with_state(params.state))
        .route(
            "/readyz",
            get(readyz).with_state((params.state, params.readiness)),
        )
}

/// 本路由模块的 OpenAPI 文档片段。
#[derive(OpenApi)]
#[openapi(
    paths(healthz, readyz),
    tags((name = "common", description = "健康探针"))
)]
struct CommonApiDoc;

/// 返回 common 路由的 OpenAPI 文档片段，供全局文档合并。
pub fn openapi() -> utoipa::openapi::OpenApi {
    CommonApiDoc::openapi()
}
