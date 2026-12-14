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

//! 系统管理路由（`/api/admin/*`）集成测试：用户管理、角色与状态变更即时撤销会话、su 与自我保护、死信任务概览/列表/重放/清除。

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
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use tibba::app_ctx::AppCtx;
use tibba::config::RateLimitConfig;
use tibba::models::app::build_app_auth_state;
use tibba::models::user::{ROLE_ADMIN, ROLE_SUPER_ADMIN, UserModel};
use tibba::router::{RouterParams, new_router_with_params};
use tibba_auth::SessionParams;
use tibba_cache::RedisCache;
use tibba_error::Error as BaseError;
use tibba_middleware::{MiddlewareOptions, MiddlewareStackParams, apply_middleware_stack};
use tibba_model::job::{BoxFuture, Job, JobContext, JobHandler, JobQueue, register_handler, start};
use tibba_request::{ClientBuilder, Params, RawResponse};
use tibba_runtime::AppState;
use tibba_util::{sha256, uuid};

async fn spawn_admin_server(pool: PgPool) -> (String, TestApp) {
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

async fn bearer_get(app: &TestApp, uri: &str, token: &str) -> axum::response::Response {
    let auth = format!("Bearer {token}");
    app.send(
        Request::builder()
            .method(Method::GET)
            .uri(uri)
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .expect("build bearer get"),
    )
    .await
}

async fn bearer_empty(
    app: &TestApp,
    method: Method,
    uri: &str,
    token: &str,
) -> axum::response::Response {
    let auth = format!("Bearer {token}");
    app.send(
        Request::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, &auth)
            .body(Body::empty())
            .expect("build bearer request"),
    )
    .await
}

fn assert_app_request_forbidden(
    res: std::result::Result<RawResponse, tibba_request::Error>,
    expected_sub_category: &str,
) {
    match res {
        Ok(raw) => {
            assert_eq!(raw.status, 403);
            let json: serde_json::Value = serde_json::from_slice(&raw.body).expect("err json");
            assert_eq!(json["sub_category"], expected_sub_category);
        }
        Err(tibba_request::Error::Upstream { status, source, .. }) => {
            assert_eq!(status, 403);
            assert_eq!(source.sub_category(), Some(expected_sub_category));
        }
        other => panic!("expected 403 ({expected_sub_category}), got: {other:?}"),
    }
}

struct FlakyAdminTestHandler {
    should_fail: Arc<AtomicBool>,
    succeeded: Arc<AtomicUsize>,
}

