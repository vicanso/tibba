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

//! 应用级共享依赖容器（显式初始化、零隐式注册）。
//!
//! 启动期调用 [`init`] 按明确顺序初始化：
//! `AppState` -> `PgPool`（含 `./migrations` 自动迁移）-> `RedisClient` / `RedisCache`。

use crate::config::{must_get_basic_config, must_get_config};
use sqlx::PgPool;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tibba_cache::{RedisCache, RedisClient, RedisCmdStat, new_redis_client};
use tibba_error::Error;
use tibba_model::sql::{PoolStat, new_pg_pool};
use tibba_runtime::AppState;
use tracing::{error, info};

type Result<T, E = Error> = std::result::Result<T, E>;

const FALLBACK_SLOW_CMD_THRESHOLD: Duration = Duration::from_millis(200);

static APP_STATE: OnceLock<AppState> = OnceLock::new();
static DB_POOL: OnceLock<PgPool> = OnceLock::new();
static REDIS_CLIENT: OnceLock<RedisClient> = OnceLock::new();
static REDIS_CACHE: OnceLock<RedisCache> = OnceLock::new();
static APP_CTX: OnceLock<AppCtx> = OnceLock::new();

/// 应用级共享依赖集合，由 [`init`] 构造并在进程生命周期内以 `'static` 引用共享。
#[derive(Clone, Copy)]
pub struct AppCtx {
    /// 运行态（并发上限、版本、running 标志）
    pub state: &'static AppState,
    /// PostgreSQL 连接池
    pub pool: &'static PgPool,
    /// Redis 缓存客户端
    pub cache: &'static RedisCache,
}

fn redis_cmd_stat(stat: RedisCmdStat) {
    let elapsed = stat.elapsed.as_millis();
    if let Some(error) = stat.error {
        error!(
            target: "tibba:redis",
            cmd = stat.cmd,
            elapsed,
            intentional_block = stat.intentional_block,
            error = error,
            "redis error cmd"
        );
        return;
    }
    if stat.intentional_block {
        return;
    }
    let threshold = REDIS_CLIENT
        .get()
        .map_or(FALLBACK_SLOW_CMD_THRESHOLD, RedisClient::slow_cmd_threshold);
    if stat.elapsed > threshold {
        info!(
            target: "tibba:redis",
            cmd = stat.cmd,
            elapsed,
            threshold = threshold.as_millis(),
            "redis slow cmd"
        );
    }
}

/// 显式初始化全局运行时状态、数据库（自动运行迁移）与 Redis 缓存。
pub async fn init() -> Result<&'static AppCtx> {
    if let Some(ctx) = APP_CTX.get() {
        return Ok(ctx);
    }

    let app_config = must_get_config();
    let basic_config = must_get_basic_config();

    let state_val = AppState::new(basic_config.commit_id.clone())
        .with_processing_limit(basic_config.processing_limit)
        .with_name("tibba")
        .with_version(env!("CARGO_PKG_VERSION"));
    let _ = APP_STATE.set(state_val);
    let state = APP_STATE
        .get()
        .ok_or_else(|| Error::new("app state init failed").with_category("app_ctx"))?;

    // PostgreSQL + 自动迁移
    let pool_stat = Arc::new(PoolStat::default());
    let pool_val = new_pg_pool(&app_config.sub_config("database"), Some(pool_stat)).await?;
    sqlx::migrate!("./migrations")
        .run(&pool_val)
        .await
        .map_err(|e| {
            Error::new(format!("run migrations fail: {e}"))
                .with_category("sql")
                .with_sub_category("migrate")
                .with_exception(true)
        })?;
    let _ = DB_POOL.set(pool_val);
    let pool = DB_POOL
        .get()
        .ok_or_else(|| Error::new("db pool init failed").with_category("sql"))?;

    // Redis 连接与 ping 预检
    let client_val =
        new_redis_client(&app_config.sub_config("redis"))?.with_stat_callback(&redis_cmd_stat);
    let _ = REDIS_CLIENT.set(client_val);
    let client = REDIS_CLIENT
        .get()
        .ok_or_else(|| Error::new("redis client init failed").with_category("redis"))?;
    let _ = REDIS_CACHE.set(RedisCache::new(client));
    let cache = REDIS_CACHE
        .get()
        .ok_or_else(|| Error::new("redis cache init failed").with_category("redis"))?;
    cache.ping().await?;

    let ctx = AppCtx { state, pool, cache };
    let _ = APP_CTX.set(ctx);
    APP_CTX
        .get()
        .ok_or_else(|| Error::new("app ctx init failed").with_category("app_ctx"))
}

/// 优雅关闭各底层连接池；业务清理钩子（`run_after_tasks`）应在此前由调用方执行完毕。
pub async fn shutdown(ctx: &AppCtx) {
    ctx.state.stop();
    if let Some(client) = REDIS_CLIENT.get() {
        client.close();
    }
    ctx.pool.close().await;
}
