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

//! 主体维度限流（User / App / 匿名 IP 隔离与 `0` 不限制）及主体维度幂等集成测试。

mod common;

use axum::Router;
use axum::http::{Method, StatusCode, header};
use axum::middleware::from_fn_with_state;
use axum::routing::post;
use axum_extra::extract::cookie::Key;
use common::{TEST_SECRET, TestApp, new_test_redis_client};
use pretty_assertions::assert_eq;
use sqlx::PgPool;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tibba::app_ctx::AppCtx;
use tibba::config::RateLimitConfig;
use tibba::models::app::build_app_auth_state;
use tibba::models::user::{ROLE_ADMIN, UserModel};
use tibba::router::{RouterParams, new_router_with_params};
use tibba_auth::{Principal, SessionParams};
use tibba_cache::RedisCache;
use tibba_middleware::{
    IDEMPOTENCY_HEADER, IdempotencyState, MiddlewareOptions, MiddlewareStackParams, REPLAY_HEADER,
    apply_middleware_stack, idempotency,
};
use tibba_request::{ClientBuilder, Params};
use tibba_runtime::AppState;
use tibba_util::{sha256, uuid};

async fn idem_handler(
    principal: Principal,
    axum::extract::State(seq): axum::extract::State<Arc<AtomicUsize>>,
) -> axum::Json<serde_json::Value> {
    let n = seq.fetch_add(1, Ordering::SeqCst) + 1;
    axum::Json(serde_json::json!({
        "seq": n,
        "scope": principal.scope_key(),
    }))
}

async fn spawn_server(
    pool: PgPool,
    rate_limit: RateLimitConfig,
) -> (String, TestApp, Arc<AtomicUsize>) {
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

    let seq = Arc::new(AtomicUsize::new(0));
    let ctx = AppCtx { state, pool, cache };
    let base_router = new_router_with_params(
        &ctx,
        RouterParams {
            secret: TEST_SECRET,
            prefix: Some("/api"),
            rate_limit,
            super_admins: &[],
        },
    )
    .expect("build router");

    let idem_router = Router::new()
        .route("/api/idem", post(idem_handler).with_state(seq.clone()))
        .layer(from_fn_with_state(
            IdempotencyState::new(cache),
            idempotency,
        ));
    let merged = base_router.merge(idem_router);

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
    let router = apply_middleware_stack(merged, stack_params);
    let serve_router = router.clone();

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
        router,
        pool,
        cache,
        state,
        session_params,
    };
    (format!("http://{addr}"), app, seq)
}

async fn create_app_credentials(
    client: &tibba_request::Client,
    admin_bearer: &str,
    name: &str,
) -> (String, String) {
    let payload = serde_json::json!({
        "name": name,
        "permissions": ["demo:read"],
        "allowed_ips": ["127.0.0.1/32"],
    });
    let resp = client
        .execute(
            Params::new(Method::POST, "/api/apps")
                .with_bearer_auth(admin_bearer)
                .with_body(&payload),
        )
        .await
        .expect("create app");
    assert_eq!(resp.status, 201);
    let json: serde_json::Value = serde_json::from_slice(&resp.body).expect("json");
    (
        json["app_id"].as_str().expect("app_id").to_string(),
        json["app_secret"].as_str().expect("app_secret").to_string(),
    )
}

