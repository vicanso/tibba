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

//! 主应用 HTTP 路由装配。

use crate::app_ctx::AppCtx;
use crate::config::must_get_basic_config;
use crate::metrics::metrics_handler;
use crate::routers::common::{CommonRouterParams, ReadinessCheck, new_common_router};
use crate::routers::user::{UserRouterParams, new_user_router};
use axum::Router;
use axum::routing::get;
use std::sync::Arc;
use tibba_error::Error;
use tibba_middleware::csrf_token;
use tibba_model::ping_db;

type Result<T> = std::result::Result<T, Error>;

/// 组装完整 HTTP 路由树。
pub fn new_router(ctx: &AppCtx) -> Result<Router> {
    let basic_config = must_get_basic_config();
    let pool = ctx.pool;
    let cache = ctx.cache;
    let state = ctx.state;

    // readiness 深检：探测数据库与 Redis，任一不可达由 /readyz 返回 503，K8s 仅摘流量不重启 Pod。
    let readiness: ReadinessCheck = Arc::new(move || {
        Box::pin(async move {
            ping_db(pool).await?;
            cache.ping().await?;
            Ok(())
        })
    });

    let common_router = new_common_router(CommonRouterParams::new(state).with_readiness(readiness));
    let user_router = new_user_router(UserRouterParams::new(&basic_config.secret, pool, cache));

    // API 路由挂在可配置的 prefix 下（如 /api）
    let api_router = Router::new()
        .route("/metrics", get(metrics_handler))
        // 前端启动时调用一次拿 CSRF token，后续状态变更请求把 token 放进 X-CSRF-Token header
        .route("/csrf/token", get(csrf_token))
        .nest("/users", user_router)
        .merge(common_router);

    let app = if let Some(prefix) = &basic_config.prefix {
        Router::new().nest(prefix, api_router)
    } else {
        api_router
    };

    // dev/test 环境挂载 OpenAPI 文档与 Scalar API Reference；生产环境原样返回。
    Ok(crate::openapi::mount_swagger(
        app,
        basic_config.prefix.as_deref(),
    ))
}
