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

//! 示例业务资源路由（`/notes`）：演示 CRUD、分页排序検索、幂等、权限校验与事务性任务入队。

use crate::jobs::JOB_NOTE_CREATED;
use crate::models::note::{
    NoteInfo, get_note_by_id, insert_note_tx, list_notes_and_count, soft_delete_note_by_id,
    update_note_by_id,
};
use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::middleware::from_fn_with_state;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use tibba_auth::Principal;
use tibba_cache::RedisCache;
use tibba_error::Error as BaseError;
use tibba_middleware::{IdempotencyState, idempotency};
use tibba_model::ModelListParams;
use tibba_model::job::{Job, JobQueue};
use tibba_util::{JsonParams, JsonResult, QueryParams};
use utoipa::{IntoParams, OpenApi, ToSchema};
use validator::Validate;

const ERROR_CATEGORY: &str = "note_router";

type Result<T, E = BaseError> = std::result::Result<T, E>;

#[derive(Clone)]
struct NoteRouterState {
    pool: &'static PgPool,
}

/// 组装 `/notes` 路由所需参数。
pub struct NoteRouterParams {
    pool: &'static PgPool,
    cache: &'static RedisCache,
}

impl NoteRouterParams {
    #[must_use]
    pub fn new(pool: &'static PgPool, cache: &'static RedisCache) -> Self {
        Self { pool, cache }
    }
}

/// 创建示例资源路由 `/notes`（`POST /` 挂幂等中间件）。
pub fn new_note_router(params: NoteRouterParams) -> Router {
    let state = NoteRouterState { pool: params.pool };
    let root = Router::new()
        .route("/", post(create_note).get(list_notes))
        .route_layer(from_fn_with_state(
            IdempotencyState::new(params.cache),
            idempotency,
        ));
    Router::new()
        .merge(root)
        .route(
            "/{id}",
            get(get_note).patch(update_note).delete(delete_note),
        )
        .with_state(state)
}

fn validation_error(message: &str) -> BaseError {
    BaseError::new(message)
        .with_category(ERROR_CATEGORY)
        .with_sub_category("validation")
        .with_status(400)
}

fn note_not_found(id: i64) -> BaseError {
    BaseError::new(format!("note not found: {id}"))
        .with_category(ERROR_CATEGORY)
        .with_sub_category("note_not_found")
        .with_status(404)
}

#[derive(Debug, Deserialize, Validate, ToSchema)]
pub struct CreateNoteParams {
    #[validate(length(min = 1, max = 200))]
    pub title: String,
    #[serde(default)]
    #[validate(length(max = 10000))]
    pub content: String,
}

#[derive(Debug, Deserialize, Validate, ToSchema)]
pub struct UpdateNoteParams {
    #[validate(length(min = 1, max = 200))]
    pub title: Option<String>,
    #[validate(length(max = 10000))]
    pub content: Option<String>,
    pub status: Option<i16>,
}

fn default_page() -> u64 {
    1
}

fn default_limit() -> u64 {
    20
}

#[derive(Debug, Deserialize, Validate, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct NoteListQuery {
    #[serde(default = "default_page")]
    #[validate(range(min = 1))]
    pub page: u64,
    #[serde(default = "default_limit")]
    #[validate(range(min = 1, max = 200))]
    pub limit: u64,
    pub order_by: Option<String>,
    #[validate(length(max = 128))]
    pub keyword: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct NoteListResp {
    pub notes: Vec<NoteInfo>,
    pub count: i64,
}

