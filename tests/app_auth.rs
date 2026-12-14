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

//! 应用凭证管理（`/api/apps`）、`app_auth` 查询 HMAC 签名中间件与 `AppSigner` 端到端集成测试。

mod common;

use axum::Router;
use axum::extract::Query;
use axum::http::{Method, Uri};
use axum::routing::get;
use axum_extra::extract::cookie::Key;
use common::{TEST_SECRET, TestApp, new_test_redis_client};
use pretty_assertions::assert_eq;
use sqlx::PgPool;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use tibba::app_ctx::AppCtx;
use tibba::config::RateLimitConfig;
use tibba::models::app::build_app_auth_state;
use tibba::models::user::{ROLE_ADMIN, UserModel};
use tibba::router::{RouterParams, new_router_with_params};
use tibba_auth::{Principal, SessionParams};
use tibba_cache::RedisCache;
use tibba_middleware::{MiddlewareOptions, MiddlewareStackParams, apply_middleware_stack};
use tibba_request::{ClientBuilder, Params, RawResponse};
use tibba_runtime::AppState;
use tibba_util::{sha256, sign_app_request, timestamp, uuid};

async fn probe_read(
    principal: Principal,
    uri: Uri,
    Query(query): Query<HashMap<String, String>>,
) -> Result<axum::Json<serde_json::Value>, tibba_error::Error> {
    principal.require_permission("demo:read")?;
    Ok(axum::Json(serde_json::json!({
        "scope": principal.scope_key(),
        "raw_query": uri.query().unwrap_or(""),
        "query": query,
    })))
}

async fn probe_write(
    principal: Principal,
) -> Result<axum::Json<serde_json::Value>, tibba_error::Error> {
    principal.require_permission("demo:write")?;
    Ok(axum::Json(serde_json::json!({
        "scope": principal.scope_key(),
    })))
}

async fn spawn_test_server(pool: PgPool) -> (String, TestApp, String) {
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
    let base_router = new_router_with_params(
        &ctx,
        RouterParams {
            secret: TEST_SECRET,
            prefix: Some("/api"),
            rate_limit: RateLimitConfig::default(),
            super_admins: &[],
        },
    )
    .expect("build router");

    let extra = Router::new().route("/api/probe", get(probe_read).post(probe_write));
    let merged = base_router.merge(extra);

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

    let helper_app = TestApp {
        router,
        pool,
        cache,
        state,
        session_params,
    };
    (
        format!("http://{addr}"),
        helper_app,
        "127.0.0.1/32".to_string(),
    )
}

fn outcome_status(res: std::result::Result<RawResponse, tibba_request::Error>) -> u16 {
    match res {
        Ok(r) => r.status,
        Err(tibba_request::Error::Upstream { status, .. }) => status,
        Err(e) => panic!("unexpected request error: {e:?}"),
    }
}

fn assert_upstream_err(
    res: std::result::Result<RawResponse, tibba_request::Error>,
    expected_status: u16,
    expected_category: Option<&str>,
) {
    match res {
        Ok(raw) => {
            assert_eq!(raw.status, expected_status);
            if let Some(cat) = expected_category {
                let json: serde_json::Value = serde_json::from_slice(&raw.body).expect("err json");
                assert_eq!(json["category"], cat);
            }
        }
        Err(tibba_request::Error::Upstream { status, source, .. }) => {
            assert_eq!(status, expected_status);
            if let Some(cat) = expected_category {
                assert_eq!(source.category(), cat);
            }
        }
        other => panic!("expected status {expected_status}, got: {other:?}"),
    }
}

fn parse_json(raw: RawResponse) -> serde_json::Value {
    serde_json::from_slice(&raw.body).expect("json body")
}

