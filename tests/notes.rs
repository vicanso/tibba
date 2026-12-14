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

//! 示例资源 `Note` 集成测试（User Cookie / Bearer / AppSigner、`Idempotency-Key`、事务性入队与回滚）。

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use axum_extra::extract::cookie::Key;
use common::{TEST_SECRET, TestApp, new_test_redis_client};
use pretty_assertions::assert_eq;
use sqlx::PgPool;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tibba::app_ctx::AppCtx;
use tibba::config::RateLimitConfig;
use tibba::jobs::{JOB_NOTE_CREATED, purge_expired_soft_deleted, register_note_handler};
use tibba::models::app::build_app_auth_state;
use tibba::models::note::insert_note_tx;
use tibba::models::user::{ROLE_ADMIN, UserModel};
use tibba::router::{RouterParams, new_router_with_params};
use tibba_auth::SessionParams;
use tibba_cache::RedisCache;
use tibba_middleware::{
    IDEMPOTENCY_HEADER, MiddlewareOptions, MiddlewareStackParams, REPLAY_HEADER,
    apply_middleware_stack,
};
use tibba_model::job::{Job, JobQueue, start};
use tibba_request::{ClientBuilder, Params};
use tibba_runtime::AppState;
use tibba_util::{sha256, uuid};

async fn spawn_notes_server(pool: PgPool) -> (String, TestApp) {
    let prefix = format!("test:{}:", uuid());
    let cache = RedisCache::new(new_test_redis_client()).with_prefix(prefix);
    cache.ping().await.expect("redis ping");

    let pool: &'static PgPool = Box::leak(Box::new(pool));
    let cache: &'static RedisCache = Box::leak(Box::new(cache));
    let state_val = AppState::new("test-commit")
        .with_name("tibba")
        .with_version(env!("CARGO_PKG_VERSION"));
    state_val.run();
    let state: &'static AppState = Box::leak(Box::new(state_val));

    let ctx = AppCtx { state, pool, cache };
    let router: Router = new_router_with_params(
        &ctx,
        RouterParams {
            secret: TEST_SECRET,
            prefix: Some("/api"),
            rate_limit: RateLimitConfig::default(),
            super_admins: &[],
        },
    )
    .expect("build router");

    let key = Key::from(&[0x42u8; 64]);
    let session_params = Arc::new(
        SessionParams::new(key)
            .with_cookie("tibba_web")
            .with_ttl(3600)
            .with_max_renewal(5),
    );
    let app_auth = build_app_auth_state(pool, cache, TEST_SECRET);
    let stack_params = MiddlewareStackParams::new(state, cache, session_params.clone())
        .with_options(MiddlewareOptions::default().with_otel(false))
        .with_app_auth(app_auth);
    let app_router = apply_middleware_stack(router, stack_params);
    let serve_router = app_router.clone();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("local addr");
    tokio::spawn(async move {
        axum::serve(
            listener,
            serve_router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .expect("serve");
    });

    let app = TestApp {
        router: app_router,
        pool,
        cache,
        state,
        session_params,
    };
    (format!("http://{addr}"), app)
}

#[sqlx::test(migrations = "./migrations")]
async fn notes_crud_principals_idempotency_and_job_enqueue(pool: PgPool) {
    common::ensure_test_deps().await;

    let (base_url, app) = spawn_notes_server(pool).await;
    let plain = ClientBuilder::new("plain")
        .with_base_url(&base_url)
        .build()
        .expect("plain client");

    let user_pwd = sha256(b"NoteUser123!");
    let admin_pwd = sha256(b"NoteAdmin123!");
    app.register_user("note_user", &user_pwd).await;
    app.register_user("note_admin", &admin_pwd).await;
    UserModel::new()
        .grant_role_by_account(app.pool, "note_admin", ROLE_ADMIN)
        .await
        .expect("grant admin");

    let sid_cookie = app.login_cookie("note_user", &user_pwd).await;
    let (user_bearer, _) = app.login_bearer("note_user", &user_pwd).await;
    let (admin_bearer, _) = app.login_bearer("note_admin", &admin_pwd).await;

    // 1. 访客调用 -> 401
    assert_eq!(
        app.get("/api/notes").await.status(),
        StatusCode::UNAUTHORIZED
    );

    // 2. Cookie 用户创建 + 查询（必须带 CSRF）
    let (csrf_cookie, csrf_token) = app.fetch_csrf().await;
    let combined_cookie = format!("{sid_cookie}; {csrf_cookie}");
    let cookie_create = app
        .json_request(
            Method::POST,
            "/api/notes",
            &serde_json::json!({
                "title": "  Cookie Note 100%  ",
                "content": "created via cookie",
            }),
            &[
                (header::COOKIE.as_str(), &combined_cookie),
                ("X-CSRF-Token", &csrf_token),
            ],
        )
        .await;
    assert_eq!(cookie_create.status(), StatusCode::CREATED);
    let cookie_note = TestApp::json_body(cookie_create).await;
    let cookie_note_id = cookie_note["id"].as_i64().expect("id");
    assert_eq!(cookie_note["title"], "Cookie Note 100%");
    assert!(
        cookie_note["created_by"]
            .as_str()
            .expect("created_by")
            .starts_with("user:")
    );

    // 3. 验证 validator 拒绝空白标题（400）
    let blank_resp = app
        .json_request(
            Method::POST,
            "/api/notes",
            &serde_json::json!({ "title": "   " }),
            &[(
                header::AUTHORIZATION.as_str(),
                &format!("Bearer {user_bearer}"),
            )],
        )
        .await;
    assert_eq!(blank_resp.status(), StatusCode::BAD_REQUEST);

    // 4. Bearer 用户重复 POST 同一 Idempotency-Key -> 重放且仅插入 1 条 notes 与 1 条 jobs
    let idem_hdr = "note-idem-001";
    let bearer_payload = serde_json::json!({
        "title": "Bearer Note Alpha",
        "content": "body",
    });
    let r1 = plain
        .execute(
            Params::new(Method::POST, "/api/notes")
                .with_bearer_auth(&user_bearer)
                .with_header(IDEMPOTENCY_HEADER, idem_hdr.parse().expect("hdr"))
                .with_body(&bearer_payload),
        )
        .await
        .expect("bearer post 1");
    assert_eq!(r1.status, 201);
    assert!(r1.headers.get(REPLAY_HEADER).is_none());

    let r2 = plain
        .execute(
            Params::new(Method::POST, "/api/notes")
                .with_bearer_auth(&user_bearer)
                .with_header(IDEMPOTENCY_HEADER, idem_hdr.parse().expect("hdr"))
                .with_body(&bearer_payload),
        )
        .await
        .expect("bearer post 2");
    assert_eq!(r2.status, 201);
    assert_eq!(
        r2.headers.get(REPLAY_HEADER).and_then(|v| v.to_str().ok()),
        Some("1")
    );
    assert_eq!(r1.body, r2.body);

    // 5. 创建两个 App：一个同时有 read/write，另一个只有 note:read
    let rw_app_payload = serde_json::json!({
        "name": "note-rw",
        "permissions": ["note:read", "note:write"],
        "allowed_ips": ["127.0.0.1/32"],
    });
    let rw_raw = plain
        .execute(
            Params::new(Method::POST, "/api/apps")
                .with_bearer_auth(&admin_bearer)
                .with_body(&rw_app_payload),
        )
        .await
        .expect("create rw app");
    assert_eq!(rw_raw.status, 201);
    let rw_json: serde_json::Value = serde_json::from_slice(&rw_raw.body).expect("json");
    let rw_client = ClientBuilder::new("note-rw")
        .with_base_url(&base_url)
        .with_app_signer(
            rw_json["app_id"].as_str().expect("id"),
            rw_json["app_secret"].as_str().expect("sec"),
        )
        .build()
        .expect("rw client");

    let ro_app_payload = serde_json::json!({
        "name": "note-ro",
        "permissions": ["note:read"],
        "allowed_ips": ["127.0.0.1/32"],
    });
    let ro_raw = plain
        .execute(
            Params::new(Method::POST, "/api/apps")
                .with_bearer_auth(&admin_bearer)
                .with_body(&ro_app_payload),
        )
        .await
        .expect("create ro app");
    let ro_json: serde_json::Value = serde_json::from_slice(&ro_raw.body).expect("json");
    let ro_client = ClientBuilder::new("note-ro")
        .with_base_url(&base_url)
        .with_app_signer(
            ro_json["app_id"].as_str().expect("id"),
            ro_json["app_secret"].as_str().expect("sec"),
        )
        .build()
        .expect("ro client");

    // note:read-only 应用 GET 成功、POST 被拒 403
    let ro_list = ro_client
        .execute(Params::new(Method::GET, "/api/notes"))
        .await
        .expect("ro list");
    assert_eq!(ro_list.status, 200);
    let ro_write_body = serde_json::json!({ "title": "denied" });
    let ro_post = ro_client
        .execute(Params::new(Method::POST, "/api/notes").with_body(&ro_write_body))
        .await
        .expect("ro post");
    assert_eq!(ro_post.status, 403);

    // 6. AppSigner CRUD（创建、LIKE 转义搜索、排序、更新、软删除）
    let app_note_body = serde_json::json!({
        "title": "App Note Special",
        "content": "v1",
    });
    let app_created = rw_client
        .execute(Params::new(Method::POST, "/api/notes").with_body(&app_note_body))
        .await
        .expect("app create");
    assert_eq!(app_created.status, 201);
    let app_note: serde_json::Value = serde_json::from_slice(&app_created.body).expect("json");
    let app_note_id = app_note["id"].as_i64().expect("id");
    assert_eq!(
        app_note["created_by"],
        format!("app:{}", rw_json["app_id"].as_str().expect("id"))
    );

    // ESCAPE '\' 验证：`100%` 只匹配 Cookie Note 100%，不会当通配符匹配其它行
    let filtered = rw_client
        .execute(Params::new(
            Method::GET,
            "/api/notes?keyword=100%25&order_by=-id&page=1&limit=10",
        ))
        .await
        .expect("filtered list");
    assert_eq!(filtered.status, 200);
    let filtered_json: serde_json::Value = serde_json::from_slice(&filtered.body).expect("json");
    assert_eq!(filtered_json["count"], 1);
    assert_eq!(filtered_json["notes"][0]["id"], cookie_note_id);

    // 更新与详情
    let patch_body = serde_json::json!({ "title": "App Note Updated", "content": "v2" });
    let patched = rw_client
        .execute(
            Params::new(Method::PATCH, &format!("/api/notes/{app_note_id}")).with_body(&patch_body),
        )
        .await
        .expect("patch");
    assert_eq!(patched.status, 200);
    let fetched = rw_client
        .execute(Params::new(
            Method::GET,
            &format!("/api/notes/{app_note_id}"),
        ))
        .await
        .expect("get");
    assert_eq!(fetched.status, 200);
    let fetched_json: serde_json::Value = serde_json::from_slice(&fetched.body).expect("json");
    assert_eq!(fetched_json["title"], "App Note Updated");

    // 软删除 -> 204，再查返回 404
    let deleted = rw_client
        .execute(Params::new(
            Method::DELETE,
            &format!("/api/notes/{app_note_id}"),
        ))
        .await
        .expect("delete");
    assert_eq!(deleted.status, 204);
    let after_del = rw_client
        .execute(Params::new(
            Method::GET,
            &format!("/api/notes/{app_note_id}"),
        ))
        .await
        .expect("get deleted");
    assert_eq!(after_del.status, 404);

    // Bearer 请求 DELETE 验证（无需 CSRF）
    let bearer_del = app
        .send(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!("/api/notes/{cookie_note_id}"))
                .header(header::AUTHORIZATION, format!("Bearer {user_bearer}"))
                .body(Body::empty())
                .expect("del req"),
        )
        .await;
    assert_eq!(bearer_del.status(), StatusCode::NO_CONTENT);

    // 7. 验证总共 3 条 notes（Cookie + Bearer幂等重放1条 + AppSigner），jobs 也有 3 条 note_created
    let total_notes: i64 = sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM notes")
        .fetch_one(app.pool)
        .await
        .expect("count notes");
    assert_eq!(total_notes, 3);

    let total_jobs: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM jobs WHERE job_type = $1")
            .bind(JOB_NOTE_CREATED)
            .fetch_one(app.pool)
            .await
            .expect("count jobs");
    assert_eq!(total_jobs, 3);

    // 8. 启动 worker 消费 note_created 任务
    register_note_handler(app.cache);
    let workers = start(app.pool, 2);
    let mut drained = false;
    for _ in 0..40 {
        let stats = JobQueue::new(app.pool).stats().await.expect("stats");
        if stats.pending == 0 && stats.running == 0 {
            drained = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    workers.shutdown(Duration::from_secs(5)).await;
    assert!(drained, "all note_created jobs should be consumed");

    // 9. 验证 purge_expired_soft_deleted 也会清理超过 30 天的 notes 软删除记录
    sqlx::query("UPDATE notes SET deleted_at = NOW() - INTERVAL '31 days' WHERE id = $1")
        .bind(app_note_id)
        .execute(app.pool)
        .await
        .expect("backdate deleted_at");
    let purged = purge_expired_soft_deleted(app.pool)
        .await
        .expect("purge notes");
    assert_eq!(purged, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn note_and_job_roll_back_together_on_tx_abort(pool: PgPool) {
    common::ensure_test_deps().await;

    let pool: &'static PgPool = Box::leak(Box::new(pool));
    let mut tx = pool.begin().await.expect("begin tx");
    let note = insert_note_tx(&mut tx, "Rolled Back", "never committed", "user:99")
        .await
        .expect("insert tx");
    JobQueue::new(pool)
        .enqueue_tx(
            &mut tx,
            &Job::new(JOB_NOTE_CREATED, serde_json::json!({ "note_id": note.id })),
        )
        .await
        .expect("enqueue tx");
    tx.rollback().await.expect("rollback");

    let notes_count: i64 = sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM notes")
        .fetch_one(pool)
        .await
        .expect("notes count");
    let jobs_count: i64 = sqlx::query_scalar("SELECT COUNT(*)::BIGINT FROM jobs")
        .fetch_one(pool)
        .await
        .expect("jobs count");
    assert_eq!(notes_count, 0);
    assert_eq!(jobs_count, 0);
}