impl JobHandler for FlakyAdminTestHandler {
    fn job_type(&self) -> &'static str {
        "admin_test_flaky"
    }

    fn handle(&self, _ctx: JobContext) -> BoxFuture<'_, Result<(), BaseError>> {
        let should_fail = self.should_fail.clone();
        let succeeded = self.succeeded.clone();
        Box::pin(async move {
            if should_fail.load(Ordering::SeqCst) {
                Err(BaseError::new("simulated failure").with_status(500))
            } else {
                succeeded.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        })
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn admin_user_management_permissions_protections_and_revocation(pool: PgPool) {
    common::ensure_test_deps().await;

    let (base_url, app) = spawn_admin_server(pool).await;
    let plain_client = ClientBuilder::new("plain")
        .with_base_url(&base_url)
        .build()
        .expect("plain client");

    let su_pwd = sha256(b"SuperAdmin123!");
    let su2_pwd = sha256(b"SuperAdmin456!");
    let adm_pwd = sha256(b"AdminUser123!");
    let plain_pwd = sha256(b"PlainUser123!");

    let su_id = app.register_user("su_user", &su_pwd).await;
    let su_other_id = app.register_user("su_other", &su2_pwd).await;
    let adm_id = app.register_user("adm_user", &adm_pwd).await;
    let plain_id = app.register_user("plain_user", &plain_pwd).await;

    let model = UserModel::new();
    model
        .grant_role_by_account(app.pool, "su_user", ROLE_SUPER_ADMIN)
        .await
        .expect("grant su");
    model
        .grant_role_by_account(app.pool, "su_other", ROLE_SUPER_ADMIN)
        .await
        .expect("grant su_other");
    model
        .grant_role_by_account(app.pool, "adm_user", ROLE_ADMIN)
        .await
        .expect("grant admin");

    let (su_bearer, _) = app.login_bearer("su_user", &su_pwd).await;
    let (adm_bearer, _) = app.login_bearer("adm_user", &adm_pwd).await;
    let plain_cookie = app.login_cookie("plain_user", &plain_pwd).await;
    let (plain_bearer, _) = app.login_bearer("plain_user", &plain_pwd).await;

    // 1. 匿名访问 -> 401
    assert_eq!(
        app.get("/api/admin/users").await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        app.get("/api/admin/jobs/stats").await.status(),
        StatusCode::UNAUTHORIZED
    );

    // 2. 普通用户 -> 403
    assert_eq!(
        bearer_get(&app, "/api/admin/users", &plain_bearer)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        bearer_get(&app, "/api/admin/jobs/stats", &plain_bearer)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    // 3. 应用主体即使持有 user:read / job:read 权限，访问 /admin/* 也一律 403
    let app_create = plain_client
        .execute(
            Params::new(Method::POST, "/api/apps")
                .with_bearer_auth(&adm_bearer)
                .with_body(&serde_json::json!({
                    "name": "admin-probe",
                    "permissions": ["user:read", "job:read"],
                    "allowed_ips": ["127.0.0.1/32"],
                })),
        )
        .await
        .expect("create app");
    assert_eq!(app_create.status, 201);
    let app_json: serde_json::Value = serde_json::from_slice(&app_create.body).expect("app json");
    let app_client = ClientBuilder::new("admin-probe")
        .with_base_url(&base_url)
        .with_app_signer(
            app_json["app_id"].as_str().expect("app_id"),
            app_json["app_secret"].as_str().expect("app_secret"),
        )
        .build()
        .expect("app client");
    assert_app_request_forbidden(
        app_client
            .execute(Params::new(Method::GET, "/api/admin/users"))
            .await,
        "app_principal_forbidden",
    );
    assert_app_request_forbidden(
        app_client
            .execute(Params::new(Method::GET, "/api/admin/jobs/stats"))
            .await,
        "app_principal_forbidden",
    );

    // 4. admin 列表、详情与校验
    let list_resp = bearer_get(&app, "/api/admin/users?keyword=plain", &adm_bearer).await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json = TestApp::json_body(list_resp).await;
    assert_eq!(list_json["count"], 1);
    assert_eq!(list_json["users"][0]["account"], "plain_user");
    assert!(list_json["users"][0].get("password").is_none());

    let enabled_resp = bearer_get(&app, "/api/admin/users?status=1", &adm_bearer).await;
    assert_eq!(enabled_resp.status(), StatusCode::OK);
    assert_eq!(TestApp::json_body(enabled_resp).await["count"], 4);

    let disabled_resp = bearer_get(&app, "/api/admin/users?status=0", &adm_bearer).await;
    assert_eq!(disabled_resp.status(), StatusCode::OK);
    assert_eq!(TestApp::json_body(disabled_resp).await["count"], 0);

    assert_eq!(
        bearer_get(&app, "/api/admin/users?status=9", &adm_bearer)
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );

    let detail_resp = bearer_get(&app, &format!("/api/admin/users/{plain_id}"), &adm_bearer).await;
    assert_eq!(detail_resp.status(), StatusCode::OK);
    let detail_json = TestApp::json_body(detail_resp).await;
    assert_eq!(detail_json["account"], "plain_user");
    assert!(detail_json.get("password").is_none());

    assert_eq!(
        bearer_get(&app, "/api/admin/users/999999", &adm_bearer)
            .await
            .status(),
        StatusCode::NOT_FOUND
    );

    // 5. admin 无权改角色，且不能改自己或 su
    let adm_auth = format!("Bearer {adm_bearer}");
    let role_by_adm = app
        .json_request(
            Method::PUT,
            &format!("/api/admin/users/{plain_id}/roles"),
            &serde_json::json!({ "roles": ["admin"] }),
            &[(header::AUTHORIZATION.as_str(), &adm_auth)],
        )
        .await;
    assert_eq!(role_by_adm.status(), StatusCode::FORBIDDEN);

    let self_disable = app
        .json_request(
            Method::PATCH,
            &format!("/api/admin/users/{adm_id}/status"),
            &serde_json::json!({ "status": 0 }),
            &[(header::AUTHORIZATION.as_str(), &adm_auth)],
        )
        .await;
    assert_eq!(self_disable.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        TestApp::json_body(self_disable).await["sub_category"],
        "self_operation_forbidden"
    );

    let self_revoke = bearer_empty(
        &app,
        Method::DELETE,
        &format!("/api/admin/users/{adm_id}/sessions"),
        &adm_bearer,
    )
    .await;
    assert_eq!(self_revoke.status(), StatusCode::FORBIDDEN);

    let disable_su = app
        .json_request(
            Method::PATCH,
            &format!("/api/admin/users/{su_id}/status"),
            &serde_json::json!({ "status": 0 }),
            &[(header::AUTHORIZATION.as_str(), &adm_auth)],
        )
        .await;
    assert_eq!(disable_su.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        TestApp::json_body(disable_su).await["sub_category"],
        "super_admin_protected"
    );

    let revoke_su = bearer_empty(
        &app,
        Method::DELETE,
        &format!("/api/admin/users/{su_id}/sessions"),
        &adm_bearer,
    )
    .await;
    assert_eq!(revoke_su.status(), StatusCode::FORBIDDEN);

    // 6. su 分配角色：受限于自我保护、禁止授予/修改 su、角色格式校验
    let su_auth = format!("Bearer {su_bearer}");
    let su_self_role = app
        .json_request(
            Method::PUT,
            &format!("/api/admin/users/{su_id}/roles"),
            &serde_json::json!({ "roles": ["admin"] }),
            &[(header::AUTHORIZATION.as_str(), &su_auth)],
        )
        .await;
    assert_eq!(su_self_role.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        TestApp::json_body(su_self_role).await["sub_category"],
        "self_operation_forbidden"
    );

    let grant_su = app
        .json_request(
            Method::PUT,
            &format!("/api/admin/users/{plain_id}/roles"),
            &serde_json::json!({ "roles": ["su"] }),
            &[(header::AUTHORIZATION.as_str(), &su_auth)],
        )
        .await;
    assert_eq!(grant_su.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        TestApp::json_body(grant_su).await["sub_category"],
        "super_admin_protected"
    );

    let edit_other_su = app
        .json_request(
            Method::PUT,
            &format!("/api/admin/users/{su_other_id}/roles"),
            &serde_json::json!({ "roles": ["admin"] }),
            &[(header::AUTHORIZATION.as_str(), &su_auth)],
        )
        .await;
    assert_eq!(edit_other_su.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        TestApp::json_body(edit_other_su).await["sub_category"],
        "super_admin_protected"
    );

    for bad_roles in [vec!["bad role!"], vec!["note:*"]] {
        let bad_resp = app
            .json_request(
                Method::PUT,
                &format!("/api/admin/users/{plain_id}/roles"),
                &serde_json::json!({ "roles": bad_roles }),
                &[(header::AUTHORIZATION.as_str(), &su_auth)],
            )
            .await;
        assert_eq!(bad_resp.status(), StatusCode::BAD_REQUEST);
    }

    // 7. 跨秒授予 plain_user admin 角色：去重落库并立即撤销旧 Cookie/Bearer 会话
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let grant_admin = app
        .json_request(
            Method::PUT,
            &format!("/api/admin/users/{plain_id}/roles"),
            &serde_json::json!({ "roles": ["admin", "admin"] }),
            &[(header::AUTHORIZATION.as_str(), &su_auth)],
        )
        .await;
    assert_eq!(grant_admin.status(), StatusCode::NO_CONTENT);

    let after_grant = bearer_get(&app, &format!("/api/admin/users/{plain_id}"), &adm_bearer).await;
    assert_eq!(after_grant.status(), StatusCode::OK);
    assert_eq!(
        TestApp::json_body(after_grant).await["roles"],
        serde_json::json!(["admin"])
    );

    let old_cookie_me = app
        .send(
            Request::builder()
                .method(Method::GET)
                .uri("/api/users/me")
                .header(header::COOKIE, &plain_cookie)
                .body(Body::empty())
                .expect("old cookie me"),
        )
        .await;
    assert_eq!(TestApp::json_body(old_cookie_me).await["account"], "");

    let old_bearer_me = bearer_get(&app, "/api/users/me", &plain_bearer).await;
    assert_eq!(TestApp::json_body(old_bearer_me).await["account"], "");
    assert_eq!(
        bearer_get(&app, "/api/admin/users", &plain_bearer)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // 重新登录后获得新权限
    let (plain_admin_bearer, _) = app.login_bearer("plain_user", &plain_pwd).await;
    assert_eq!(
        bearer_get(&app, "/api/admin/users", &plain_admin_bearer)
            .await
            .status(),
        StatusCode::OK
    );

    // 8. 禁用账号立即撤销既有会话并阻断登录；恢复启用后可单独撤销会话
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let disable_plain = app
        .json_request(
            Method::PATCH,
            &format!("/api/admin/users/{plain_id}/status"),
            &serde_json::json!({ "status": 0 }),
            &[(header::AUTHORIZATION.as_str(), &adm_auth)],
        )
        .await;
    assert_eq!(disable_plain.status(), StatusCode::NO_CONTENT);

    assert_eq!(
        bearer_get(&app, "/api/admin/users", &plain_admin_bearer)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        TestApp::json_body(bearer_get(&app, "/api/users/me", &plain_admin_bearer).await).await["account"],
        ""
    );

    let (csrf_cookie, csrf_token) = app.fetch_csrf().await;
    let (ts, challenge, hash) = app.login_challenge().await;
    let disabled_login = app
        .json_request(
            Method::POST,
            "/api/users/login",
            &serde_json::json!({
                "ts": ts,
                "challenge": challenge,
                "hash": hash,
                "account": "plain_user",
                "password": plain_pwd,
                "transport": "bearer",
            }),
            &[
                (header::COOKIE.as_str(), &csrf_cookie),
                ("X-CSRF-Token", &csrf_token),
            ],
        )
        .await;
    assert_eq!(disabled_login.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        TestApp::json_body(disabled_login).await["sub_category"],
        "account_disabled"
    );

    let enable_plain = app
        .json_request(
            Method::PATCH,
            &format!("/api/admin/users/{plain_id}/status"),
            &serde_json::json!({ "status": 1 }),
            &[(header::AUTHORIZATION.as_str(), &adm_auth)],
        )
        .await;
    assert_eq!(enable_plain.status(), StatusCode::NO_CONTENT);

    let (plain_bearer_3, _) = app.login_bearer("plain_user", &plain_pwd).await;
    assert_eq!(
        bearer_get(&app, "/api/admin/users", &plain_bearer_3)
            .await
            .status(),
        StatusCode::OK
    );

    tokio::time::sleep(Duration::from_millis(1100)).await;
    let revoke_plain = bearer_empty(
        &app,
        Method::DELETE,
        &format!("/api/admin/users/{plain_id}/sessions"),
        &adm_bearer,
    )
    .await;
    assert_eq!(revoke_plain.status(), StatusCode::NO_CONTENT);

    assert_eq!(
        bearer_get(&app, "/api/admin/users", &plain_bearer_3)
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    let still_enabled =
        bearer_get(&app, &format!("/api/admin/users/{plain_id}"), &adm_bearer).await;
    assert_eq!(TestApp::json_body(still_enabled).await["status"], 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn admin_dead_letter_jobs_stats_list_retry_and_purge(pool: PgPool) {
    common::ensure_test_deps().await;

    let app = TestApp::new(pool).await;
    let adm_pwd = sha256(b"JobAdmin123!");
    let plain_pwd = sha256(b"JobPlain123!");
    app.register_user("job_admin", &adm_pwd).await;
    app.register_user("job_plain", &plain_pwd).await;
    UserModel::new()
        .grant_role_by_account(app.pool, "job_admin", ROLE_ADMIN)
        .await
        .expect("grant admin");

    let (adm_bearer, _) = app.login_bearer("job_admin", &adm_pwd).await;
    let (plain_bearer, _) = app.login_bearer("job_plain", &plain_pwd).await;

    let should_fail = Arc::new(AtomicBool::new(true));
    let succeeded = Arc::new(AtomicUsize::new(0));
    register_handler(Arc::new(FlakyAdminTestHandler {
        should_fail: should_fail.clone(),
        succeeded: succeeded.clone(),
    }));

    let queue = JobQueue::new(app.pool);
    for seq in [1, 2] {
        queue
            .enqueue(
                &Job::new("admin_test_flaky", serde_json::json!({ "seq": seq }))
                    .with_max_attempts(1),
            )
            .await
            .expect("enqueue dead-letter candidate");
    }

    let workers = start(app.pool, 2);
    let mut all_dead = false;
    for _ in 0..40 {
        if queue.stats().await.expect("stats").dead == 2 {
            all_dead = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    workers.shutdown(Duration::from_secs(5)).await;
    assert!(all_dead, "both jobs should enter dead-letter queue");

    // 1. 普通用户无权访问任务管理端点
    assert_eq!(
        bearer_get(&app, "/api/admin/jobs/stats", &plain_bearer)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        bearer_get(&app, "/api/admin/jobs/dead", &plain_bearer)
            .await
            .status(),
        StatusCode::FORBIDDEN
    );

    // 2. 统计与死信列表（按 id 倒序，含时间格式与 last_error）
    let stats_resp = bearer_get(&app, "/api/admin/jobs/stats", &adm_bearer).await;
    assert_eq!(stats_resp.status(), StatusCode::OK);
    assert_eq!(
        TestApp::json_body(stats_resp).await,
        serde_json::json!({ "pending": 0, "running": 0, "dead": 2 })
    );

    let dead_resp = bearer_get(&app, "/api/admin/jobs/dead?page=1&limit=10", &adm_bearer).await;
    assert_eq!(dead_resp.status(), StatusCode::OK);
    let dead_json = TestApp::json_body(dead_resp).await;
    assert_eq!(dead_json["count"], 2);
    let jobs = dead_json["jobs"].as_array().expect("jobs array");
    assert_eq!(jobs.len(), 2);

    let first_id = jobs[0]["id"].as_i64().expect("first id");
    let second_id = jobs[1]["id"].as_i64().expect("second id");
    assert!(first_id > second_id);
    assert!(!jobs[0]["run_at"].as_str().expect("run_at").is_empty());
    assert!(!jobs[0]["created"].as_str().expect("created").is_empty());
    assert!(
        jobs[0]["last_error"]
            .as_str()
            .expect("last_error")
            .contains("simulated failure")
    );

    // 3. 普通用户无权清除或重放
    assert_eq!(
        bearer_empty(
            &app,
            Method::DELETE,
            &format!("/api/admin/jobs/dead/{first_id}"),
            &plain_bearer,
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        bearer_empty(
            &app,
            Method::POST,
            &format!("/api/admin/jobs/dead/{second_id}/retry"),
            &plain_bearer,
        )
        .await
        .status(),
        StatusCode::FORBIDDEN
    );

    // 4. 清除第一条死信 -> 204，重复清除 -> 404
    assert_eq!(
        bearer_empty(
            &app,
            Method::DELETE,
            &format!("/api/admin/jobs/dead/{first_id}"),
            &adm_bearer,
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        bearer_empty(
            &app,
            Method::DELETE,
            &format!("/api/admin/jobs/dead/{first_id}"),
            &adm_bearer,
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    // 5. 修复处理逻辑后重放第二条死信 -> 204，重复重放 -> 404，随后 worker 消费成功
    should_fail.store(false, Ordering::SeqCst);
    assert_eq!(
        bearer_empty(
            &app,
            Method::POST,
            &format!("/api/admin/jobs/dead/{second_id}/retry"),
            &adm_bearer,
        )
        .await
        .status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        bearer_empty(
            &app,
            Method::POST,
            &format!("/api/admin/jobs/dead/{second_id}/retry"),
            &adm_bearer,
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    let replay_workers = start(app.pool, 1);
    let mut replayed = false;
    for _ in 0..40 {
        if succeeded.load(Ordering::SeqCst) == 1 {
            replayed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    replay_workers.shutdown(Duration::from_secs(5)).await;
    assert!(replayed, "retried dead job should execute and ack");

    let final_stats = bearer_get(&app, "/api/admin/jobs/stats", &adm_bearer).await;
    assert_eq!(final_stats.status(), StatusCode::OK);
    assert_eq!(
        TestApp::json_body(final_stats).await,
        serde_json::json!({ "pending": 0, "running": 0, "dead": 0 })
    );
}
