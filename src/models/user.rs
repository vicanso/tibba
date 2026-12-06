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

//! 精简版用户数据模型，对应 `users` 表。

use serde::{Deserialize, Serialize};
use snafu::{ResultExt, Snafu};
use sqlx::types::Json;
use sqlx::{FromRow, Pool, Postgres, QueryBuilder};
use std::collections::HashSet;
use std::fmt;
use tibba_error::Error as BaseError;
use tibba_model::{
    ACTIVE_WHERE, ModelListParams, Status, checked_db_id, ensure_affected, escape_like,
    format_datetime,
};
use time::PrimitiveDateTime;

/// 管理员角色名。
pub const ROLE_ADMIN: &str = "admin";
/// 超级管理员角色名。
pub const ROLE_SUPER_ADMIN: &str = "su";

const USER_ORDERABLE_COLUMNS: &[&str] = &[
    "id",
    "created",
    "modified",
    "account",
    "status",
    "last_login_at",
];

const ERROR_CATEGORY: &str = "user_model";

#[derive(Debug, Snafu)]
pub enum Error {
    #[snafu(display("{source}"))]
    Sqlx { source: sqlx::Error },
    #[snafu(display("{source}"))]
    Model { source: tibba_model::Error },
    #[snafu(display("{message}"))]
    Validation { message: String },
}

impl From<Error> for BaseError {
    fn from(val: Error) -> Self {
        match val {
            Error::Sqlx { source } => BaseError::from(tibba_model::Error::Sqlx { source }),
            Error::Model { source } => BaseError::from(source),
            Error::Validation { message } => BaseError::new(message)
                .with_category(ERROR_CATEGORY)
                .with_sub_category("validation")
                .with_status(400),
        }
    }
}

type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(FromRow)]
struct UserSchema {
    id: i64,
    status: i16,
    created: PrimitiveDateTime,
    modified: PrimitiveDateTime,
    account: String,
    password: String,
    nickname: Option<String>,
    phone: Option<String>,
    roles: Option<Json<Vec<String>>>,
    groups: Option<Json<Vec<String>>>,
    remark: Option<String>,
    email: Option<String>,
    avatar: Option<String>,
    last_login_at: Option<PrimitiveDateTime>,
}

/// 对外用户实体；`password` 字段禁止序列化输出与反序列化注入。
#[derive(Deserialize, Serialize)]
pub struct User {
    pub id: i64,
    pub status: i16,
    pub created: String,
    pub modified: String,
    pub account: String,
    #[serde(skip_serializing, skip_deserializing, default)]
    pub password: String,
    pub nickname: Option<String>,
    pub phone: Option<String>,
    pub roles: Option<Vec<String>>,
    pub groups: Option<Vec<String>>,
    pub remark: Option<String>,
    pub email: Option<String>,
    pub avatar: Option<String>,
    pub last_login_at: Option<String>,
}

impl fmt::Debug for User {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("User")
            .field("id", &self.id)
            .field("status", &self.status)
            .field("account", &self.account)
            .field("password", &"<redacted>")
            .field("nickname", &self.nickname)
            .field("roles", &self.roles)
            .field("groups", &self.groups)
            .field("created", &self.created)
            .field("modified", &self.modified)
            .finish()
    }
}

impl User {
    /// 账号是否处于启用状态。禁用账号不得建立登录态或修改密码。
    pub fn is_enabled(&self) -> bool {
        self.status == Status::Enabled as i16
    }

    /// 判断用户是否持有指定角色。
    #[must_use]
    pub fn has_role(&self, role: &str) -> bool {
        self.roles
            .as_ref()
            .is_some_and(|roles| roles.iter().any(|r| r == role))
    }
}

impl From<UserSchema> for User {
    fn from(user: UserSchema) -> Self {
        Self {
            id: user.id,
            status: user.status,
            created: format_datetime(user.created),
            modified: format_datetime(user.modified),
            account: user.account,
            password: user.password,
            nickname: user.nickname,
            phone: user.phone,
            roles: user.roles.map(|roles| roles.0),
            groups: user.groups.map(|groups| groups.0),
            remark: user.remark,
            email: user.email,
            avatar: user.avatar,
            last_login_at: user.last_login_at.map(format_datetime),
        }
    }
}

