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

//! 精简版用户认证与会话管理路由。

use super::login_guard;
use crate::models::user::{ROLE_ADMIN, ROLE_SUPER_ADMIN, User, UserModel, UserUpdateParams};
use axum::extract::State;
use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use axum_extra::extract::cookie::CookieJar;
use serde::{Deserialize, Serialize};
use snafu::{OptionExt, ResultExt, Snafu};
use sqlx::PgPool;
use sqlx::types::Json as SqlxJson;
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tibba_auth::{Session, SessionResponse, SessionTransport, UserSession};
use tibba_cache::RedisCache;
use tibba_crypto::{PasswordCheck, hash_password, verify_password};
use tibba_error::Error as BaseError;
use tibba_middleware::{ClientIp, RedisIpRateLimit, redis_ip_rate_limit, user_tracker};
use tibba_model::Status;
use tibba_util::{
    JsonParams, JsonResult, generate_device_id_cookie, get_device_id_from_cookie, is_development,
    is_test, now, timestamp, timestamp_hash, uuid, validate_timestamp_hash, x_sha256,
    x_user_account, x_user_account_strict, x_user_email, x_user_password, x_uuid,
};
use tracing::warn;
use utoipa::{OpenApi, ToSchema};
use validator::Validate;

/// 本模块日志 target；`RUST_LOG=tibba:router_user=info` 可过滤。
const LOG_TARGET: &str = "tibba:router_user";

/// IP 限流窗口：固定 1 分钟。
const RATE_WINDOW: Duration = Duration::from_secs(60);
/// 注册端点每 IP 每分钟上限，缓解批量注册 / 枚举。
const REGISTER_RATE_MAX: i64 = 10;
/// 登录端点每 IP 每分钟上限（叠加于账号+IP 暴力锁定之上，挡高频撞库）。
const LOGIN_RATE_MAX: i64 = 30;

/// 用于不存在账号时的虚拟 Argon2 哈希，消除用户名存在性的时间侧信道。
static DUMMY_PASSWORD_HASH: LazyLock<String> = LazyLock::new(|| {
    hash_password(b"tibba-dummy-password-for-timing-mitigation").expect("dummy argon2 hash")
});

/// 注册成功回调的 Future 类型。
pub type OnRegisterFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;
/// 注册成功后的回调。参数为新用户 ID（i64）。
pub type OnRegisterFn = Arc<dyn Fn(i64) -> OnRegisterFuture + Send + Sync>;

/// 注册 handler 的 axum 状态，包含 DB pool、超管账号名单和可选的注册后回调。
#[derive(Clone)]
struct RegisterState {
    pool: &'static PgPool,
    super_admins: Arc<HashSet<String>>,
    on_register: Option<OnRegisterFn>,
}

/// 根据 `basic.super_admins` 计算新注册账号的初始角色（仅配置白名单内账号直接授予 `su`）。
fn initial_roles_for_account(super_admins: &HashSet<String>, account: &str) -> Vec<String> {
    if super_admins.contains(account) {
        vec![ROLE_SUPER_ADMIN.to_string()]
    } else {
        Vec::new()
    }
}

type Result<T, E = BaseError> = std::result::Result<T, E>;

const ERROR_CATEGORY: &str = "user_router";

/// 禁用账号拒绝建立登录态或修改密码。
fn ensure_enabled(user: &User) -> Result<()> {
    if user.is_enabled() {
        Ok(())
    } else {
        Err(Error::AccountDisabled.into())
    }
}

/// 根据用户持有的角色派生会话权限码集合（`su` 为 `*`，`admin` 为 `app:*` + `note:*` + `user:read` + `user:write` + `job:*`，普通已登录用户授予 `note:read` / `note:write`）。
fn permissions_for_roles(roles: &[String]) -> Vec<String> {
    if roles.iter().any(|r| r == ROLE_SUPER_ADMIN) {
        vec!["*".to_string()]
    } else if roles.iter().any(|r| r == ROLE_ADMIN) {
        vec![
            "app:*".to_string(),
            "note:*".to_string(),
            "user:read".to_string(),
            "user:write".to_string(),
            "job:*".to_string(),
        ]
    } else {
        vec!["note:read".to_string(), "note:write".to_string()]
    }
}