#[utoipa::path(
    post,
    path = "/notes",
    tag = "note",
    request_body = CreateNoteParams,
    responses((status = 201, description = "创建笔记并在同一事务内入队 note_created 任务", body = NoteInfo))
)]
async fn create_note(
    principal: Principal,
    State(state): State<NoteRouterState>,
    JsonParams(params): JsonParams<CreateNoteParams>,
) -> Result<(StatusCode, Json<NoteInfo>)> {
    principal.require_permission("note:write")?;
    let title = params.title.trim();
    if title.is_empty() {
        return Err(validation_error("title must not be blank"));
    }

    let created_by = principal.scope_key();
    let mut tx = state
        .pool
        .begin()
        .await
        .map_err(|source| tibba_model::Error::Sqlx { source })?;

    let note = insert_note_tx(&mut tx, title, &params.content, &created_by).await?;
    let job = Job::new(
        JOB_NOTE_CREATED,
        serde_json::json!({
            "note_id": note.id,
            "created_by": &note.created_by,
        }),
    );
    JobQueue::new(state.pool).enqueue_tx(&mut tx, &job).await?;
    tx.commit()
        .await
        .map_err(|source| tibba_model::Error::Sqlx { source })?;

    Ok((StatusCode::CREATED, Json(note)))
}

#[utoipa::path(
    get,
    path = "/notes",
    tag = "note",
    params(NoteListQuery),
    responses((status = 200, description = "分页搜索笔记列表", body = NoteListResp))
)]
async fn list_notes(
    principal: Principal,
    State(state): State<NoteRouterState>,
    QueryParams(query): QueryParams<NoteListQuery>,
) -> JsonResult<NoteListResp> {
    principal.require_permission("note:read")?;
    let list_params = ModelListParams {
        page: query.page,
        limit: query.limit,
        order_by: query.order_by,
        keyword: query.keyword,
        filters: None,
    };
    let (notes, count) = list_notes_and_count(state.pool, &list_params).await?;
    Ok(Json(NoteListResp { notes, count }))
}

#[utoipa::path(
    get,
    path = "/notes/{id}",
    tag = "note",
    params(("id" = i64, Path, description = "笔记 ID")),
    responses((status = 200, description = "获取单个笔记详情", body = NoteInfo))
)]
async fn get_note(
    principal: Principal,
    State(state): State<NoteRouterState>,
    Path(id): Path<i64>,
) -> JsonResult<NoteInfo> {
    principal.require_permission("note:read")?;
    let note = get_note_by_id(state.pool, id)
        .await?
        .ok_or_else(|| note_not_found(id))?;
    Ok(Json(note))
}

#[utoipa::path(
    patch,
    path = "/notes/{id}",
    tag = "note",
    params(("id" = i64, Path, description = "笔记 ID")),
    request_body = UpdateNoteParams,
    responses((status = 200, description = "更新笔记", body = NoteInfo))
)]
async fn update_note(
    principal: Principal,
    State(state): State<NoteRouterState>,
    Path(id): Path<i64>,
    JsonParams(params): JsonParams<UpdateNoteParams>,
) -> JsonResult<NoteInfo> {
    principal.require_permission("note:write")?;
    let trimmed_title = match params.title.as_deref() {
        Some(t) => {
            let trimmed = t.trim();
            if trimmed.is_empty() {
                return Err(validation_error("title must not be blank"));
            }
            Some(trimmed)
        }
        None => None,
    };
    if let Some(status) = params.status
        && !matches!(status, 0 | 1)
    {
        return Err(validation_error("status must be 0 or 1"));
    }

    let note = update_note_by_id(
        state.pool,
        id,
        trimmed_title,
        params.content.as_deref(),
        params.status,
    )
    .await?
    .ok_or_else(|| note_not_found(id))?;
    Ok(Json(note))
}

#[utoipa::path(
    delete,
    path = "/notes/{id}",
    tag = "note",
    params(("id" = i64, Path, description = "笔记 ID")),
    responses((status = 204, description = "软删除笔记"))
)]
async fn delete_note(
    principal: Principal,
    State(state): State<NoteRouterState>,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    principal.require_permission("note:write")?;
    if !soft_delete_note_by_id(state.pool, id).await? {
        return Err(note_not_found(id));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(OpenApi)]
#[openapi(
    paths(
        create_note,
        list_notes,
        get_note,
        update_note,
        delete_note,
    ),
    tags((name = "note", description = "示例业务资源 Note（支持 User 与 App 双主体）"))
)]
struct NoteApiDoc;

/// 返回 `/notes` 模块的 OpenAPI 文档片段，供根路由合并进全局规格。
pub fn openapi() -> utoipa::openapi::OpenApi {
    NoteApiDoc::openapi()
}