#[sqlx::test(migrations = "./migrations")]
async fn rate_limit_isolates_apps_and_idempotency_isolates_principals(pool: PgPool) {
    common::ensure_test_deps().await;

    let (base_url, helper_app, seq) = spawn_server(
        pool,
        RateLimitConfig {
            user: 50,
            app: 2,
            anonymous: 50,
        },
    )
    .await;

    let plain = ClientBuilder::new("plain")
        .with_base_url(&base_url)
        .build()
        .expect("plain client");
    let admin_pwd = sha256(b"RlAdminPass123!");
    helper_app.register_user("rl_admin", &admin_pwd).await;
    UserModel::new()
        .grant_role_by_account(helper_app.pool, "rl_admin", ROLE_ADMIN)
        .await
        .expect("grant admin");
    let (admin_bearer, _) = helper_app.login_bearer("rl_admin", &admin_pwd).await;

    let (app_a_id, app_a_secret) = create_app_credentials(&plain, &admin_bearer, "worker-a").await;
    let (app_b_id, app_b_secret) = create_app_credentials(&plain, &admin_bearer, "worker-b").await;

    let client_a = ClientBuilder::new("worker-a")
        .with_base_url(&base_url)
        .with_app_signer(&app_a_id, &app_a_secret)
        .build()
        .expect("client a");
    let client_b = ClientBuilder::new("worker-b")
        .with_base_url(&base_url)
        .with_app_signer(&app_b_id, &app_b_secret)
        .build()
        .expect("client b");

    // 1. 同一 127.0.0.1 IP 下，App A 打满 2 次配额后被 429 拦截（含 Retry-After），
    //    但 App B 仍有完整独立的 2 次配额，互不挤占。
    for _ in 0..2 {
        let r = client_a
            .execute(Params::new(Method::GET, "/api/csrf/token"))
            .await
            .expect("app a ok");
        assert_eq!(r.status, 200);
    }
    let blocked_a = client_a
        .execute(Params::new(Method::GET, "/api/csrf/token"))
        .await
        .expect("app a 429");
    assert_eq!(blocked_a.status, 429);
    assert!(blocked_a.headers.get(header::RETRY_AFTER).is_some());

    for _ in 0..2 {
        let r = client_b
            .execute(Params::new(Method::GET, "/api/csrf/token"))
            .await
            .expect("app b ok");
        assert_eq!(r.status, 200);
    }
    let blocked_b = client_b
        .execute(Params::new(Method::GET, "/api/csrf/token"))
        .await
        .expect("app b 429");
    assert_eq!(blocked_b.status, 429);

    // 2. 匿名访客按 ip:<ClientIp> 独立限流（已在 login_challenge 用了 1 次，先换一个干净实例下面再测匿名 + 0 不限制）
    // 3. 同一 Idempotency-Key 在 App A / App B / Bearer User 之间完全隔离，同主体内重复才重放
    let idem_key = "shared-idem-key-001";
    let r_a1 = client_a
        .execute(
            Params::new(Method::POST, "/api/idem")
                .with_header(IDEMPOTENCY_HEADER, idem_key.parse().expect("hdr")),
        )
        .await
        .expect("a1");
    assert_eq!(r_a1.status, 200);
    assert!(r_a1.headers.get(REPLAY_HEADER).is_none());
    let b_a1: serde_json::Value = serde_json::from_slice(&r_a1.body).expect("json");
    assert_eq!(b_a1["seq"], 1);
    assert_eq!(b_a1["scope"], format!("app:{app_a_id}"));

    let r_a2 = client_a
        .execute(
            Params::new(Method::POST, "/api/idem")
                .with_header(IDEMPOTENCY_HEADER, idem_key.parse().expect("hdr")),
        )
        .await
        .expect("a2 replay");
    assert_eq!(r_a2.status, 200);
    assert_eq!(
        r_a2.headers
            .get(REPLAY_HEADER)
            .and_then(|v| v.to_str().ok()),
        Some("1")
    );
    let b_a2: serde_json::Value = serde_json::from_slice(&r_a2.body).expect("json");
    assert_eq!(b_a2, b_a1);

    // App B 用同一 key 不应重放 App A 的缓存
    let r_b1 = client_b
        .execute(
            Params::new(Method::POST, "/api/idem")
                .with_header(IDEMPOTENCY_HEADER, idem_key.parse().expect("hdr")),
        )
        .await
        .expect("b1");
    assert_eq!(r_b1.status, 200);
    assert!(r_b1.headers.get(REPLAY_HEADER).is_none());
    let b_b1: serde_json::Value = serde_json::from_slice(&r_b1.body).expect("json");
    assert_eq!(b_b1["seq"], 2);
    assert_eq!(b_b1["scope"], format!("app:{app_b_id}"));

    // Bearer User 用同一 key 同样独立执行
    let r_u1 = plain
        .execute(
            Params::new(Method::POST, "/api/idem")
                .with_bearer_auth(&admin_bearer)
                .with_header(IDEMPOTENCY_HEADER, idem_key.parse().expect("hdr")),
        )
        .await
        .expect("u1");
    assert_eq!(r_u1.status, 200);
    assert!(r_u1.headers.get(REPLAY_HEADER).is_none());
    let b_u1: serde_json::Value = serde_json::from_slice(&r_u1.body).expect("json");
    assert_eq!(b_u1["seq"], 3);
    assert!(b_u1["scope"].as_str().expect("scope").starts_with("user:"));

    assert_eq!(seq.load(Ordering::SeqCst), 3);
}

#[sqlx::test(migrations = "./migrations")]
async fn rate_limit_zero_disables_and_anonymous_uses_ip_bucket(pool: PgPool) {
    common::ensure_test_deps().await;

    // 1. anonymous=2 限制匿名请求，第 3 次返回 429 + Retry-After
    let limited_app = TestApp::new_with_rate_limit(
        pool.clone(),
        RateLimitConfig {
            user: 2,
            app: 2,
            anonymous: 2,
        },
    )
    .await;
    for _ in 0..2 {
        assert_eq!(
            limited_app.get("/api/csrf/token").await.status(),
            StatusCode::OK
        );
    }
    let hit = limited_app.get("/api/csrf/token").await;
    assert_eq!(hit.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(hit.headers().get(header::RETRY_AFTER).is_some());

    // 2. 配置为 0 时不限制
    let unlimited_app = TestApp::new_with_rate_limit(
        pool,
        RateLimitConfig {
            user: 0,
            app: 0,
            anonymous: 0,
        },
    )
    .await;
    for _ in 0..5 {
        assert_eq!(
            unlimited_app.get("/api/csrf/token").await.status(),
            StatusCode::OK
        );
    }
}
