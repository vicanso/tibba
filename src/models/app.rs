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

//! 应用凭证数据模型与加密/校验辅助。

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Serialize;
use snafu::Snafu;
use sqlx::types::Json;
use sqlx::{FromRow, PgPool, Postgres, QueryBuilder};
use std::fmt;
use std::sync::Arc;
use tibba_cache::RedisCache;
use tibba_crypto::SecretCipher;
use tibba_error::Error as BaseError;
use tibba_middleware::{
    AppAuthState, AppCredentialLoader, AppLastUsedUpdater, AppSecretUnsealer, CachedAppCredential,
};
use tibba_model::{ACTIVE_WHERE, ModelListParams, escape_like, format_datetime};
use tibba_util::parse_ip_net;
use time::PrimitiveDateTime;
use utoipa::ToSchema;
use zeroize::Zeroizing;

const ERROR_CATEGORY: &str = "app";
const APP_CREDENTIAL_DOMAIN: &str = "app_credential";
const APP_ORDERABLE_COLUMNS: &[&str] = &["id", "created", "modified", "name", "status"];

#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("{source}"))]
    Sqlx { source: sqlx::Error },
    #[snafu(display("{message}"))]
    Validation { message: String },
    #[snafu(display("{message}"))]
    Crypto { message: String },
}

impl From<Error> for BaseError {
    fn from(val: Error) -> Self {
        match val {
            Error::Sqlx { source } => BaseError::from(tibba_model::Error::Sqlx { source }),
            Error::Validation { message } => BaseError::new(message)
                .with_category(ERROR_CATEGORY)
                .with_sub_category("validation")
                .with_status(400),
            Error::Crypto { message } => BaseError::new(message)
                .with_category(ERROR_CATEGORY)
                .with_sub_category("crypto")
                .with_status(500)
                .with_exception(true),
        }
    }
}

type Result<T, E = BaseError> = std::result::Result<T, E>;

/// 封装 `app_secret` 静态加密/解密（`domain = "app_credential"`，`aad = app_id`）。
pub struct AppSecretCipher {
    cipher: SecretCipher,
}

impl fmt::Debug for AppSecretCipher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppSecretCipher")
            .field("cipher", &"[REDACTED]")
            .finish()
    }
}

impl AppSecretCipher {
    #[must_use]
    pub fn from_app_secret(secret: &str) -> Self {
        Self {
            cipher: SecretCipher::from_app_secret(secret, APP_CREDENTIAL_DOMAIN),
        }
    }

    pub fn seal(&self, app_id: &str, plaintext: &str) -> Result<String> {
        Ok(self
            .cipher
            .encrypt_with_aad(plaintext.as_bytes(), app_id.as_bytes())?)
    }

    pub fn open(&self, app_id: &str, ciphertext: &str) -> Result<Zeroizing<String>> {
        let raw = self
            .cipher
            .decrypt_with_aad(ciphertext, app_id.as_bytes())?;
        let text = String::from_utf8(raw).map_err(|e| Error::Crypto {
            message: format!("invalid app secret utf-8: {e}"),
        })?;
        Ok(Zeroizing::new(text))
    }
}

/// 生成唯一 `app_id`：`"app_"` + 24 位 `[0-9a-z]` 随机字符（拒绝采样避免取模偏差）。
pub fn generate_app_id() -> Result<String> {
    const ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    const LIMIT: u8 = 252; // 36 * 7
    let mut out = String::with_capacity(28);
    out.push_str("app_");
    let mut buf = [0u8; 48];
    while out.len() < 28 {
        getrandom::fill(&mut buf).map_err(|e| Error::Crypto {
            message: format!("generate app id random failed: {e}"),
        })?;
        for &b in &buf {
            if b < LIMIT {
                out.push(ALPHABET[(b % 36) as usize] as char);
                if out.len() == 28 {
                    break;
                }
            }
        }
    }
    Ok(out)
}

/// 生成 32 字节随机 `app_secret` 并编码为 `URL_SAFE_NO_PAD`。
pub fn generate_app_secret() -> Result<Zeroizing<String>> {
    let mut raw = Zeroizing::new([0u8; 32]);
    getrandom::fill(raw.as_mut()).map_err(|e| Error::Crypto {
        message: format!("generate app secret random failed: {e}"),
    })?;
    Ok(Zeroizing::new(URL_SAFE_NO_PAD.encode(*raw)))
}

fn is_valid_perm_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