/// 用户路由模块内部错误，统一通过 `From` 转换为 `tibba_error::Error`。
#[derive(Debug, Snafu)]
pub(crate) enum Error {
    /// 登录挑战过期或时间漂移超过 ±60 秒（HTTP 401）
    #[snafu(display("challenge is expired"))]
    ChallengeExpired,

    /// 账号或密码错误。统一文案，避免账号枚举攻击（HTTP 401）
    #[snafu(display("account or password is wrong"))]
    BadCredentials,

    /// Session 中的账号在数据库中已不存在，强制客户端重登（HTTP 401）
    #[snafu(display("user not found: {account}"))]
    UserNotFound { account: String },

    /// 登录失败次数过多，账号或来源 IP 被临时锁定（HTTP 429）
    #[snafu(display("too many failed login attempts, please retry later"))]
    TooManyAttempts,

    /// 账号已被禁用（HTTP 403）
    #[snafu(display("account is disabled"))]
    AccountDisabled,

    /// 修改密码时未提供旧密码（HTTP 400）
    #[snafu(display("old password is required"))]
    OldPasswordRequired,

    /// 阻塞线程池任务执行失败（HTTP 500）
    #[snafu(display("blocking password task failed: {source}"))]
    BlockingTask { source: tokio::task::JoinError },

    /// 密码哈希或验证失败
    #[snafu(display("{source}"))]
    Crypto { source: tibba_crypto::Error },

    /// 数据库操作失败
    #[snafu(display("{source}"))]
    Sqlx { source: sqlx::Error },
}

impl From<Error> for BaseError {
    fn from(val: Error) -> Self {
        match val {
            Error::ChallengeExpired => BaseError::new("challenge is expired")
                .with_category(ERROR_CATEGORY)
                .with_sub_category("challenge_expired")
                .with_status(401)
                .with_exception(false),
            Error::BadCredentials => BaseError::new("account or password is wrong")
                .with_category(ERROR_CATEGORY)
                .with_sub_category("bad_credentials")
                .with_status(401)
                .with_exception(false),
            Error::UserNotFound { account } => BaseError::new(format!("user not found: {account}"))
                .with_category(ERROR_CATEGORY)
                .with_sub_category("user_not_found")
                .with_status(401)
                .with_exception(false),
            Error::TooManyAttempts => {
                BaseError::new("too many failed login attempts, please retry later")
                    .with_category(ERROR_CATEGORY)
                    .with_sub_category("too_many_attempts")
                    .with_status(429)
                    .with_exception(false)
            }
            Error::AccountDisabled => BaseError::new("account is disabled")
                .with_category(ERROR_CATEGORY)
                .with_sub_category("account_disabled")
                .with_status(403)
                .with_exception(false),
            Error::OldPasswordRequired => BaseError::new("old password is required")
                .with_category(ERROR_CATEGORY)
                .with_sub_category("old_password_required")
                .with_status(400)
                .with_exception(false),
            Error::BlockingTask { source } => {
                BaseError::new(format!("blocking password task failed: {source}"))
                    .with_category(ERROR_CATEGORY)
                    .with_sub_category("blocking_task")
                    .with_status(500)
                    .with_exception(true)
            }
            Error::Crypto { source } => BaseError::from(source),
            Error::Sqlx { source } => BaseError::from(tibba_model::Error::Sqlx { source }),
        }
    }
}

/// 将 CPU 密集型 Argon2id 哈希放入阻塞线程池，避免阻塞异步运行时工作线程。
async fn hash_password_blocking(password: &str) -> Result<String> {
    let secret = password.as_bytes().to_vec();
    let hash = tokio::task::spawn_blocking(move || hash_password(&secret))
        .await
        .context(BlockingTaskSnafu)?
        .context(CryptoSnafu)?;
    Ok(hash)
}

