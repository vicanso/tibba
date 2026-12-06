mod common;

use axum::http::StatusCode;
use sqlx::PgPool;
use std::time::Duration;

#[tokio::test]
async fn deps_preflight() {
    common::ensure_test_deps().await;
}

#[sqlx::test(migrations = "./migrations")]
async fn healthz_and_readyz_succeed_against_real_deps(pool: PgPool) {
    let app = common::TestApp::new(pool).await;

    let health = app.get("/api/healthz").await;
    assert_eq!(health.status(), StatusCode::OK);
    assert_eq!(common::TestApp::text_body(health).await, "ok");

    let ready = app.get("/api/readyz").await;
    assert_eq!(ready.status(), StatusCode::OK);
    assert_eq!(common::TestApp::text_body(ready).await, "ready");
}

#[sqlx::test(migrations = "./migrations")]
async fn redis_prefixes_isolate_concurrent_tests(pool_a: PgPool) {
    let app_a = common::TestApp::new(pool_a).await;
    let app_b_cache = tibba_cache::RedisCache::new(app_a.cache.client())
        .with_prefix(format!("test:{}:", tibba_util::uuid()));

    app_a
        .cache
        .set("probe", "val-a", Some(Duration::from_secs(30)))
        .await
        .expect("set a");
    let from_b: Option<String> = app_b_cache.get("probe").await.expect("get b");
    assert_eq!(from_b, None);

    let from_a: Option<String> = app_a.cache.get("probe").await.expect("get a");
    assert_eq!(from_a.as_deref(), Some("val-a"));
}
