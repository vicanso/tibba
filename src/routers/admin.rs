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

//! 系统管理路由（`/admin`）：用户管理与任务死信管理，仅限持有对应权限的用户主体访问（应用主体一律 403）。

use crate::models::user::{ROLE_SUPER_ADMIN, User, UserModel};
use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, patch, post, put};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tibba_auth::{Principal, Session};
use tibba_error::Error as BaseError;
use tibba_model::job::{DeadJob, JobQueue, QueueStats};
use tibba_model::{ModelListParams, format_datetime};
use tibba_util::{JsonParams, JsonResult, QueryParams};
use utoipa::{IntoParams, OpenApi, ToSchema};
use validator::Validate;

const ERROR_CATEGORY: &str = "admin_router";

type Result<T, E = BaseError> = std::result::Result<T, E>;

#[derive(Clone, Copy)]
struct AdminRouterState {
    pool: &'static PgPool,
}

/// 组装 `/admin` 路由所需参数。
pub struct AdminRouterParams {
    pool: &'static PgPool,
}

impl AdminRouterParams {
    #[must_use]
    pub fn new(pool: &'static PgPool) -> Self {
        Self { pool }
    }
}

/// 组装系统管理路由（用户管理与任务死信管理）。
pub fn new_admin_router(params: AdminRouterParams) -> Router {
    let state = AdminRouterState { pool: params.pool };
    Router::new()
        .route("/users", get(list_users))
        .route("/users/{id}", get(get_user))
        .route("/users/{id}/status", patch(update_user_status))
        .route("/users/{id}/roles", put(update_user_roles))
        .route("/users/{id}/sessions", delete(revoke_user_sessions_handler))
        .route("/jobs/stats", get(get_job_stats))
        .route("/jobs/dead", get(list_dead_jobs))
        .route("/jobs/dead/{id}/retry", post(retry_dead_job))
        .route("/jobs/dead/{id}", delete(purge_dead_job))
        .with_state(state)
}

fn require_user_permission<'a>(principal: &'a Principal, permission: &str) -> Result<&'a Session> {
    match principal {
        Principal::App(_) => Err(
            BaseError::new("app principal cannot access admin endpoints")
                .with_category(ERROR_CATEGORY)
                .with_sub_category("app_principal_forbidden")
                .with_status(403)
                .with_exception(false),
        ),
        Principal::User(session) => {
            session.require_permission(permission)?;
            Ok(session)
        }
    }
}

fn validation_error(message: &str) -> BaseError {
    BaseError::new(message)
        .with_category(ERROR_CATEGORY)
        .with_sub_category("validation")
        .with_status(400)
        .with_exception(false)
}

fn forbidden_error(sub_category: &str, message: &str) -> BaseError {
    BaseError::new(message)
        .with_category(ERROR_CATEGORY)
        .with_sub_category(sub_category)
        .with_status(403)
        .with_exception(false)
}

fn user_not_found(id: i64) -> BaseError {
    BaseError::new(format!("user not found: {id}"))
        .with_category(ERROR_CATEGORY)
        .with_sub_category("user_not_found")
        .with_status(404)
        .with_exception(false)
}

fn dead_job_not_found(id: i64) -> BaseError {
    BaseError::new(format!("dead job not found: {id}"))
        .with_category(ERROR_CATEGORY)
        .with_sub_category("dead_job_not_found")
        .with_status(404)
        .with_exception(false)
}

async fn load_manageable_target_user(
    pool: &PgPool,
    id: i64,
    operator_user_id: i64,
) -> Result<(u64, User)> {
    let uid = u64::try_from(id)
        .ok()
        .filter(|&v| v > 0)
        .ok_or_else(|| user_not_found(id))?;
    let target = UserModel::new()
        .get_by_id(pool, uid)
        .await?
        .ok_or_else(|| user_not_found(id))?;
    if target.id == operator_user_id {
        return Err(forbidden_error(
            "self_operation_forbidden",
            "cannot modify your own account or sessions via admin api",
        ));
    }
    if target.has_role(ROLE_SUPER_ADMIN) {
        return Err(forbidden_error(
            "super_admin_protected",
            "super admin account cannot be modified via admin api",
        ));
    }
    Ok((uid, target))
}

fn default_page() -> u64 {
    1
}

fn default_limit() -> u64 {
    20
}

/// 管理员视图的用户详情（永不含密码字段）。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct AdminUserInfo {
    pub id: i64,
    pub account: String,
    pub status: i16,
    pub nickname: Option<String>,
    pub phone: Option<String>,
    pub email: Option<String>,
    pub avatar: Option<String>,
    pub roles: Vec<String>,
    pub groups: Vec<String>,
    pub remark: String,
    pub last_login_at: Option<String>,
    pub created: String,
    pub modified: String,
}

impl From<User> for AdminUserInfo {
    fn from(user: User) -> Self {
        Self {
            id: user.id,
            account: user.account,
            status: user.status,
            nickname: user.nickname,
            phone: user.phone,
            email: user.email,
            avatar: user.avatar,
            roles: user.roles.unwrap_or_default(),
            groups: user.groups.unwrap_or_default(),
            remark: user.remark.unwrap_or_default(),
            last_login_at: user.last_login_at,
            created: user.created,
            modified: user.modified,
        }
    }
}

