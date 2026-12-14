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
use crate::config::{RateLimitConfig, must_get_basic_config, must_get_rate_limit_config};
use crate::metrics::metrics_handler;
use crate::routers::admin::{AdminRouterParams, new_admin_router};
use crate::routers::app::{AppRouterParams, new_app_router};
use crate::routers::common::{CommonRouterParams, ReadinessCheck, new_common_router};
use crate::routers::note::{NoteRouterParams, new_note_router};
use crate::routers::user::{UserRouterParams, new_user_router};
use axum::Router;
use axum::middleware::from_fn_with_state;
use axum::routing::get;
use std::sync::Arc;
use std::time::Duration;
use tibba_error::Error;
use tibba_middleware::{RedisRateLimit, csrf_token, redis_rate_limit};
use tibba_model::ping_db;

type Result<T> = std::result::Result<T, Error>;

/// 构造应用路由树所需的显式参数（供入口与集成测试复用，避免依赖全局配置单例）。
pub struct RouterParams<'a> {
    pub secret: &'a str,
    pub prefix: Option<&'a str>,
    pub rate_limit: RateLimitConfig,
    pub super_admins: &'a [String],
}

/// 按显式参数组装完整 HTTP 路由树。
pub fn new_router_with_params(ctx: &AppCtx, params: RouterParams<'_>) -> Result<Router> {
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
    let admin_router = new_admin_router(AdminRouterParams::new(pool));
    let app_router = new_app_router(AppRouterParams::new(params.secret, pool, cache));
    let note_router = new_note_router(NoteRouterParams::new(pool, cache));
    let user_router = new_user_router(
        UserRouterParams::new(params.secret, pool, cache)
            .with_super_admins(params.super_admins.to_vec()),
    );
    let api_rate_limit = RedisRateLimit::new(cache, "api", Duration::from_secs(60))
        .with_user_max(params.rate_limit.user)
        .with_app_max(params.rate_limit.app)
        .with_anonymous_max(params.rate_limit.anonymous);

    // API 路由挂在可配置的 prefix 下（如 /api）
    let api_router = Router::new()
        .route("/metrics", get(metrics_handler))
        // 前端启动时调用一次拿 CSRF token，后续状态变更请求把 token 放进 X-CSRF-Token header
        .route("/csrf/token", get(csrf_token))
        .nest("/admin", admin_router)
        .nest("/apps", app_router)
        .nest("/notes", note_router)
        .nest("/users", user_router)
        .merge(common_router)
        .layer(from_fn_with_state(api_rate_limit, redis_rate_limit));

    let app = if let Some(prefix) = params.prefix {
        Router::new().nest(prefix, api_router)
    } else {
        api_router
    };

    // dev/test 环境挂载 OpenAPI 文档与 Scalar API Reference；生产环境原样返回。
    let app = crate::openapi::mount_swagger(app, params.prefix);
    // 启用 embed-admin 时在 /admin 挂载运维台 SPA，并校验 API 前缀不与 /admin 冲突。
    crate::admin_web::mount_admin_web(app, params.prefix)
}

/// 使用已初始化的全局 `BasicConfig` 组装完整 HTTP 路由树。
pub fn new_router(ctx: &AppCtx) -> Result<Router> {
    let basic_config = must_get_basic_config();
    new_router_with_params(
        ctx,
        RouterParams {
            secret: &basic_config.secret,
            prefix: basic_config.prefix.as_deref(),
            rate_limit: must_get_rate_limit_config(),
            super_admins: &basic_config.super_admins,
        },
    )
}
