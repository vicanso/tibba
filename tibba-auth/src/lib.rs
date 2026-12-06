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

//! tibba-auth
//!
//! 统一认证与授权 crate：提供请求主体（[`Principal`]）、Cookie / Bearer 双通道 Redis
//! 用户会话管理，以及基于角色和通配符权限码的路由提取器与中间件。

pub mod principal;
pub mod rbac;
pub mod session;

pub use principal::{AppPrincipal, Principal};
pub use rbac::require_permission;
pub use session::{
    AdminSession, Error, Role, Session, SessionParams, SessionResponse, SessionTransport,
    UserSession, extract_bearer_token, permission_grants, revoke_role_sessions,
    revoke_user_sessions, session as session_middleware,
};