/// 在阻塞线程池执行恒定时间逻辑的密码验证：账号不存在时对 `DUMMY_PASSWORD_HASH` 完成一次完整验证后返回 `Mismatch`，
/// 防止攻击者通过响应延迟探测账号是否存在。
async fn verify_user_password_constant_time(
    stored_hash: Option<&str>,
    candidate: &str,
) -> Result<PasswordCheck> {
    let normalized = stored_hash.filter(|s| !s.is_empty());
    let is_missing = normalized.is_none();
    let target = normalized
        .unwrap_or(DUMMY_PASSWORD_HASH.as_str())
        .to_string();
    let cand = candidate.as_bytes().to_vec();
    let check = tokio::task::spawn_blocking(move || verify_password(&target, &cand))
        .await
        .context(BlockingTaskSnafu)?
        .context(CryptoSnafu)?;
    if is_missing {
        Ok(PasswordCheck::Mismatch)
    } else {
        Ok(check)
    }
}

/// 在阻塞线程池完成 Argon2id 哈希并写回用户 `password` 列。
async fn update_password_blocking(pool: &PgPool, user_id: i64, password: &str) -> Result<()> {
    let password_hash = hash_password_blocking(password).await?;
    UserModel::new()
        .update_password(pool, user_id, &password_hash)
        .await?;
    Ok(())
}

/// 登录挑战接口的响应结构体。
#[derive(Serialize, ToSchema)]
struct LoginChallengeResp {
    /// 服务端生成时的 Unix 时间戳（秒），用于防重放校验。
    ts: i64,
    /// 对 `challenge` 和 `secret` 的 HMAC 签名，供客户端验证服务端身份。
    hash: String,
    /// 一次性登录挑战值，客户端须在登录请求中携带。
    challenge: String,
}

/// 生成登录挑战，返回 `{ ts, hash, challenge }`。
/// 客户端须在 60 秒内使用该登录挑战完成登录，超时后服务端拒绝。
#[utoipa::path(
    get,
    path = "/users/login/challenge",
    tag = "user",
    responses((status = 200, description = "防重放登录挑战", body = LoginChallengeResp))
)]
async fn login_challenge(State(secret): State<String>) -> JsonResult<LoginChallengeResp> {
    let challenge = uuid();
    let (ts, hash) = timestamp_hash(&challenge, &secret)?;

    Ok(Json(LoginChallengeResp {
        ts,
        hash,
        challenge,
    }))
}

/// 登录请求参数，含防重放登录挑战、用户凭据与可选会话通道。
#[derive(Deserialize, Validate, Debug, ToSchema)]
struct LoginParams {
    /// 客户端从 `/login/challenge` 获取的时间戳
    pub ts: i64,
    /// 客户端从 `/login/challenge` 获取的一次性登录挑战（UUID 格式）
    #[validate(custom(function = "x_uuid"))]
    pub challenge: String,
    /// 服务端对 `challenge` 的签名，用于校验登录挑战合法性（SHA-256 格式）
    #[validate(custom(function = "x_sha256"))]
    pub hash: String,
    /// 用户账号
    #[validate(custom(function = "x_user_account"))]
    pub account: String,
    /// 客户端对明文口令做 `sha256` 的结果；服务端再与库中 Argon2 哈希比对
    #[validate(custom(function = "x_user_password"))]
    pub password: String,
    /// 会话通道（`cookie` 或 `bearer`，默认 `cookie`）
    #[serde(default)]
    #[schema(value_type = String)]
    pub transport: SessionTransport,
}

fn is_timestamp_within_window(ts: i64, now_ts: i64) -> bool {
    ts.abs_diff(now_ts) <= 60
}

impl LoginParams {
    /// 校验登录挑战：
    /// - 开发/测试环境下 `ts <= 0` 时跳过校验；
    /// - 时间戳偏差超过 60 秒时拒绝（使用无溢出 `abs_diff` 防重放）；
    /// - 验证 HMAC 签名是否匹配。
    fn validate_challenge(&self, secret: &str) -> Result<()> {
        if self.ts <= 0 && (is_development() || is_test()) {
            return Ok(());
        }
        if !is_timestamp_within_window(self.ts, timestamp()) {
            return Err(Error::ChallengeExpired.into());
        }
        validate_timestamp_hash(self.ts, &self.challenge, &self.hash, secret)?;
        Ok(())
    }

