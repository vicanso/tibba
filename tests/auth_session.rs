mod common;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use common::TestApp;
use sqlx::PgPool;
use tibba_auth::revoke_user_sessions;
use tibba_util::sha256;

#[sqlx::test(migrations = "./migrations")]
async fn cookie_and_bearer_channels_and_csrf_rules(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let pwd = sha256(b"Secret123456!");
    app.register_user("alice", &pwd).await;

    // 1. Cookie 通道登录 + /me
    let sid_cookie = app.login_cookie("alice", &pwd).await;
    let me_req = Request::builder()
        .method(Method::GET)
        .uri("/api/users/me")
        .header(header::COOKIE, &sid_cookie)
        .body(Body::empty())
        .expect("me req");
    let me_resp = app.send(me_req).await;
    assert_eq!(me_resp.status(), StatusCode::OK);
    let me_json = TestApp::json_body(me_resp).await;
    assert_eq!(me_json["account"], "alice");

    // Cookie 通道写接口缺 CSRF 必须被拒（403）
    let no_csrf_resp = app
        .json_request(
            Method::PATCH,
            "/api/users/profile",
            &serde_json::json!({ "nickname": "Alice1" }),
            &[(header::COOKIE.as_str(), &sid_cookie)],
        )
        .await;
    assert_eq!(no_csrf_resp.status(), StatusCode::FORBIDDEN);

    // Cookie 通道带 CSRF token 成功（204）
    let (csrf_cookie, csrf_token) = app.fetch_csrf().await;
    let combined_cookie = format!("{sid_cookie}; {csrf_cookie}");
    let with_csrf_resp = app
        .json_request(
            Method::PATCH,
            "/api/users/profile",
            &serde_json::json!({ "nickname": "Alice2" }),
            &[
                (header::COOKIE.as_str(), &combined_cookie),
                ("X-CSRF-Token", &csrf_token),
            ],
        )
        .await;
    assert_eq!(with_csrf_resp.status(), StatusCode::NO_CONTENT);

    // 2. Bearer 通道登录 + /me（均不下发 Set-Cookie）
    let (token, expires_at) = app.login_bearer("alice", &pwd).await;
    assert!(!token.is_empty());
    assert!(!expires_at.is_empty());
    let auth_header = format!("Bearer {token}");

    let bearer_me_req = Request::builder()
        .method(Method::GET)
        .uri("/api/users/me")
        .header(header::AUTHORIZATION, &auth_header)
        .body(Body::empty())
        .expect("bearer me");
    let bearer_me = app.send(bearer_me_req).await;
    assert_eq!(bearer_me.status(), StatusCode::OK);
    assert!(
        bearer_me.headers().get(header::SET_COOKIE).is_none(),
        "Bearer 通道 /me 不得下发 Set-Cookie（含 device_id）"
    );
    let bearer_me_json = TestApp::json_body(bearer_me).await;
    assert_eq!(bearer_me_json["account"], "alice");
    assert_eq!(bearer_me_json["nickname"], "Alice2");

    // 3. Bearer 通道请求写接口无需 CSRF token
    let bearer_patch = app
        .json_request(
            Method::PATCH,
            "/api/users/profile",
            &serde_json::json!({ "nickname": "AliceBearer" }),
            &[(header::AUTHORIZATION.as_str(), &auth_header)],
        )
        .await;
    assert_eq!(bearer_patch.status(), StatusCode::NO_CONTENT);
    assert!(bearer_patch.headers().get(header::SET_COOKIE).is_none());
}