/// 校验应用绑定权限码列表（ADR-0003）：
/// - 非空；
/// - 不得包含通配符 `*`；
/// - 不得包含 `app` 或 `app:*` 等应用管理权限；
/// - 每项须为 `<resource>:<action>`（允许非 `app` 资源的末段为 `*`，如 `note:*`）。
pub fn validate_app_permissions(perms: &[String]) -> Result<()> {
    if perms.is_empty() {
        return Err(Error::Validation {
            message: "permissions must not be empty".to_string(),
        }
        .into());
    }
    for perm in perms {
        if perm == "*" || perm == "app" || perm.starts_with("app:") {
            return Err(Error::Validation {
                message: format!("forbidden app permission: {perm}"),
            }
            .into());
        }
        let segments: Vec<&str> = perm.split(':').collect();
        if segments.len() < 2 {
            return Err(Error::Validation {
                message: format!("invalid permission format: {perm}"),
            }
            .into());
        }
        let (last, init) = segments.split_last().ok_or_else(|| Error::Validation {
            message: format!("invalid permission format: {perm}"),
        })?;
        if init.iter().any(|seg| !is_valid_perm_segment(seg)) {
            return Err(Error::Validation {
                message: format!("invalid permission format: {perm}"),
            }
            .into());
        }
        if *last != "*" && !is_valid_perm_segment(last) {
            return Err(Error::Validation {
                message: format!("invalid permission format: {perm}"),
            }
            .into());
        }
    }
    Ok(())
}

/// 校验并规范化非空来源 IP/CIDR 白名单。
pub fn validate_allowed_ips(ips: &[String]) -> Result<Vec<String>> {
    if ips.is_empty() {
        return Err(Error::Validation {
            message: "allowed_ips must not be empty".to_string(),
        }
        .into());
    }
    let mut normalized = Vec::with_capacity(ips.len());
    for raw in ips {
        let net = parse_ip_net(raw.trim()).map_err(|e| Error::Validation {
            message: format!("invalid allowed_ips entry {raw:?}: {e}"),
        })?;
        normalized.push(net.to_string());
    }
    Ok(normalized)
}

#[derive(FromRow)]
struct AppRow {
    id: i64,
    app_id: String,
    name: String,
    permissions: Json<Vec<String>>,
    allowed_ips: Json<Vec<String>>,
    status: i16,
    remark: String,
    created_by: i64,
    last_used_at: Option<PrimitiveDateTime>,
    created: PrimitiveDateTime,
    modified: PrimitiveDateTime,
}

#[derive(FromRow)]
struct CachedAppRow {
    app_id: String,
    secret_ciphertext: String,
    permissions: Json<Vec<String>>,
    allowed_ips: Json<Vec<String>>,
    status: i16,
}

/// 对外返回的应用详情（永不含 `secret_ciphertext` 与 `app_secret`）。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AppInfo {
    pub id: i64,
    pub app_id: String,
    pub name: String,
    pub permissions: Vec<String>,
    pub allowed_ips: Vec<String>,
    pub status: i16,
    pub remark: String,
    pub created_by: i64,
    pub last_used_at: Option<String>,
    pub created: String,
    pub modified: String,
}

impl From<AppRow> for AppInfo {
    fn from(row: AppRow) -> Self {
        Self {
            id: row.id,
            app_id: row.app_id,
            name: row.name,
            permissions: row.permissions.0,
            allowed_ips: row.allowed_ips.0,
            status: row.status,
            remark: row.remark,
            created_by: row.created_by,
            last_used_at: row.last_used_at.map(format_datetime),
            created: format_datetime(row.created),
            modified: format_datetime(row.modified),
        }
    }
}

/// 创建应用凭证响应（仅此次返回明文 `app_secret`）。
#[derive(Clone, Serialize, ToSchema)]
pub struct CreateAppResp {
    #[serde(flatten)]
    pub app: AppInfo,
    pub app_secret: String,
}

impl fmt::Debug for CreateAppResp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CreateAppResp")
            .field("app", &self.app)
            .field("app_secret", &"[REDACTED]")
            .finish()
    }
}

/// 轮换密钥响应（仅此次返回明文 `app_secret`）。
#[derive(Clone, Serialize, ToSchema)]
pub struct RotateSecretResp {
    pub app_id: String,
    pub app_secret: String,
}

impl fmt::Debug for RotateSecretResp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RotateSecretResp")
            .field("app_id", &self.app_id)
            .field("app_secret", &"[REDACTED]")
            .finish()
    }
}

pub struct AppInsertParams<'a> {
    pub app_id: &'a str,
    pub name: &'a str,
    pub secret_ciphertext: &'a str,
    pub permissions: &'a [String],
    pub allowed_ips: &'a [String],
    pub remark: &'a str,
    pub created_by: i64,
}

#[derive(Default)]
pub struct AppUpdateParams<'a> {
    pub name: Option<&'a str>,
    pub permissions: Option<&'a [String]>,
    pub allowed_ips: Option<&'a [String]>,
    pub status: Option<i16>,
    pub remark: Option<&'a str>,
}