#[derive(Debug, Deserialize, Validate, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AdminUserListQuery {
    #[serde(default = "default_page")]
    #[validate(range(min = 1))]
    pub page: u64,
    #[serde(default = "default_limit")]
    #[validate(range(min = 1, max = 200))]
    pub limit: u64,
    pub order_by: Option<String>,
    #[validate(length(max = 128))]
    pub keyword: Option<String>,
    pub status: Option<i16>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AdminUserListResp {
    pub users: Vec<AdminUserInfo>,
    pub count: i64,
}

#[derive(Debug, Deserialize, Validate, ToSchema)]
pub struct UpdateUserStatusParams {
    pub status: i16,
}

#[derive(Debug, Deserialize, Validate, ToSchema)]
pub struct UpdateUserRolesParams {
    #[validate(length(max = 32))]
    pub roles: Vec<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct JobQueueStatsResp {
    pub pending: i64,
    pub running: i64,
    pub dead: i64,
}

impl From<QueueStats> for JobQueueStatsResp {
    fn from(stats: QueueStats) -> Self {
        Self {
            pending: stats.pending,
            running: stats.running,
            dead: stats.dead,
        }
    }
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DeadJobInfo {
    pub id: i64,
    pub queue: String,
    pub job_type: String,
    pub payload: serde_json::Value,
    pub attempts: i32,
    pub max_attempts: i32,
    pub last_error: Option<String>,
    pub run_at: String,
    pub created: String,
}

impl From<DeadJob> for DeadJobInfo {
    fn from(job: DeadJob) -> Self {
        Self {
            id: job.id,
            queue: job.queue,
            job_type: job.job_type,
            payload: job.payload.0,
            attempts: job.attempts,
            max_attempts: job.max_attempts,
            last_error: job.last_error,
            run_at: format_datetime(job.run_at),
            created: format_datetime(job.created),
        }
    }
}

#[derive(Debug, Deserialize, Validate, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct DeadJobListQuery {
    #[serde(default = "default_page")]
    #[validate(range(min = 1))]
    pub page: u64,
    #[serde(default = "default_limit")]
    #[validate(range(min = 1, max = 200))]
    pub limit: u64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DeadJobListResp {
    pub jobs: Vec<DeadJobInfo>,
    pub count: i64,
}

#[utoipa::path(
    get,
    path = "/admin/users",
    tag = "admin",
    params(AdminUserListQuery),
    responses((status = 200, description = "分页搜索用户列表", body = AdminUserListResp))
)]
async fn list_users(
    principal: Principal,
    State(state): State<AdminRouterState>,
    QueryParams(query): QueryParams<AdminUserListQuery>,
) -> JsonResult<AdminUserListResp> {
    require_user_permission(&principal, "user:read")?;
    if let Some(st) = query.status
        && !matches!(st, 0 | 1)
    {
        return Err(validation_error("status must be 0 or 1"));
    }
    let list_params = ModelListParams {
        page: query.page,
        limit: query.limit,
        order_by: query.order_by,
        keyword: query.keyword,
        filters: None,
    };
    let (users, count) = UserModel::new()
        .list_and_count(state.pool, &list_params, query.status)
        .await?;
    Ok(Json(AdminUserListResp {
        users: users.into_iter().map(AdminUserInfo::from).collect(),
        count,
    }))
}

#[utoipa::path(
    get,
    path = "/admin/users/{id}",
    tag = "admin",
    params(("id" = i64, Path, description = "用户 ID")),
    responses((status = 200, description = "获取单个用户详情", body = AdminUserInfo))
)]
async fn get_user(
    principal: Principal,
    State(state): State<AdminRouterState>,
    Path(id): Path<i64>,
) -> JsonResult<AdminUserInfo> {
    require_user_permission(&principal, "user:read")?;
    let uid = u64::try_from(id)
        .ok()
        .filter(|&v| v > 0)
        .ok_or_else(|| user_not_found(id))?;
    let user = UserModel::new()
        .get_by_id(state.pool, uid)
        .await?
        .ok_or_else(|| user_not_found(id))?;
    Ok(Json(AdminUserInfo::from(user)))
}