    /// 校验并原子消费一次性登录挑战（`login_challenge:{challenge}` TTL 120s），防有效窗内重放。
    async fn consume_login_challenge(&self, secret: &str, cache: &RedisCache) -> Result<()> {
        self.validate_challenge(secret)?;
        if self.ts <= 0 && (is_development() || is_test()) {
            return Ok(());
        }
        let challenge_key = format!("login_challenge:{}", self.challenge);
        let locked = cache
            .lock(&challenge_key, Some(Duration::from_secs(120)))
            .await?;
        if !locked {
            return Err(Error::ChallengeExpired.into());
        }
        Ok(())
    }
}

/// `/me` 及登录接口的用户信息响应体。
#[derive(Debug, Clone, Serialize, Default, ToSchema)]
struct UserMeResp {
    /// 用户账号
    account: String,
    /// Session 过期时间（RFC3339 格式）
    expired_at: String,
    /// Session 签发时间（RFC3339 格式）
    issued_at: String,
    /// 服务端当前时间（RFC3339 格式）
    time: String,
    /// Session 是否可续期
    can_renew: bool,
    /// Bearer 通道下登录成功返回的用户令牌
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<String>,
    /// Bearer 通道下用户令牌的过期时间（RFC3339 格式）
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<String>,
    /// 昵称（可选）
    nickname: Option<String>,
    /// 手机号（可选）
    phone: Option<String>,
    /// 邮箱（可选）
    email: Option<String>,
    /// 头像 URL（可选）
    avatar: Option<String>,
    /// 角色列表（可选）
    roles: Option<Vec<String>>,
    /// 用户组列表（可选）
    groups: Option<Vec<String>>,
    /// 权限码列表
    permissions: Option<Vec<String>>,
    /// 是否已设置本地密码
    has_password: bool,
}

/// 用户登录接口。
/// 校验登录挑战后，用 Argon2 比对密码（`verify_password`，兼容旧 sha256 存量并无感升级）并建立 Session。
#[utoipa::path(
    post,
    path = "/users/login",
    tag = "user",
    request_body = LoginParams,
    responses(
        (status = 200, description = "登录成功返回用户信息（Bearer 通道含 token 与 expires_at）", body = UserMeResp),
        (status = 401, description = "账号或密码错误 / 登录挑战过期")
    )
)]
async fn login(
    State((secret, pool, cache)): State<(String, &'static PgPool, &'static RedisCache)>,
    session: Session,
    ClientIp(ip): ClientIp,
    JsonParams(params): JsonParams<LoginParams>,
) -> Result<Response> {
    params.consume_login_challenge(&secret, cache).await?;
    let account = params.account;
    let transport = params.transport;
    let ip_str = ip.to_string();

    // 暴力破解闸门：账号 / IP 在窗口内失败过多则直接 429，连密码都不再比对
    login_guard::ensure_not_locked(cache, &account, &ip_str).await?;

    let user = UserModel::new().get_by_account(pool, &account).await?;
    // 无论账号是否存在都走同等开销的 Argon2 验证，防止用户名枚举的时间侧信道
    let check = verify_user_password_constant_time(
        user.as_ref().map(|u| u.password.as_str()),
        &params.password,
    )
    .await?;

    let Some(user) = user else {
        login_guard::record_failure(cache, &account, &ip_str).await;
        return Err(Error::BadCredentials.into());
    };

    match check {
        PasswordCheck::Mismatch => {
            login_guard::record_failure(cache, &account, &ip_str).await;
            return Err(Error::BadCredentials.into());
        }
        PasswordCheck::MatchedNeedsRehash => {
            if let Err(err) = update_password_blocking(pool, user.id, &params.password).await {
                warn!(target: LOG_TARGET, account, error = %err, "password rehash to argon2 failed");
            }
        }
        PasswordCheck::Matched => {}
    }

    // 凭证正确：清账号失败计数（IP 计数保留，到期自动解锁）
    login_guard::clear_failures(cache, &account).await;
    let resp = establish_session(session.with_transport(transport), user, pool).await?;
    Ok(resp.into_response())
}