/// 更新用户资料 / 角色参数（所有字段均为可选）。
#[derive(Debug, Clone, Deserialize, Default)]
pub struct UserUpdateParams {
    pub nickname: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub avatar: Option<String>,
    pub roles: Option<Vec<String>>,
    pub groups: Option<Vec<String>>,
    pub status: Option<i16>,
}

fn is_valid_role_or_group_item(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':' | b'*'))
}

fn is_valid_assignable_role(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s != ROLE_SUPER_ADMIN
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn validate_status(status: i16) -> Result<()> {
    if status != Status::Disabled as i16 && status != Status::Enabled as i16 {
        return Err(Error::Validation {
            message: format!("invalid user status: {status}"),
        });
    }
    Ok(())
}

fn push_user_list_filters(
    qb: &mut QueryBuilder<Postgres>,
    status: Option<i16>,
    keyword_pattern: Option<&str>,
) {
    qb.push(ACTIVE_WHERE);
    if let Some(st) = status {
        qb.push(" AND status = ");
        qb.push_bind(st);
    }
    if let Some(pattern) = keyword_pattern {
        qb.push(" AND (account ILIKE ");
        qb.push_bind(pattern.to_string());
        qb.push(r#" ESCAPE '\' OR COALESCE(nickname, '') ILIKE "#);
        qb.push_bind(pattern.to_string());
        qb.push(r#" ESCAPE '\' OR email ILIKE "#);
        qb.push_bind(pattern.to_string());
        qb.push(r#" ESCAPE '\')"#);
    }
}

fn is_valid_email_str(s: &str) -> bool {
    if s.len() > 254
        || s.bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return false;
    }
    let Some((local, domain)) = s.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

impl UserUpdateParams {
    /// 校验用户更新参数，防止传入超长字符串、非法角色标识或畸形邮箱。
    pub fn validate_params(&self) -> Result<()> {
        if let Some(nickname) = &self.nickname
            && nickname.chars().count() > 100
        {
            return Err(Error::Validation {
                message: "nickname length must not exceed 100".to_string(),
            });
        }
        if let Some(phone) = &self.phone
            && phone.chars().count() > 64
        {
            return Err(Error::Validation {
                message: "phone length must not exceed 64".to_string(),
            });
        }
        if let Some(avatar) = &self.avatar
            && (avatar.chars().count() > 512 || avatar.chars().any(char::is_control))
        {
            return Err(Error::Validation {
                message: "invalid avatar url".to_string(),
            });
        }
        if let Some(email) = &self.email
            && !email.is_empty()
            && !is_valid_email_str(email)
        {
            return Err(Error::Validation {
                message: "invalid email address".to_string(),
            });
        }
        if let Some(status) = self.status {
            validate_status(status)?;
        }
        if let Some(roles) = &self.roles
            && (roles.len() > 32 || !roles.iter().all(|r| is_valid_role_or_group_item(r)))
        {
            return Err(Error::Validation {
                message: "invalid roles list".to_string(),
            });
        }
        if let Some(groups) = &self.groups
            && (groups.len() > 32 || !groups.iter().all(|g| is_valid_role_or_group_item(g)))
        {
            return Err(Error::Validation {
                message: "invalid groups list".to_string(),
            });
        }
        Ok(())
    }
}

/// 用户表数据访问对象。
#[derive(Debug, Default, Clone, Copy)]
pub struct UserModel;

impl UserModel {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// 按主键 ID 查询未软删除用户。
    pub async fn get_by_id(&self, pool: &Pool<Postgres>, id: u64) -> Result<Option<User>> {
        let id = checked_db_id(id).context(ModelSnafu)?;
        let result = sqlx::query_as::<_, UserSchema>(
            r#"SELECT * FROM users WHERE id = $1 AND deleted_at IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .context(SqlxSnafu)?;

        Ok(result.map(User::from))
    }

    /// 按登录账号查询未软删除用户。
    pub async fn get_by_account(
        &self,
        pool: &Pool<Postgres>,
        account: &str,
    ) -> Result<Option<User>> {
        let result = sqlx::query_as::<_, UserSchema>(
            r#"SELECT * FROM users WHERE account = $1 AND deleted_at IS NULL"#,
        )
        .bind(account)
        .fetch_optional(pool)
        .await
        .context(SqlxSnafu)?;

        Ok(result.map(User::from))
    }

    /// 按账号更新个人资料。
    pub async fn update_by_account(
        &self,
        pool: &Pool<Postgres>,
        account: &str,
        params: UserUpdateParams,
    ) -> Result<()> {
        params.validate_params()?;
        let result = sqlx::query(
            r#"
            UPDATE users SET
                email = COALESCE($1, email),
                avatar = COALESCE($2, avatar),
                nickname = COALESCE($3, nickname),
                phone = COALESCE($4, phone),
                modified = NOW()
            WHERE account = $5 AND deleted_at IS NULL
            "#,
        )
        .bind(params.email.as_deref())
        .bind(params.avatar.as_deref())
        .bind(params.nickname.as_deref())
        .bind(params.phone.as_deref())
        .bind(account)
        .execute(pool)
        .await
        .context(SqlxSnafu)?;
        ensure_affected(&result).context(ModelSnafu)
    }

    /// 登录成功后更新 `last_login_at` 为当前时间。
    pub async fn update_last_login_at(&self, pool: &Pool<Postgres>, account: &str) -> Result<()> {
        sqlx::query(
            r#"UPDATE users SET last_login_at = CURRENT_TIMESTAMP WHERE account = $1 AND deleted_at IS NULL"#,
        )
        .bind(account)
        .execute(pool)
        .await
        .context(SqlxSnafu)?;
        Ok(())
    }

    /// 按账号追加角色（幂等）：已持有该角色、账号不存在或已删除时不做任何修改。
    ///
    /// 返回是否真正写入。用于启动时按配置引导超级管理员——避免「首个注册用户自动成为超管」。
    pub async fn grant_role_by_account(
        &self,
        pool: &Pool<Postgres>,
        account: &str,
        role: &str,
    ) -> Result<bool> {
        let result = sqlx::query(
            r#"UPDATE users SET roles = roles || jsonb_build_array($2::text), modified = NOW()
               WHERE account = $1 AND deleted_at IS NULL
                 AND NOT roles @> jsonb_build_array($2::text)"#,
        )
        .bind(account)
        .bind(role)
        .execute(pool)
        .await
        .context(SqlxSnafu)?;
        Ok(result.rows_affected() > 0)
    }

    /// 写入已在阻塞线程池计算完成的 Argon2id 密码哈希。
    pub async fn update_password(
        &self,
        pool: &Pool<Postgres>,
        user_id: i64,
        password_hash: &str,
    ) -> Result<()> {
        let result = sqlx::query(
            r#"UPDATE users SET password = $1, modified = NOW()
               WHERE id = $2 AND deleted_at IS NULL"#,
        )
        .bind(password_hash)
        .bind(user_id)
        .execute(pool)
        .await
        .context(SqlxSnafu)?;
        ensure_affected(&result).context(ModelSnafu)
    }

    /// 分页查询未软删除用户列表及总数。
    pub async fn list_and_count(
        &self,
        pool: &Pool<Postgres>,
        params: &ModelListParams,
        status: Option<i16>,
    ) -> Result<(Vec<User>, i64)> {
        if let Some(st) = status {
            validate_status(st)?;
        }
        let keyword_pattern = params
            .keyword
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|kw| format!("%{}%", escape_like(kw)));

        let mut count_qb = QueryBuilder::<Postgres>::new("SELECT COUNT(*)::BIGINT FROM users");
        push_user_list_filters(&mut count_qb, status, keyword_pattern.as_deref());
        let count: i64 = count_qb
            .build_query_scalar()
            .fetch_one(pool)
            .await
            .context(SqlxSnafu)?;

        let mut list_qb = QueryBuilder::<Postgres>::new("SELECT * FROM users");
        push_user_list_filters(&mut list_qb, status, keyword_pattern.as_deref());
        params.push_pagination(&mut list_qb, USER_ORDERABLE_COLUMNS);

        let rows: Vec<UserSchema> = list_qb
            .build_query_as()
            .fetch_all(pool)
            .await
            .context(SqlxSnafu)?;
        Ok((rows.into_iter().map(User::from).collect(), count))
    }

    /// 更新指定用户的启用/禁用状态（禁止修改超级管理员账号）。
    pub async fn update_status(&self, pool: &Pool<Postgres>, id: u64, status: i16) -> Result<()> {
        validate_status(status)?;
        let id = checked_db_id(id).context(ModelSnafu)?;
        let result = sqlx::query(
            r#"UPDATE users SET status = $1, modified = NOW()
               WHERE id = $2 AND deleted_at IS NULL
                 AND NOT roles @> jsonb_build_array($3::text)"#,
        )
        .bind(status)
        .bind(id)
        .bind(ROLE_SUPER_ADMIN)
        .execute(pool)
        .await
        .context(SqlxSnafu)?;
        ensure_affected(&result).context(ModelSnafu)
    }

    /// 全量设置指定用户的角色列表（去重，禁止授予或修改超级管理员）。
    pub async fn set_roles(&self, pool: &Pool<Postgres>, id: u64, roles: &[String]) -> Result<()> {
        if roles.len() > 32 || !roles.iter().all(|r| is_valid_assignable_role(r)) {
            return Err(Error::Validation {
                message: "invalid roles list".to_string(),
            });
        }
        let mut seen = HashSet::with_capacity(roles.len());
        let mut deduped = Vec::with_capacity(roles.len());
        for role in roles {
            if seen.insert(role.as_str()) {
                deduped.push(role.clone());
            }
        }
        let id = checked_db_id(id).context(ModelSnafu)?;
        let result = sqlx::query(
            r#"UPDATE users SET roles = $1, modified = NOW()
               WHERE id = $2 AND deleted_at IS NULL
                 AND NOT roles @> jsonb_build_array($3::text)"#,
        )
        .bind(Json(deduped))
        .bind(id)
        .bind(ROLE_SUPER_ADMIN)
        .execute(pool)
        .await
        .context(SqlxSnafu)?;
        ensure_affected(&result).context(ModelSnafu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_debug_redacts_password() {
        let user = User {
            id: 1,
            status: 1,
            created: String::new(),
            modified: String::new(),
            account: "alice".to_string(),
            password: "$argon2id$very_secret_hash".to_string(),
            nickname: None,
            phone: None,
            roles: Some(vec!["admin".to_string()]),
            groups: None,
            remark: None,
            email: None,
            avatar: None,
            last_login_at: None,
        };
        let dbg = format!("{user:?}");
        assert!(!dbg.contains("very_secret_hash"), "{dbg}");
        assert!(dbg.contains("<redacted>"), "{dbg}");
    }

    #[test]
    fn user_deserialize_ignores_injected_password() {
        let json = serde_json::json!({
            "id": 7,
            "status": 1,
            "created": "",
            "modified": "",
            "account": "bob",
            "password": "attacker_injected_hash"
        });
        let user: User = serde_json::from_value(json).expect("deserialize");
        assert!(user.password.is_empty());
    }

    #[test]
    fn user_update_params_validation() {
        let ok = UserUpdateParams {
            email: Some("a@b.com".to_string()),
            roles: Some(vec!["admin".to_string()]),
            status: Some(1),
            ..Default::default()
        };
        assert!(ok.validate_params().is_ok());

        let bad_email = UserUpdateParams {
            email: Some("not-an-email".to_string()),
            ..Default::default()
        };
        assert!(matches!(
            bad_email.validate_params(),
            Err(Error::Validation { .. })
        ));

        let bad_role = UserUpdateParams {
            roles: Some(vec!["bad role!".to_string()]),
            ..Default::default()
        };
        assert!(matches!(
            bad_role.validate_params(),
            Err(Error::Validation { .. })
        ));

        let bad_status = UserUpdateParams {
            status: Some(9),
            ..Default::default()
        };
        assert!(matches!(
            bad_status.validate_params(),
            Err(Error::Validation { .. })
        ));
    }

    #[test]
    fn user_has_role_and_assignable_role_validation() {
        let user = User {
            id: 1,
            status: 1,
            created: String::new(),
            modified: String::new(),
            account: "alice".to_string(),
            password: String::new(),
            nickname: None,
            phone: None,
            roles: Some(vec!["admin".to_string(), "editor".to_string()]),
            groups: None,
            remark: None,
            email: None,
            avatar: None,
            last_login_at: None,
        };
        assert!(user.has_role("admin"));
        assert!(user.has_role("editor"));
        assert!(!user.has_role(ROLE_SUPER_ADMIN));

        let no_roles = User {
            roles: None,
            ..user
        };
        assert!(!no_roles.has_role("admin"));

        assert!(is_valid_assignable_role("admin"));
        assert!(is_valid_assignable_role("ops_viewer-1"));
        assert!(!is_valid_assignable_role(""));
        assert!(!is_valid_assignable_role(ROLE_SUPER_ADMIN));
        assert!(!is_valid_assignable_role("note:*"));
        assert!(!is_valid_assignable_role("bad role!"));
        assert!(!is_valid_assignable_role(&"a".repeat(65)));
    }
}