#[utoipa::path(
    patch,
    path = "/admin/users/{id}/status",
    tag = "admin",
    params(("id" = i64, Path, description = "用户 ID")),
    request_body = UpdateUserStatusParams,
    responses((status = 204, description = "更新用户启停状态并撤销既有会话"))
)]
async fn update_user_status(
    principal: Principal,
    State(state): State<AdminRouterState>,
    Path(id): Path<i64>,
    JsonParams(params): JsonParams<UpdateUserStatusParams>,
) -> Result<StatusCode> {
    let session = require_user_permission(&principal, "user:write")?;
    if !matches!(params.status, 0 | 1) {
        return Err(validation_error("status must be 0 or 1"));
    }
    let (uid, target) = load_manageable_target_user(state.pool, id, session.get_user_id()).await?;
    UserModel::new()
        .update_status(state.pool, uid, params.status)
        .await?;
    session.revoke_user(target.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    put,
    path = "/admin/users/{id}/roles",
    tag = "admin",
    params(("id" = i64, Path, description = "用户 ID")),
    request_body = UpdateUserRolesParams,
    responses((status = 204, description = "更新用户角色并撤销既有会话"))
)]
async fn update_user_roles(
    principal: Principal,
    State(state): State<AdminRouterState>,
    Path(id): Path<i64>,
    JsonParams(params): JsonParams<UpdateUserRolesParams>,
) -> Result<StatusCode> {
    let session = require_user_permission(&principal, "user:role")?;
    if params.roles.iter().any(|r| r == ROLE_SUPER_ADMIN) {
        return Err(forbidden_error(
            "super_admin_protected",
            "super admin role can only be granted via configuration",
        ));
    }
    let (uid, target) = load_manageable_target_user(state.pool, id, session.get_user_id()).await?;
    UserModel::new()
        .set_roles(state.pool, uid, &params.roles)
        .await?;
    session.revoke_user(target.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    delete,
    path = "/admin/users/{id}/sessions",
    tag = "admin",
    params(("id" = i64, Path, description = "用户 ID")),
    responses((status = 204, description = "撤销目标用户此前签发的全部会话"))
)]
async fn revoke_user_sessions_handler(
    principal: Principal,
    State(state): State<AdminRouterState>,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let session = require_user_permission(&principal, "user:write")?;
    let (_, target) = load_manageable_target_user(state.pool, id, session.get_user_id()).await?;
    session.revoke_user(target.id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    get,
    path = "/admin/jobs/stats",
    tag = "admin",
    responses((status = 200, description = "后台任务队列状态统计", body = JobQueueStatsResp))
)]
async fn get_job_stats(
    principal: Principal,
    State(state): State<AdminRouterState>,
) -> JsonResult<JobQueueStatsResp> {
    require_user_permission(&principal, "job:read")?;
    let stats = JobQueue::new(state.pool).stats().await?;
    Ok(Json(JobQueueStatsResp::from(stats)))
}

#[utoipa::path(
    get,
    path = "/admin/jobs/dead",
    tag = "admin",
    params(DeadJobListQuery),
    responses((status = 200, description = "分页查询死信任务列表", body = DeadJobListResp))
)]
async fn list_dead_jobs(
    principal: Principal,
    State(state): State<AdminRouterState>,
    QueryParams(query): QueryParams<DeadJobListQuery>,
) -> JsonResult<DeadJobListResp> {
    require_user_permission(&principal, "job:read")?;
    let limit_u64 = query.limit.clamp(1, 200);
    let offset_u64 = query
        .page
        .max(1)
        .saturating_sub(1)
        .saturating_mul(limit_u64)
        .min(i64::MAX as u64);
    let limit = i64::try_from(limit_u64).unwrap_or(200);
    let offset = i64::try_from(offset_u64).unwrap_or(i64::MAX);

    let queue = JobQueue::new(state.pool);
    let count = queue.stats().await?.dead;
    let rows = queue.list_dead(limit, offset).await?;
    Ok(Json(DeadJobListResp {
        jobs: rows.into_iter().map(DeadJobInfo::from).collect(),
        count,
    }))
}

#[utoipa::path(
    post,
    path = "/admin/jobs/dead/{id}/retry",
    tag = "admin",
    params(("id" = i64, Path, description = "死信任务 ID")),
    responses((status = 204, description = "重放指定死信任务"))
)]
async fn retry_dead_job(
    principal: Principal,
    State(state): State<AdminRouterState>,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    require_user_permission(&principal, "job:write")?;
    if id <= 0 || !JobQueue::new(state.pool).retry_dead(id).await? {
        return Err(dead_job_not_found(id));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    delete,
    path = "/admin/jobs/dead/{id}",
    tag = "admin",
    params(("id" = i64, Path, description = "死信任务 ID")),
    responses((status = 204, description = "永久清除指定死信任务"))
)]
async fn purge_dead_job(
    principal: Principal,
    State(state): State<AdminRouterState>,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    require_user_permission(&principal, "job:write")?;
    if id <= 0 || !JobQueue::new(state.pool).purge_dead(id).await? {
        return Err(dead_job_not_found(id));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(OpenApi)]
#[openapi(
    paths(
        list_users,
        get_user,
        update_user_status,
        update_user_roles,
        revoke_user_sessions_handler,
        get_job_stats,
        list_dead_jobs,
        retry_dead_job,
        purge_dead_job,
    ),
    tags((name = "admin", description = "系统管理（用户与后台任务死信，仅用户主体可访问）"))
)]
struct AdminApiDoc;

/// 返回 `/admin` 模块的 OpenAPI 文档片段，供根路由合并进全局规格。
pub fn openapi() -> utoipa::openapi::OpenApi {
    AdminApiDoc::openapi()
}