#[sqlx::test(migrations = "./migrations")]
async fn change_password_logout_and_revocation_invalidate_tokens(pool: PgPool) {
    let app = TestApp::new(pool).await;
    let old_pwd = sha256(b"OldPass123456!");
    let new_pwd = sha256(b"NewPass123456!");
    let user_id = app.register_user("bob", &old_pwd).await;

    let cookie_sid = app.login_cookie("bob", &old_pwd).await;
    let (old_bearer, _) = app.login_bearer("bob", &old_pwd).await;
    let old_auth = format!("Bearer {old_bearer}");

    // 撤销水位线采用秒级严格小于比较（iat < revoked_at），跨一秒后再改密以验证其它会话被吊销
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;

    // 1. Bearer 通道改密：返回 200 JSON 新 token，无 Set-Cookie
    let chg_resp = app
        .json_request(
            Method::PATCH,
            "/api/users/password",
            &serde_json::json!({
                "old_password": old_pwd,
                "new_password": new_pwd,
            }),
            &[(header::AUTHORIZATION.as_str(), &old_auth)],
        )
        .await;
    assert_eq!(chg_resp.status(), StatusCode::OK);
    assert!(chg_resp.headers().get(header::SET_COOKIE).is_none());
    let chg_body = TestApp::json_body(chg_resp).await;
    let rotated_bearer = chg_body["token"]
        .as_str()
        .expect("rotated token")
        .to_string();
    assert_ne!(rotated_bearer, old_bearer);

    // 旧 Bearer 令牌已失效（/me 返回未登录空 account）
    let old_me = app
        .send(
            Request::builder()
                .method(Method::GET)
                .uri("/api/users/me")
                .header(header::AUTHORIZATION, &old_auth)
                .body(Body::empty())
                .expect("old me"),
        )
        .await;
    assert_eq!(TestApp::json_body(old_me).await["account"], "");

    // 先前建立的 Cookie 会话因改密触发 revoke_user 而失效
    let old_cookie_me = app
        .send(
            Request::builder()
                .method(Method::GET)
                .uri("/api/users/me")
                .header(header::COOKIE, &cookie_sid)
                .body(Body::empty())
                .expect("old cookie me"),
        )
        .await;
    assert_eq!(TestApp::json_body(old_cookie_me).await["account"], "");

    // 轮换后的新 Bearer 令牌有效
    let rotated_auth = format!("Bearer {rotated_bearer}");
    let new_me = app
        .send(
            Request::builder()
                .method(Method::GET)
                .uri("/api/users/me")
                .header(header::AUTHORIZATION, &rotated_auth)
                .body(Body::empty())
                .expect("new me"),
        )
        .await;
    assert_eq!(TestApp::json_body(new_me).await["account"], "bob");

    // 2. Bearer 通道登出后当前令牌失效
    let logout_resp = app
        .send(
            Request::builder()
                .method(Method::DELETE)
                .uri("/api/users/logout")
                .header(header::AUTHORIZATION, &rotated_auth)
                .body(Body::empty())
                .expect("logout"),
        )
        .await;
    assert_eq!(logout_resp.status(), StatusCode::OK);
    assert!(logout_resp.headers().get(header::SET_COOKIE).is_none());

    let after_logout = app
        .send(
            Request::builder()
                .method(Method::GET)
                .uri("/api/users/me")
                .header(header::AUTHORIZATION, &rotated_auth)
                .body(Body::empty())
                .expect("after logout"),
        )
        .await;
    assert_eq!(TestApp::json_body(after_logout).await["account"], "");

    // 3. 撤销用户会话后，Cookie 与 Bearer 双双失效
    let cookie2 = app.login_cookie("bob", &new_pwd).await;
    let (bearer2, _) = app.login_bearer("bob", &new_pwd).await;
    let auth2 = format!("Bearer {bearer2}");

    // 注意同一秒内撤销不杀同秒 iat，等待 1.1s 确保 revoke_ts > iat
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    revoke_user_sessions(app.cache, &app.session_params, user_id)
        .await
        .expect("revoke user");

    let c2_me = app
        .send(
            Request::builder()
                .method(Method::GET)
                .uri("/api/users/me")
                .header(header::COOKIE, &cookie2)
                .body(Body::empty())
                .expect("c2 me"),
        )
        .await;
    assert_eq!(TestApp::json_body(c2_me).await["account"], "");

    let b2_me = app
        .send(
            Request::builder()
                .method(Method::GET)
                .uri("/api/users/me")
                .header(header::AUTHORIZATION, &auth2)
                .body(Body::empty())
                .expect("b2 me"),
        )
        .await;
    assert_eq!(TestApp::json_body(b2_me).await["account"], "");
}
