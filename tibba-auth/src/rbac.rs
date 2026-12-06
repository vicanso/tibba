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

use crate::Principal;
use axum::extract::{FromRequestParts, Request, State};
use axum::middleware::Next;
use axum::response::Response;
use tibba_error::Error as BaseError;

type Result<T, E = BaseError> = std::result::Result<T, E>;

/// axum 中间件：要求当前主体（用户会话或应用）已认证且持有 `required` 权限码。
///
/// 用 `from_fn_with_state(&'static str, require_permission)` 挂在路由上：
///
/// ```ignore
/// .route("/users/:id", delete(delete_user))
///     .layer(from_fn_with_state("user:delete", require_permission))
/// ```
///
/// 鉴权失败时直接返回 `tibba_error::Error`（未认证 → 401，缺权限 → 403），
/// 由全局错误处理统一渲染响应。
///
/// 主体经 [`Principal`] 提取器加载（应用主体优先，其次用户 Session），
/// 调用方须先在外层挂载 `session`（以及可选 `app_auth`）中间件。
pub async fn require_permission(
    State(required): State<&'static str>,
    req: Request,
    next: Next,
) -> Result<Response> {
    let (mut parts, body) = req.into_parts();
    let principal = Principal::from_request_parts(&mut parts, &()).await?;
    principal.require_permission(required)?;
    Ok(next.run(Request::from_parts(parts, body)).await)
}