#[sqlx::test(migrations = "./migrations")]
async fn app_lifecycle_signer_auth_cache_invalidation_and_validation(pool: PgPool) {
    common::ensure_test_deps().await;

    let (base_url, helper_app, loopback_cidr) = spawn_test_server(pool).await;

    let plain = ClientBuilder::new("plain")
        .with_base_url(&base_url)
        .build()
        .expect("plain client");
    let admin_pwd = sha256(b"AdminPass123!");
    let user_pwd = sha256(b"UserPass123!");

    helper_app.register_user("app_admin", &admin_pwd).await;
    helper_app.register_user("app_plain", &user_pwd).await;
    UserModel::new()
        .grant_role_by_account(helper_app.pool, "app_admin", ROLE_ADMIN)
        .await
        .expect("grant admin");

    let (admin_bearer, _) = helper_app.login_bearer("app_admin", &admin_pwd).await;
    let (user_bearer, _) = helper_app.login_bearer("app_plain", &user_pwd).await;

    // 1. 普通用户创建应用凭证 -> 403
    let body = serde_json::json!({
        "name": "forbidden",
        "permissions": ["demo:read"],
        "allowed_ips": [loopback_cidr],
    });
    assert_eq!(
        outcome_status(
            plain
                .execute(
                    Params::new(Method::POST, "/api/apps")
                        .with_bearer_auth(&user_bearer)
                        .with_body(&body),
                )
                .await
        ),
        403
    );

    // 2. 创建校验：*、app:*、app:read、空 permissions、空 allowed_ips、非法 CIDR 均返回 400
    for invalid_payload in [
        serde_json::json!({
            "name": "bad1",
            "permissions": [],
            "allowed_ips": [loopback_cidr],
        }),
        serde_json::json!({
            "name": "bad2",
            "permissions": ["*"],
            "allowed_ips": [loopback_cidr],
        }),
        serde_json::json!({
            "name": "bad3",
            "permissions": ["app:*"],
            "allowed_ips": [loopback_cidr],
        }),
        serde_json::json!({
            "name": "bad4",
            "permissions": ["app:read"],
            "allowed_ips": [loopback_cidr],
        }),
        serde_json::json!({
            "name": "bad5",
            "permissions": ["demo:read"],
            "allowed_ips": [],
        }),
        serde_json::json!({
            "name": "bad6",
            "permissions": ["demo:read"],
            "allowed_ips": ["not-a-cidr"],
        }),
    ] {
        let status = outcome_status(
            plain
                .execute(
                    Params::new(Method::POST, "/api/apps")
                        .with_bearer_auth(&admin_bearer)
                        .with_body(&invalid_payload),
                )
                .await,
        );
        assert_eq!(status, 400, "{invalid_payload}");
    }

    // 3. 管理员创建有效应用凭证 -> 201 + 返回明文 app_secret
    let create_payload = serde_json::json!({
        "name": "billing-worker",
        "permissions": ["demo:read"],
        "allowed_ips": [loopback_cidr],
        "remark": "internal caller",
    });
    let create_raw = plain
        .execute(
            Params::new(Method::POST, "/api/apps")
                .with_bearer_auth(&admin_bearer)
                .with_body(&create_payload),
        )
        .await
        .expect("create app");
    assert_eq!(create_raw.status, 201);
    let created = parse_json(create_raw);
    let app_id = created["app_id"].as_str().expect("app_id").to_string();
    let app_secret = created["app_secret"]
        .as_str()
        .expect("app_secret")
        .to_string();
    assert!(app_id.starts_with("app_"));
    assert!(!app_secret.is_empty());

    // 4. GET /apps 与 GET /apps/{app_id} 均绝不返回 secret
    let list_json = parse_json(
        plain
            .execute(Params::new(Method::GET, "/api/apps").with_bearer_auth(&admin_bearer))
            .await
            .expect("list"),
    );
    assert_eq!(list_json["count"], 1);
    assert!(list_json["apps"][0].get("app_secret").is_none());
    assert!(list_json["apps"][0].get("secret_ciphertext").is_none());

    let detail_json = parse_json(
        plain
            .execute(
                Params::new(Method::GET, &format!("/api/apps/{app_id}"))
                    .with_bearer_auth(&admin_bearer),
            )
            .await
            .expect("detail"),
    );
    assert!(detail_json.get("app_secret").is_none());
    assert!(detail_json.get("secret_ciphertext").is_none());
    assert!(detail_json["last_used_at"].is_null());

    // 5. 使用 AppSigner 发起签名调用；业务 handler 仅见剥离认证参数后的 query，last_used_at 异步刷新
    let client = ClientBuilder::new("billing")
        .with_base_url(&base_url)
        .with_app_signer(&app_id, &app_secret)
        .build()
        .expect("build client");

    let raw = client
        .execute(Params::new(Method::GET, "/api/probe?foo=bar%20baz&n=1"))
        .await
        .expect("signed probe");
    assert_eq!(raw.status, 200);
    let probe_body = parse_json(raw);
    assert_eq!(probe_body["scope"], format!("app:{app_id}"));
    assert_eq!(probe_body["raw_query"], "foo=bar%20baz&n=1");
    assert!(probe_body["query"].get("app_id").is_none());
    assert!(probe_body["query"].get("app_ts").is_none());
    assert!(probe_body["query"].get("app_sign").is_none());

    // 异步刷新 last_used_at 很快写库
    let mut last_used_seen = false;
    for _ in 0..20 {
        let d = parse_json(
            plain
                .execute(
                    Params::new(Method::GET, &format!("/api/apps/{app_id}"))
                        .with_bearer_auth(&admin_bearer),
                )
                .await
                .expect("detail"),
        );
        if !d["last_used_at"].is_null() {
            last_used_seen = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(last_used_seen, "last_used_at should be updated");

    // 6. 缺少权限（仅 demo:read，请求需要 demo:write）-> 403
    assert_eq!(
        outcome_status(
            client
                .execute(Params::new(Method::POST, "/api/probe"))
                .await
        ),
        403
    );

    // 7. 应用主体不得访问 /api/apps 管理接口 -> 403
    assert_eq!(
        outcome_status(client.execute(Params::new(Method::GET, "/api/apps")).await),
        403
    );

    // 8. 签名错误 / app_ts 过期 / 不存在的 app_id -> 均返回 401 且错误 category=app_auth
    let ts_now = timestamp();
    assert_upstream_err(
        plain
            .execute(Params::new(
                Method::GET,
                &format!("/api/probe?app_id={app_id}&app_ts={ts_now}&app_sign=deadbeef"),
            ))
            .await,
        401,
        Some("app_auth"),
    );

    let expired_ts = ts_now - 120;
    let expired_sign =
        sign_app_request(&app_secret, &app_id, expired_ts, "GET", "/api/probe").expect("sign");
    assert_upstream_err(
        plain
            .execute(Params::new(
                Method::GET,
                &format!("/api/probe?app_id={app_id}&app_ts={expired_ts}&app_sign={expired_sign}"),
            ))
            .await,
        401,
        Some("app_auth"),
    );

    assert_upstream_err(
        plain
            .execute(Params::new(
                Method::GET,
                &format!(
                    "/api/probe?app_id=app_doesnotexist00000000&app_ts={ts_now}&app_sign=deadbeef"
                ),
            ))
            .await,
        401,
        Some("app_auth"),
    );

    // 9. 来源 IP 不在白名单 -> 403
    let ip_restricted_payload = serde_json::json!({
        "name": "ip-restricted",
        "permissions": ["demo:read"],
        "allowed_ips": ["10.99.0.0/16"],
    });
    let ip_app_resp = parse_json(
        plain
            .execute(
                Params::new(Method::POST, "/api/apps")
                    .with_bearer_auth(&admin_bearer)
                    .with_body(&ip_restricted_payload),
            )
            .await
            .expect("create ip restricted"),
    );
    let restricted_client = ClientBuilder::new("restricted")
        .with_base_url(&base_url)
        .with_app_signer(
            ip_app_resp["app_id"].as_str().expect("id"),
            ip_app_resp["app_secret"].as_str().expect("sec"),
        )
        .build()
        .expect("build");
    assert_upstream_err(
        restricted_client
            .execute(Params::new(Method::GET, "/api/probe"))
            .await,
        403,
        Some("app_auth"),
    );

    // 10. 禁用后 Redis 缓存立即失效 -> 401；重新启用 -> 200
    let disable_body = serde_json::json!({ "status": 0 });
    assert_eq!(
        outcome_status(
            plain
                .execute(
                    Params::new(Method::PATCH, &format!("/api/apps/{app_id}"))
                        .with_bearer_auth(&admin_bearer)
                        .with_body(&disable_body),
                )
                .await
        ),
        200
    );
    assert_eq!(
        outcome_status(client.execute(Params::new(Method::GET, "/api/probe")).await),
        401
    );

    let enable_body = serde_json::json!({ "status": 1 });
    assert_eq!(
        outcome_status(
            plain
                .execute(
                    Params::new(Method::PATCH, &format!("/api/apps/{app_id}"))
                        .with_bearer_auth(&admin_bearer)
                        .with_body(&enable_body),
                )
                .await
        ),
        200
    );
    assert_eq!(
        outcome_status(client.execute(Params::new(Method::GET, "/api/probe")).await),
        200
    );

    // 11. 轮换密钥后旧密钥立即 401，新密钥立即 200
    let rotate_resp = parse_json(
        plain
            .execute(
                Params::new(Method::POST, &format!("/api/apps/{app_id}/secret"))
                    .with_bearer_auth(&admin_bearer),
            )
            .await
            .expect("rotate"),
    );
    let new_secret = rotate_resp["app_secret"].as_str().expect("new secret");
    assert_ne!(new_secret, app_secret);

    assert_eq!(
        outcome_status(client.execute(Params::new(Method::GET, "/api/probe")).await),
        401
    );
    let rotated_client = ClientBuilder::new("billing-rotated")
        .with_base_url(&base_url)
        .with_app_signer(&app_id, new_secret)
        .build()
        .expect("rotated client");
    assert_eq!(
        outcome_status(
            rotated_client
                .execute(Params::new(Method::GET, "/api/probe"))
                .await
        ),
        200
    );

    // 12. 软删除后立即 401 且详情返回 404
    assert_eq!(
        outcome_status(
            plain
                .execute(
                    Params::new(Method::DELETE, &format!("/api/apps/{app_id}"))
                        .with_bearer_auth(&admin_bearer),
                )
                .await
        ),
        204
    );
    assert_eq!(
        outcome_status(
            rotated_client
                .execute(Params::new(Method::GET, "/api/probe"))
                .await
        ),
        401
    );
    assert_eq!(
        outcome_status(
            plain
                .execute(
                    Params::new(Method::GET, &format!("/api/apps/{app_id}"))
                        .with_bearer_auth(&admin_bearer),
                )
                .await
        ),
        404
    );
}