/// 密码校验通过后建立 Session 并返回用户信息响应。
async fn establish_session(
    session: Session,
    user: User,
    pool: &'static PgPool,
) -> Result<SessionResponse<Json<UserMeResp>>> {
    ensure_enabled(&user)?;
    let account = user.account.clone();
    let groups = user.groups.clone().unwrap_or_default();
    let roles = user.roles.clone().unwrap_or_default();
    let permissions = permissions_for_roles(&roles);

    let mut session = session
        .with_account(&account, user.id)
        .with_groups(groups)
        .with_roles(roles)
        .with_permissions(permissions.clone());
    session.save().await?;

    // 更新最后登录时间，失败不影响登录流程
    let _ = UserModel::new().update_last_login_at(pool, &account).await;

    let (token, expires_at) = if session.transport() == SessionTransport::Bearer {
        let tok = session
            .bearer_token()
            .ok_or(tibba_auth::Error::SessionIdEmpty)?;
        (Some(tok), Some(session.get_expired_at()))
    } else {
        (None, None)
    };

    let has_password = !user.password.is_empty();
    let info = UserMeResp {
        account,
        expired_at: session.get_expired_at(),
        issued_at: session.get_issued_at(),
        time: now(),
        can_renew: session.can_renew(),
        token,
        expires_at,
        nickname: user.nickname,
        phone: user.phone,
        email: user.email,
        avatar: user.avatar,
        roles: user.roles,
        groups: user.groups,
        permissions: Some(permissions),
        has_password,
    };

    Ok(SessionResponse(session, Json(info)))
}

/// 获取当前登录用户信息。
/// 若 Cookie 中无 device_id，则自动生成并写入；未登录时返回空的 `UserMeResp`。
#[utoipa::path(
    get,
    path = "/users/me",
    tag = "user",
    responses((status = 200, description = "当前用户信息；未登录时各字段为空", body = UserMeResp))
)]
async fn me(
    State(pool): State<&'static PgPool>,
    mut jar: CookieJar,
    session: Session,
) -> Result<(CookieJar, Json<UserMeResp>)> {
    let account = session.get_account();
    // 仅 Cookie 通道首次访问时生成设备 ID Cookie；Bearer 通道不下发任何 Set-Cookie
    if session.transport() == SessionTransport::Cookie && get_device_id_from_cookie(&jar).is_none()
    {
        jar = jar.add(generate_device_id_cookie());
    }
    if !session.is_login() {
        return Ok((jar, Json(UserMeResp::default())));
    }
    let user = UserModel::new()
        .get_by_account(pool, account)
        .await?
        .context(UserNotFoundSnafu {
            account: account.to_string(),
        })?;
    let has_password = !user.password.is_empty();
    let info = UserMeResp {
        account: account.to_string(),
        expired_at: session.get_expired_at(),
        issued_at: session.get_issued_at(),
        time: now(),
        can_renew: session.can_renew(),
        token: None,
        expires_at: None,
        nickname: user.nickname,
        phone: user.phone,
        email: user.email,
        avatar: user.avatar,
        roles: user.roles,
        groups: user.groups,
        permissions: Some(session.get_permissions().to_vec()),
        has_password,
    };

    Ok((jar, Json(info)))
}

/// 注册请求参数。
#[derive(Deserialize, Validate, ToSchema)]
struct RegisterParams {
    /// 新账号名（严格字符白名单）。
    #[validate(custom(function = "x_user_account_strict"))]
    account: String,
    /// 客户端对明文口令做 `sha256` 的结果
    #[validate(custom(function = "x_user_password"))]
    password: String,
}

/// 注册成功响应体。
#[derive(Serialize, ToSchema)]
struct RegisterResp {
    /// 新用户 ID
    id: u64,
    /// 注册账号
    account: String,
}