const APP_SELECT_COLS: &str = "id, app_id, name, permissions, allowed_ips, status, remark, created_by, last_used_at, created, modified";

pub async fn insert_app(pool: &PgPool, params: AppInsertParams<'_>) -> Result<AppInfo> {
    let row: AppRow = sqlx::query_as(
        "INSERT INTO apps (app_id, name, secret_ciphertext, permissions, allowed_ips, status, remark, created_by) \
         VALUES ($1, $2, $3, $4, $5, 1, $6, $7) \
         RETURNING id, app_id, name, permissions, allowed_ips, status, remark, created_by, last_used_at, created, modified",
    )
    .bind(params.app_id)
    .bind(params.name)
    .bind(params.secret_ciphertext)
    .bind(Json(params.permissions.to_vec()))
    .bind(Json(params.allowed_ips.to_vec()))
    .bind(params.remark)
    .bind(params.created_by)
    .fetch_one(pool)
    .await
    .map_err(|source| Error::Sqlx { source })?;
    Ok(row.into())
}

pub async fn get_app_by_app_id(pool: &PgPool, app_id: &str) -> Result<Option<AppInfo>> {
    let row: Option<AppRow> = sqlx::query_as(
        "SELECT id, app_id, name, permissions, allowed_ips, status, remark, created_by, last_used_at, created, modified \
         FROM apps WHERE deleted_at IS NULL AND app_id = $1 LIMIT 1",
    )
    .bind(app_id)
    .fetch_optional(pool)
    .await
    .map_err(|source| Error::Sqlx { source })?;
    Ok(row.map(AppInfo::from))
}

pub async fn list_apps_and_count(
    pool: &PgPool,
    params: &ModelListParams,
) -> Result<(Vec<AppInfo>, i64)> {
    let keyword_pattern = params
        .keyword
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|kw| format!("%{}%", escape_like(kw)));

    let mut count_qb = QueryBuilder::<Postgres>::new("SELECT COUNT(*)::BIGINT FROM apps");
    count_qb.push(ACTIVE_WHERE);
    if let Some(ref pattern) = keyword_pattern {
        count_qb.push(" AND (name ILIKE ");
        count_qb.push_bind(pattern.as_str());
        count_qb.push(r#" ESCAPE '\' OR app_id ILIKE "#);
        count_qb.push_bind(pattern.as_str());
        count_qb.push(r#" ESCAPE '\')"#);
    }
    let count: i64 = count_qb
        .build_query_scalar()
        .fetch_one(pool)
        .await
        .map_err(|source| Error::Sqlx { source })?;

    let mut list_qb = QueryBuilder::<Postgres>::new(
        "SELECT id, app_id, name, permissions, allowed_ips, status, remark, created_by, last_used_at, created, modified FROM apps",
    );
    list_qb.push(ACTIVE_WHERE);
    if let Some(ref pattern) = keyword_pattern {
        list_qb.push(" AND (name ILIKE ");
        list_qb.push_bind(pattern.as_str());
        list_qb.push(r#" ESCAPE '\' OR app_id ILIKE "#);
        list_qb.push_bind(pattern.as_str());
        list_qb.push(r#" ESCAPE '\')"#);
    }
    params.push_pagination(&mut list_qb, APP_ORDERABLE_COLUMNS);

    let rows: Vec<AppRow> = list_qb
        .build_query_as()
        .fetch_all(pool)
        .await
        .map_err(|source| Error::Sqlx { source })?;
    Ok((rows.into_iter().map(AppInfo::from).collect(), count))
}

pub async fn update_app_by_app_id(
    pool: &PgPool,
    app_id: &str,
    params: AppUpdateParams<'_>,
) -> Result<Option<AppInfo>> {
    let mut qb = QueryBuilder::<Postgres>::new("UPDATE apps SET modified = NOW()");
    if let Some(name) = params.name {
        qb.push(", name = ");
        qb.push_bind(name);
    }
    if let Some(permissions) = params.permissions {
        qb.push(", permissions = ");
        qb.push_bind(Json(permissions.to_vec()));
    }
    if let Some(allowed_ips) = params.allowed_ips {
        qb.push(", allowed_ips = ");
        qb.push_bind(Json(allowed_ips.to_vec()));
    }
    if let Some(status) = params.status {
        qb.push(", status = ");
        qb.push_bind(status);
    }
    if let Some(remark) = params.remark {
        qb.push(", remark = ");
        qb.push_bind(remark);
    }
    qb.push(" WHERE app_id = ");
    qb.push_bind(app_id);
    qb.push(" AND deleted_at IS NULL RETURNING ");
    qb.push(APP_SELECT_COLS);

    let row: Option<AppRow> = qb
        .build_query_as()
        .fetch_optional(pool)
        .await
        .map_err(|source| Error::Sqlx { source })?;
    Ok(row.map(AppInfo::from))
}

pub async fn rotate_app_secret_by_app_id(
    pool: &PgPool,
    app_id: &str,
    secret_ciphertext: &str,
) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE apps SET secret_ciphertext = $1, modified = NOW() \
         WHERE app_id = $2 AND deleted_at IS NULL",
    )
    .bind(secret_ciphertext)
    .bind(app_id)
    .execute(pool)
    .await
    .map_err(|source| Error::Sqlx { source })?;
    Ok(result.rows_affected() > 0)
}

pub async fn soft_delete_app_by_app_id(pool: &PgPool, app_id: &str) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE apps SET deleted_at = NOW(), modified = NOW() \
         WHERE app_id = $1 AND deleted_at IS NULL",
    )
    .bind(app_id)
    .execute(pool)
    .await
    .map_err(|source| Error::Sqlx { source })?;
    Ok(result.rows_affected() > 0)
}

