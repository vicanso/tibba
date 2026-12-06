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

//! 后台异步任务队列与定时调度器集成测试。

mod common;

use common::TestApp;
use pretty_assertions::assert_eq;
use sqlx::PgPool;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tibba::jobs::{
    make_redis_try_lock, purge_expired_soft_deleted, register_jobs_and_schedules,
    sample_dead_letter_metrics,
};
use tibba_error::Error as BaseError;
use tibba_model::job::{BoxFuture, Job, JobContext, JobHandler, JobQueue, register_handler, start};
use tibba_runtime::run_scheduler_jobs;

struct RecordingHandler {
    done: Arc<AtomicBool>,
}

impl JobHandler for RecordingHandler {
    fn job_type(&self) -> &'static str {
        "ws7_test_record"
    }

    fn handle(&self, _ctx: JobContext) -> BoxFuture<'_, Result<(), BaseError>> {
        let done = self.done.clone();
        Box::pin(async move {
            done.store(true, Ordering::SeqCst);
            Ok(())
        })
    }
}

struct FailingHandler;

impl JobHandler for FailingHandler {
    fn job_type(&self) -> &'static str {
        "ws7_test_fail"
    }

    fn handle(&self, _ctx: JobContext) -> BoxFuture<'_, Result<(), BaseError>> {
        Box::pin(async move { Err(BaseError::new("boom").with_status(500)) })
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn job_workers_process_ack_and_record_dead_letters(pool: PgPool) {
    common::ensure_test_deps().await;

    let app = TestApp::new(pool).await;
    let done = Arc::new(AtomicBool::new(false));
    register_handler(Arc::new(RecordingHandler { done: done.clone() }));
    register_handler(Arc::new(FailingHandler));

    let queue = JobQueue::new(app.pool);
    queue
        .enqueue(&Job::new(
            "ws7_test_record",
            serde_json::json!({ "ok": true }),
        ))
        .await
        .expect("enqueue ok job");
    queue
        .enqueue(&Job::new("ws7_test_fail", serde_json::json!({})).with_max_attempts(1))
        .await
        .expect("enqueue fail job");

    let workers = start(app.pool, 2);
    let mut processed = false;
    for _ in 0..40 {
        let dead = sample_dead_letter_metrics(app.pool)
            .await
            .expect("dead metrics");
        if done.load(Ordering::SeqCst) && dead == 1 {
            processed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    workers.shutdown(Duration::from_secs(5)).await;

    assert!(
        processed,
        "worker should process success job and move fail job to dead"
    );
    let stats = queue.stats().await.expect("queue stats");
    assert_eq!(stats.pending, 0);
    assert_eq!(stats.dead, 1);
    assert_eq!(
        sample_dead_letter_metrics(app.pool)
            .await
            .expect("dead metrics"),
        1
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn purge_expired_soft_deleted_and_scheduler_singleton_lock(pool: PgPool) {
    common::ensure_test_deps().await;

    let app = TestApp::new(pool).await;

    // 1. 插入三条 apps：活跃、5 天前软删、31 天前软删
    sqlx::query(
        r#"
        INSERT INTO apps (app_id, name, secret_ciphertext, permissions, allowed_ips, status, created_by, deleted_at)
        VALUES
            ('app_active001', 'active', 'cipher', '["note:read"]'::jsonb, '["127.0.0.1/32"]'::jsonb, 1, 1, NULL),
            ('app_recent001', 'recent-del', 'cipher', '["note:read"]'::jsonb, '["127.0.0.1/32"]'::jsonb, 1, 1, NOW() - INTERVAL '5 days'),
            ('app_expired01', 'expired-del', 'cipher', '["note:read"]'::jsonb, '["127.0.0.1/32"]'::jsonb, 1, 1, NOW() - INTERVAL '31 days')
        "#,
    )
    .execute(app.pool)
    .await
    .expect("seed apps");

    let purged = purge_expired_soft_deleted(app.pool)
        .await
        .expect("purge expired");
    assert_eq!(purged, 1);

    let remaining: Vec<String> = sqlx::query_scalar("SELECT app_id FROM apps ORDER BY app_id ASC")
        .fetch_all(app.pool)
        .await
        .expect("query remaining");
    assert_eq!(
        remaining,
        vec!["app_active001".to_string(), "app_recent001".to_string()]
    );

    // 2. 验证 Redis 分布式锁回调只允许第一个竞争者获取锁
    let try_lock = make_redis_try_lock(app.cache);
    assert!(try_lock("cron:test_singleton".to_string(), Duration::from_secs(30)).await);
    assert!(!try_lock("cron:test_singleton".to_string(), Duration::from_secs(30)).await);

    // 3. 验证 cron 注册、调度器启动与显式 shutdown
    register_jobs_and_schedules(app.pool, app.cache).expect("register schedules");
    let mut scheduler = run_scheduler_jobs().await.expect("start scheduler");
    scheduler.shutdown().await.expect("shutdown scheduler");
}