/// 注册新用户接口。
/// 默认不授予任何角色；若账号在配置 `basic.super_admins` 中则直接授予 `su`（后加入配置的账号仍于启动时补授）。
/// 注册成功后若配置了 `on_register` 回调，则异步触发；回调失败不影响注册结果。
#[utoipa::path(
    post,
    path = "/users/register",
    tag = "user",
    request_body = RegisterParams,
    responses((status = 200, description = "注册成功，返回新用户 id 与账号", body = RegisterResp))
)]
async fn register(
    State(state): State<RegisterState>,
    JsonParams(params): JsonParams<RegisterParams>,
) -> JsonResult<RegisterResp> {
    let password_hash = hash_password_blocking(&params.password).await?;
    let roles = initial_roles_for_account(&state.super_admins, &params.account);
    let mut tx = state.pool.begin().await.context(SqlxSnafu)?;
    let row: (i64,) = sqlx::query_as(
        r#"INSERT INTO users (status, account, password, roles)
           VALUES ($1, $2, $3, $4)
           RETURNING id"#,
    )
    .bind(Status::Enabled as i16)
    .bind(&params.account)
    .bind(&password_hash)
    .bind(SqlxJson(&roles))
    .fetch_one(&mut *tx)
    .await
    .context(SqlxSnafu)?;
    tx.commit().await.context(SqlxSnafu)?;

    if !roles.is_empty() {
        warn!(target: LOG_TARGET, account = %params.account, "granted super admin role on registration");
    }

    let id = u64::try_from(row.0).unwrap_or(0);
    if let Some(cb) = &state.on_register {
        cb(row.0).await;
    }

    Ok(Json(RegisterResp {
        id,
        account: params.account,
    }))
}

/// 刷新 Session 有效期。仅当 Session 满足续期条件时才执行续期操作。
#[utoipa::path(
    patch,
    path = "/users/refresh",
    tag = "user",
    responses((status = 200, description = "已续期（或不满足续期条件时原样返回）"))
)]
async fn refresh_session(mut session: UserSession) -> Result<Session> {
    if !session.can_renew() {
        return Ok(session.into());
    }
    session.refresh();
    session.save().await?;
    Ok(session.into())
}

/// 登出接口，销毁当前服务端 Redis Session 并下发清除 Cookie。
#[utoipa::path(
    delete,
    path = "/users/logout",
    tag = "user",
    responses((status = 200, description = "已登出，服务端与客户端 Session 已销毁"))
)]
async fn logout(mut session: Session) -> Result<Session> {
    session.destroy().await?;
    Ok(session)
}

/// 更新用户资料的请求参数（所有字段均为可选）。
#[derive(Deserialize, Validate, ToSchema)]
struct UpdateProfileParams {
    #[validate(length(max = 100))]
    nickname: Option<String>,
    #[validate(length(max = 64))]
    phone: Option<String>,
    #[validate(custom(function = "x_user_email"))]
    email: Option<String>,
    #[validate(url)]
    avatar: Option<String>,
}

/// 更新当前登录用户的个人资料，成功返回 204 No Content。
#[utoipa::path(
    patch,
    path = "/users/profile",
    tag = "user",
    request_body = UpdateProfileParams,
    responses((status = 204, description = "资料更新成功"))
)]
async fn update_profile(
    State(pool): State<&'static PgPool>,
    session: UserSession,
    JsonParams(params): JsonParams<UpdateProfileParams>,
) -> Result<StatusCode> {
    let account = session.get_account();
    let update = UserUpdateParams {
        nickname: params.nickname,
        phone: params.phone,
        email: params.email,
        avatar: params.avatar,
        ..Default::default()
    };
    UserModel::new()
        .update_by_account(pool, account, update)
        .await?;

    Ok(StatusCode::NO_CONTENT)
}

/// 修改或首次设置密码请求参数（密码均由前端做 SHA-256 摘要，与登录/注册口径一致）。
#[derive(Deserialize, Validate, ToSchema)]
struct ChangePasswordParams {
    /// 旧密码 SHA-256 摘要；仅当当前账号已设置密码时必填
    #[serde(default)]
    old_password: Option<String>,
    /// 新密码 SHA-256 摘要
    #[validate(custom(function = "x_user_password"))]
    new_password: String,
}

/// Bearer 通道下修改密码后返回的新用户令牌。
#[derive(Serialize, ToSchema)]
struct ChangePasswordResp {
    token: String,
    expires_at: String,
}

