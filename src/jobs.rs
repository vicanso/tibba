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

//! 应用级异步任务处理器与集群单例 cron 定时任务注册。

use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tibba_cache::RedisCache;
use tibba_error::Error as BaseError;
use tibba_model::job::JobQueue;
use tibba_runtime::{TryLock, register_job_task, singleton_cron_job};
use tracing::{info, warn};

const LOG_TARGET: &str = "tibba:jobs";

type Result<T> = std::result::Result<T, BaseError>;

/// 构造由 `RedisCache::lock` 驱动的集群单例任务分布式锁回调（Redis 异常时返回 `false` 跳过执行）。
#[must_use]
pub fn make_redis_try_lock(cache: &'static RedisCache) -> TryLock {
    Arc::new(move |key: String, ttl: Duration| {
        Box::pin(async move {
            match cache.lock(&key, Some(ttl)).await {
                Ok(acquired) => acquired,
                Err(e) => {
                    warn!(target: LOG_TARGET, key, error = %e, "acquire scheduler lock failed");
                    false
                }
            }
        })
    })
}

/// 清理超过 30 天的已软删除历史记录，返回本次硬删除总数。
pub async fn purge_expired_soft_deleted(pool: &PgPool) -> Result<u64> {
    let apps_deleted = sqlx::query(
        "DELETE FROM apps \
         WHERE deleted_at IS NOT NULL AND deleted_at < NOW() - INTERVAL '30 days'",
    )
    .execute(pool)
    .await
    .map_err(|source| tibba_model::Error::Sqlx { source })?
    .rows_affected();

    Ok(apps_deleted)
}

/// 采集当前死信任务数并写入 metrics gauge（`job_queue_depth{status="dead"}`）。
pub async fn sample_dead_letter_metrics(pool: &'static PgPool) -> Result<i64> {
    JobQueue::new(pool).report_dead_job_metrics().await
}

/// 注册所有后台任务处理器与单例 cron 定时任务，须在 `start` / `run_scheduler_jobs` 之前调用。
pub fn register_jobs_and_schedules(
    pool: &'static PgPool,
    cache: &'static RedisCache,
) -> Result<()> {
    let lock = make_redis_try_lock(cache);

    let purge_job = singleton_cron_job(
        "0 0 3 * * *",
        lock.clone(),
        "cron:purge_expired_soft_deleted",
        Duration::from_secs(3600),
        move || async move {
            match purge_expired_soft_deleted(pool).await {
                Ok(deleted) => {
                    info!(target: LOG_TARGET, deleted, "purged expired soft-deleted records");
                }
                Err(e) => {
                    warn!(target: LOG_TARGET, error = %e, "purge expired soft-deleted records failed");
                }
            }
        },
    )?;
    register_job_task("purge_expired_soft_deleted", purge_job);

    let dead_metrics_job = singleton_cron_job(
        "0 0 * * * *",
        lock,
        "cron:sample_dead_letter_metrics",
        Duration::from_secs(600),
        move || async move {
            match sample_dead_letter_metrics(pool).await {
                Ok(dead) => {
                    info!(target: LOG_TARGET, dead, "sampled dead job metrics");
                }
                Err(e) => {
                    warn!(target: LOG_TARGET, error = %e, "sample dead job metrics failed");
                }
            }
        },
    )?;
    register_job_task("sample_dead_letter_metrics", dead_metrics_job);

    Ok(())
}
