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

//! 请求主体（Principal）：统一用户会话（User）与应用（App）的授权接口。

use crate::session::{Error, Session, permission_grants};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use std::fmt;
use tibba_error::Error as BaseError;

type Result<T, E = BaseError> = std::result::Result<T, E>;

/// 已通过签名与 IP 白名单校验的应用主体（由应用认证中间件写入请求扩展）。
#[derive(Clone)]
pub struct AppPrincipal {
    app_id: String,
    permissions: Vec<String>,
}

impl fmt::Debug for AppPrincipal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AppPrincipal")
            .field("app_id", &self.app_id)
            .field("permissions_count", &self.permissions.len())
            .finish()
    }
}

impl AppPrincipal {
    /// 构造应用主体。
    #[must_use]
    pub fn new(app_id: impl Into<String>, permissions: Vec<String>) -> Self {
        Self {
            app_id: app_id.into(),
            permissions,
        }
    }

    /// 返回应用标识 `app_id`。
    #[must_use]
    pub fn app_id(&self) -> &str {
        &self.app_id
    }

    /// 返回该应用持有的权限码集合。
    #[must_use]
    pub fn permissions(&self) -> &[String] {
        &self.permissions
    }

    /// 判断是否持有 `required` 权限码（复用通配符匹配规则）。
    #[must_use]
    pub fn has_permission(&self, required: &str) -> bool {
        permission_grants(&self.permissions, required)
    }
}

/// 发起本次请求的已认证主体，只有用户会话与应用两种。
#[derive(Clone)]
pub enum Principal {
    User(Session),
    App(AppPrincipal),
}

impl fmt::Debug for Principal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::User(se) => f
                .debug_struct("Principal::User")
                .field("user_id", &se.get_user_id())
                .field("account", &se.get_account())
                .finish(),
            Self::App(app) => f
                .debug_struct("Principal::App")
                .field("app_id", &app.app_id())
                .finish(),
        }
    }
}

impl Principal {
    /// 判断主体是否持有 `required` 权限码。
    #[must_use]
    pub fn has_permission(&self, required: &str) -> bool {
        match self {
            Self::User(se) => se.has_permission(required),
            Self::App(app) => app.has_permission(required),
        }
    }

    /// 守卫式检查：缺权限时返回 HTTP 403；用户未登录时返回 HTTP 401。
    pub fn require_permission(&self, required: &str) -> Result<()> {
        match self {
            Self::User(se) => se.require_permission(required),
            Self::App(app) => {
                if app.has_permission(required) {
                    Ok(())
                } else {
                    Err(Error::PermissionDenied {
                        required: required.to_string(),
                    }
                    .into())
                }
            }
        }
    }

    /// 返回用于限流与幂等隔离的主体作用域键：`user:<user_id>` 或 `app:<app_id>`。
    #[must_use]
    pub fn scope_key(&self) -> String {
        match self {
            Self::User(se) => format!("user:{}", se.get_user_id()),
            Self::App(app) => format!("app:{}", app.app_id()),
        }
    }

    /// 尝试从请求头/扩展中解析主体；未认证访客返回 `Ok(None)`，中间件缺失仍上抛错误。
    pub async fn try_from_parts(parts: &mut Parts) -> Result<Option<Self>> {
        if let Some(app) = parts.extensions.get::<AppPrincipal>().cloned() {
            return Ok(Some(Self::App(app)));
        }
        let se = Session::from_request_parts(parts, &()).await?;
        if se.is_login() {
            Ok(Some(Self::User(se)))
        } else {
            Ok(None)
        }
    }
}

impl<S> FromRequestParts<S> for Principal
where
    S: Send + Sync,
{
    type Rejection = BaseError;

    async fn from_request_parts(
        parts: &mut Parts,
        _state: &S,
    ) -> std::result::Result<Self, Self::Rejection> {
        Self::try_from_parts(parts)
            .await?
            .ok_or_else(|| Error::UserNotLogin.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_principal_permissions_and_scope_key() {
        let app = AppPrincipal::new("app_01abc", vec!["note:read".to_string()]);
        assert_eq!(app.app_id(), "app_01abc");
        assert!(app.has_permission("note:read"));
        assert!(!app.has_permission("note:write"));

        let principal = Principal::App(app);
        assert_eq!(principal.scope_key(), "app:app_01abc");
        assert!(principal.require_permission("note:read").is_ok());
        let err = principal
            .require_permission("note:write")
            .expect_err("missing permission");
        assert_eq!(err.status(), 403);
    }

    #[test]
    fn app_principal_debug_does_not_panic() {
        let app = AppPrincipal::new("app_01abc", vec!["note:read".to_string()]);
        let dbg = format!("{:?}", Principal::App(app));
        assert!(dbg.contains("app_01abc"), "{dbg}");
    }
}