/// 修改当前登录用户密码，成功后吊销其它会话并轮换保留当前会话。
#[utoipa::path(
    patch,
    path = "/users/password",
    tag = "user",
    request_body = ChangePasswordParams,
    responses(
        (status = 200, description = "Bearer 通道：密码已更新，返回轮换后的新用户令牌", body = ChangePasswordResp),
        (status = 204, description = "Cookie 通道：密码已更新并吊销其余历史会话"),
        (status = 400, description = "缺少旧密码或新密码格式非法"),
        (status = 401, description = "旧密码校验失败或未登录")
    )
)]
async fn change_password(
    State(pool): State<&'static PgPool>,
    session: UserSession,
    JsonParams(params): JsonParams<ChangePasswordParams>,
) -> Result<Response> {
    let current_session: Session = session.into();
    let user_id = current_session.get_user_id();
    let Ok(uid) = u64::try_from(user_id) else {
        return Err(Error::BadCredentials.into());
    };
    let user = UserModel::new()
        .get_by_id(pool, uid)
        .await?
        .context(UserNotFoundSnafu {
            account: current_session.get_account().to_string(),
        })?;
    ensure_enabled(&user)?;

    if !user.password.is_empty() {
        let old_pwd = params
            .old_password
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(Error::OldPasswordRequired)?;
        let check = verify_user_password_constant_time(Some(&user.password), old_pwd).await?;
        if matches!(check, PasswordCheck::Mismatch) {
            return Err(Error::BadCredentials.into());
        }
    }

    update_password_blocking(pool, user.id, &params.new_password).await?;
    current_session.revoke_user(user.id).await?;

    let groups = user.groups.clone().unwrap_or_default();
    let roles = user.roles.clone().unwrap_or_default();
    let permissions = permissions_for_roles(&roles);
    let mut refreshed = current_session
        .with_account(&user.account, user.id)
        .with_groups(groups)
        .with_roles(roles)
        .with_permissions(permissions);
    refreshed.save().await?;

    if refreshed.transport() == SessionTransport::Bearer {
        let token = refreshed
            .bearer_token()
            .ok_or(tibba_auth::Error::SessionIdEmpty)?;
        return Ok((
            StatusCode::OK,
            Json(ChangePasswordResp {
                token,
                expires_at: refreshed.get_expired_at(),
            }),
        )
            .into_response());
    }

    Ok(SessionResponse(refreshed, StatusCode::NO_CONTENT).into_response())
}

/// 构建用户路由所需的参数。
pub struct UserRouterParams {
    /// 用于登录挑战签名的密钥
    secret: String,
    /// 数据库连接池
    pool: &'static PgPool,
    /// Redis 缓存（存储登录防爆破计数与一次性登录挑战）
    cache: &'static RedisCache,
    /// 超级管理员账号白名单（注册命中时直接授予 `su`）
    super_admins: Vec<String>,
    /// 注册成功后的回调，可选。失败不影响注册流程。
    on_register: Option<OnRegisterFn>,
}

impl UserRouterParams {
    /// 以必填的登录挑战签名密钥、数据库连接池和 Redis 缓存构造用户路由参数。
    #[must_use]
    pub fn new(
        secret: impl Into<String>,
        pool: &'static PgPool,
        cache: &'static RedisCache,
    ) -> Self {
        Self {
            secret: secret.into(),
            pool,
            cache,
            super_admins: Vec::new(),
            on_register: None,
        }
    }

    /// 设置配置白名单内的超级管理员账号，支持链式调用。
    #[must_use]
    pub fn with_super_admins(mut self, super_admins: Vec<String>) -> Self {
        self.super_admins = super_admins;
        self
    }

    /// 设置注册成功后的异步回调，支持链式调用（供派生项目按需接入注册后逻辑）。
    #[allow(dead_code)]
    #[must_use]
    pub fn with_on_register(mut self, cb: OnRegisterFn) -> Self {
        self.on_register = Some(cb);
        self
    }
}