pub async fn touch_app_last_used(pool: &PgPool, app_id: &str) -> Result<()> {
    sqlx::query("UPDATE apps SET last_used_at = NOW() WHERE app_id = $1 AND deleted_at IS NULL")
        .bind(app_id)
        .execute(pool)
        .await
        .map_err(|source| Error::Sqlx { source })?;
    Ok(())
}

pub async fn load_cached_app_credential(
    pool: &PgPool,
    app_id: &str,
) -> Result<Option<CachedAppCredential>> {
    let row: Option<CachedAppRow> = sqlx::query_as(
        "SELECT app_id, secret_ciphertext, permissions, allowed_ips, status \
         FROM apps WHERE deleted_at IS NULL AND app_id = $1 LIMIT 1",
    )
    .bind(app_id)
    .fetch_optional(pool)
    .await
    .map_err(|source| Error::Sqlx { source })?;
    Ok(row.map(|r| CachedAppCredential {
        app_id: r.app_id,
        secret_ciphertext: r.secret_ciphertext,
        permissions: r.permissions.0,
        allowed_ips: r.allowed_ips.0,
        status: r.status,
    }))
}

/// 组装供 [`tibba_middleware::app_auth`] 使用的中间件状态（Loader / SecretCipher 解密 / `last_used_at` 异步更新）。
#[must_use]
pub fn build_app_auth_state(
    pool: &'static PgPool,
    cache: &'static RedisCache,
    secret: &str,
) -> AppAuthState {
    let cipher = Arc::new(AppSecretCipher::from_app_secret(secret));
    let loader: AppCredentialLoader = Arc::new(move |app_id: String| {
        Box::pin(async move { load_cached_app_credential(pool, &app_id).await })
    });
    let unsealer: AppSecretUnsealer =
        Arc::new(move |ciphertext: &str, app_id: &str| cipher.open(app_id, ciphertext));
    let last_used_updater: AppLastUsedUpdater = Arc::new(move |app_id: String| {
        Box::pin(async move { touch_app_last_used(pool, &app_id).await })
    });
    AppAuthState::new(cache, loader, unsealer).with_last_used_updater(last_used_updater)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_id_and_secret_generation_and_cipher_round_trip() {
        let id = generate_app_id().expect("app_id");
        assert!(id.starts_with("app_"));
        assert_eq!(id.len(), 28);
        assert!(
            id[4..]
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        );

        let secret = generate_app_secret().expect("app_secret");
        assert!(secret.len() >= 42);

        let cipher = AppSecretCipher::from_app_secret("0123456789abcdef0123456789abcdef");
        let sealed = cipher.seal(&id, secret.as_str()).expect("seal");
        let opened = cipher.open(&id, &sealed).expect("open");
        assert_eq!(opened.as_str(), secret.as_str());
        assert!(cipher.open("app_wrong", &sealed).is_err());
    }

    #[test]
    fn permission_and_allowed_ips_validation() {
        assert!(validate_app_permissions(&["note:read".into(), "note:*".into()]).is_ok());
        assert!(validate_app_permissions(&[]).is_err());
        assert!(validate_app_permissions(&["*".into()]).is_err());
        assert!(validate_app_permissions(&["app:*".into()]).is_err());
        assert!(validate_app_permissions(&["app:read".into()]).is_err());
        assert!(validate_app_permissions(&["app".into()]).is_err());
        assert!(validate_app_permissions(&["invalid".into()]).is_err());
        assert!(validate_app_permissions(&["Note:read".into()]).is_err());

        assert!(validate_allowed_ips(&[]).is_err());
        assert!(validate_allowed_ips(&["not-an-ip".into()]).is_err());
        let normalized =
            validate_allowed_ips(&["127.0.0.1".into(), "10.0.0.0/8".into()]).expect("ips");
        assert_eq!(normalized, vec!["127.0.0.1/32", "10.0.0.0/8"]);
    }
}