/// 创建用户认证、资料与会话管理路由。
pub fn new_user_router(params: UserRouterParams) -> Router {
    let name = "user";

    let register_limit =
        RedisIpRateLimit::new(params.cache, "register", REGISTER_RATE_MAX, RATE_WINDOW);
    let login_limit = RedisIpRateLimit::new(params.cache, "login", LOGIN_RATE_MAX, RATE_WINDOW);

    Router::new()
        .route(
            "/login/challenge",
            get(login_challenge)
                .with_state(params.secret.clone())
                .layer(from_fn_with_state(
                    (name, "login_challenge").into(),
                    user_tracker,
                ))
                .layer(from_fn_with_state(login_limit.clone(), redis_ip_rate_limit)),
        )
        .route(
            "/login",
            post(login)
                .with_state((params.secret, params.pool, params.cache))
                .layer(from_fn_with_state((name, "login").into(), user_tracker))
                .layer(from_fn_with_state(login_limit, redis_ip_rate_limit)),
        )
        .route("/me", get(me).with_state(params.pool))
        .route("/refresh", patch(refresh_session))
        .route(
            "/register",
            post(register)
                .with_state(RegisterState {
                    pool: params.pool,
                    super_admins: Arc::new(params.super_admins.into_iter().collect()),
                    on_register: params.on_register,
                })
                .layer(from_fn_with_state((name, "register").into(), user_tracker))
                .layer(from_fn_with_state(register_limit, redis_ip_rate_limit)),
        )
        .route(
            "/logout",
            delete(logout).layer(from_fn_with_state((name, "logout").into(), user_tracker)),
        )
        .route("/profile", patch(update_profile).with_state(params.pool))
        .route("/password", patch(change_password).with_state(params.pool))
}

/// 本路由模块 OpenAPI 文档片段。
#[derive(OpenApi)]
#[openapi(
    paths(
        login_challenge,
        login,
        me,
        refresh_session,
        register,
        logout,
        update_profile,
        change_password,
    ),
    tags((name = "user", description = "用户认证、资料与会话管理"))
)]
struct UserApiDoc;

/// 返回 user 路由的 OpenAPI 文档片段，供全局文档合并。
pub fn openapi() -> utoipa::openapi::OpenApi {
    UserApiDoc::openapi()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_challenge_validation_handles_extreme_timestamps_without_overflow() {
        assert!(!is_timestamp_within_window(i64::MIN, 1_700_000_000));
        assert!(!is_timestamp_within_window(i64::MAX, 1_700_000_000));
        assert!(is_timestamp_within_window(1_700_000_000, 1_700_000_050));

        let secret = "test-secret";
        let challenge = uuid();
        let (ts, hash) = timestamp_hash(&challenge, secret).expect("timestamp_hash");
        let valid_params = LoginParams {
            ts,
            challenge: challenge.clone(),
            hash: hash.clone(),
            account: "alice".to_string(),
            password: "a".repeat(64),
            transport: SessionTransport::Cookie,
        };
        assert!(valid_params.validate_challenge(secret).is_ok());

        let overflow_params = LoginParams {
            ts: i64::MAX,
            challenge,
            hash,
            account: "alice".to_string(),
            password: "a".repeat(64),
            transport: SessionTransport::Bearer,
        };
        let err = overflow_params
            .validate_challenge(secret)
            .expect_err("extreme timestamp must be rejected");
        assert_eq!(err.status(), 401);
        assert_eq!(err.sub_category(), Some("challenge_expired"));
    }

    #[tokio::test]
    async fn constant_time_password_verify_covers_missing_and_present_hashes() {
        let secret = "deadbeef".repeat(8);
        let hashed = hash_password_blocking(&secret)
            .await
            .expect("hash password");

        assert!(matches!(
            verify_user_password_constant_time(None, &secret)
                .await
                .expect("missing user check"),
            PasswordCheck::Mismatch
        ));
        assert!(matches!(
            verify_user_password_constant_time(Some(""), &secret)
                .await
                .expect("empty hash user check"),
            PasswordCheck::Mismatch
        ));
        assert!(matches!(
            verify_user_password_constant_time(Some(&hashed), &secret)
                .await
                .expect("valid user check"),
            PasswordCheck::Matched
        ));
        assert!(matches!(
            verify_user_password_constant_time(Some(&hashed), &"0".repeat(64))
                .await
                .expect("wrong password check"),
            PasswordCheck::Mismatch
        ));
    }

    #[test]
    fn initial_roles_grants_su_only_for_configured_super_admins() {
        let super_admins: HashSet<String> = ["vicanso".to_string()].into_iter().collect();
        assert_eq!(
            initial_roles_for_account(&super_admins, "vicanso"),
            vec![ROLE_SUPER_ADMIN.to_string()]
        );
        assert!(initial_roles_for_account(&super_admins, "Vicanso").is_empty());
        assert!(initial_roles_for_account(&super_admins, "alice").is_empty());
    }
}
