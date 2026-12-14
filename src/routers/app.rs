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

//! 应用凭证管理路由（`/apps`），仅限持有对应权限的用户主体访问（应用主体一律 403）。

use crate::models::app::{
    AppInfo, AppInsertParams, AppSecretCipher, AppUpdateParams, CreateAppResp, RotateSecretResp,
    generate_app_id, generate_app_secret, get_app_by_app_id, insert_app, list_apps_and_count,
    rotate_app_secret_by_app_id, soft_delete_app_by_app_id, update_app_by_app_id,
    validate_allowed_ips, validate_app_permissions,
};
use axum::Json;
use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::sync::Arc;
use tibba_auth::{Principal, Session};
use tibba_cache::RedisCache;
use tibba_error::Error as BaseError;
use tibba_middleware::app_credential_cache_key;
use tibba_model::ModelListParams;
use tibba_util::{JsonParams, JsonResult, QueryParams};
use utoipa::{IntoParams, OpenApi, ToSchema};
use validator::Validate;

const ERROR_CATEGORY: &str = "app_router";

type Result<T, E = BaseError> = std::result::Result<T, E>;

#[derive(Clone)]
struct AppRouterState {
    pool: &'static PgPool,
    cache: &'static RedisCache,
    cipher: Arc<AppSecretCipher>,
}

/// 组装 `/apps` 路由所需的参数。
pub struct AppRouterParams<'a> {
    secret: &'a str,
    pool: &'static PgPool,
    cache: &'static RedisCache,
}

impl<'a> AppRouterParams<'a> {
    #[must_use]
    pub fn new(secret: &'a str, pool: &'static PgPool, cache: &'static RedisCache) -> Self {
        Self {
            secret,
            pool,
            cache,
        }
    }
}

/// 组装应用凭证管理路由（`POST /`、`GET /`、`GET /{app_id}`、`PATCH /{app_id}`、`POST /{app_id}/secret`、`DELETE /{app_id}`）。
pub fn new_app_router(params: AppRouterParams<'_>) -> Router {
    let state = AppRouterState {
        pool: params.pool,
        cache: params.cache,
        cipher: Arc::new(AppSecretCipher::from_app_secret(params.secret)),
    };
    Router::new()
        .route("/", post(create_app).get(list_apps))
        .route(
            "/{app_id}",
            get(get_app).patch(update_app).delete(delete_app),
        )
        .route("/{app_id}/secret", post(rotate_app_secret))
        .with_state(state)
}

fn require_user_permission<'a>(principal: &'a Principal, permission: &str) -> Result<&'a Session> {
    match principal {
        Principal::App(_) => Err(
            BaseError::new("app principal cannot manage app credentials")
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

fn app_not_found(app_id: &str) -> BaseError {
    BaseError::new(format!("app not found: {app_id}"))
        .with_category(ERROR_CATEGORY)
        .with_sub_category("app_not_found")
        .with_status(404)
}

#[derive(Debug, Deserialize, Validate, ToSchema)]
pub struct CreateAppParams {
    #[validate(length(min = 1, max = 128))]
    pub name: String,
    pub permissions: Vec<String>,
    pub allowed_ips: Vec<String>,
    #[serde(default)]
    #[validate(length(max = 255))]
    pub remark: String,
}

#[derive(Debug, Deserialize, Validate, ToSchema)]
pub struct UpdateAppParams {
    #[validate(length(min = 1, max = 128))]
    pub name: Option<String>,
    pub permissions: Option<Vec<String>>,
    pub allowed_ips: Option<Vec<String>>,
    pub status: Option<i16>,
    #[validate(length(max = 255))]
    pub remark: Option<String>,
}

fn default_page() -> u64 {
    1
}

fn default_limit() -> u64 {
    20
}

#[derive(Debug, Deserialize, Validate, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AppListQuery {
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
pub struct AppListResp {
    pub apps: Vec<AppInfo>,
    pub count: i64,
}

#[utoipa::path(
    post,
    path = "/apps",
    tag = "app",
    request_body = CreateAppParams,
    responses((status = 201, description = "创建应用凭证（仅本次返回明文 app_secret）", body = CreateAppResp))
)]
async fn create_app(
    principal: Principal,
    State(state): State<AppRouterState>,
    JsonParams(params): JsonParams<CreateAppParams>,
) -> Result<(StatusCode, Json<CreateAppResp>)> {
    let session = require_user_permission(&principal, "app:write")?;
    validate_app_permissions(&params.permissions)?;
    let normalized_ips = validate_allowed_ips(&params.allowed_ips)?;

    let app_id = generate_app_id()?;
    let app_secret = generate_app_secret()?;
    let ciphertext = state.cipher.seal(&app_id, app_secret.as_str())?;

    let app = insert_app(
        state.pool,
        AppInsertParams {
            app_id: &app_id,
            name: params.name.trim(),
            secret_ciphertext: &ciphertext,
            permissions: &params.permissions,
            allowed_ips: &normalized_ips,
            remark: &params.remark,
            created_by: session.get_user_id(),
        },
    )
    .await?;

    Ok((
        StatusCode::CREATED,
        Json(CreateAppResp {
            app,
            app_secret: app_secret.to_string(),
        }),
    ))
}

#[utoipa::path(
    get,
    path = "/apps",
    tag = "app",
    params(AppListQuery),
    responses((status = 200, description = "分页查询应用凭证列表", body = AppListResp))
)]
async fn list_apps(
    principal: Principal,
    State(state): State<AppRouterState>,
    QueryParams(query): QueryParams<AppListQuery>,
) -> JsonResult<AppListResp> {
    require_user_permission(&principal, "app:read")?;
    let list_params = ModelListParams {
        page: query.page,
        limit: query.limit,
        order_by: query.order_by,
        keyword: query.keyword,
        filters: None,
    };
    let (apps, count) = list_apps_and_count(state.pool, &list_params).await?;
    Ok(Json(AppListResp { apps, count }))
}

#[utoipa::path(
    get,
    path = "/apps/{app_id}",
    tag = "app",
    params(("app_id" = String, Path, description = "应用唯一标识")),
    responses((status = 200, description = "获取单个应用详情", body = AppInfo))
)]
async fn get_app(
    principal: Principal,
    State(state): State<AppRouterState>,
    Path(app_id): Path<String>,
) -> JsonResult<AppInfo> {
    require_user_permission(&principal, "app:read")?;
    let app = get_app_by_app_id(state.pool, &app_id)
        .await?
        .ok_or_else(|| app_not_found(&app_id))?;
    Ok(Json(app))
}

#[utoipa::path(
    patch,
    path = "/apps/{app_id}",
    tag = "app",
    params(("app_id" = String, Path, description = "应用唯一标识")),
    request_body = UpdateAppParams,
    responses((status = 200, description = "更新应用凭证", body = AppInfo))
)]
async fn update_app(
    principal: Principal,
    State(state): State<AppRouterState>,
    Path(app_id): Path<String>,
    JsonParams(params): JsonParams<UpdateAppParams>,
) -> JsonResult<AppInfo> {
    require_user_permission(&principal, "app:write")?;
    if let Some(ref perms) = params.permissions {
        validate_app_permissions(perms)?;
    }
    let normalized_ips = match params.allowed_ips.as_ref() {
        Some(ips) => Some(validate_allowed_ips(ips)?),
        None => None,
    };
    if let Some(status) = params.status
        && !matches!(status, 0 | 1)
    {
        return Err(BaseError::new("status must be 0 or 1")
            .with_category(ERROR_CATEGORY)
            .with_sub_category("validation")
            .with_status(400));
    }

    let updated = update_app_by_app_id(
        state.pool,
        &app_id,
        AppUpdateParams {
            name: params.name.as_deref().map(str::trim),
            permissions: params.permissions.as_deref(),
            allowed_ips: normalized_ips.as_deref(),
            status: params.status,
            remark: params.remark.as_deref(),
        },
    )
    .await?
    .ok_or_else(|| app_not_found(&app_id))?;

    state.cache.del(&app_credential_cache_key(&app_id)).await?;
    Ok(Json(updated))
}

#[utoipa::path(
    post,
    path = "/apps/{app_id}/secret",
    tag = "app",
    params(("app_id" = String, Path, description = "应用唯一标识")),
    responses((status = 200, description = "轮换应用密钥（旧密钥立即失效）", body = RotateSecretResp))
)]
async fn rotate_app_secret(
    principal: Principal,
    State(state): State<AppRouterState>,
    Path(app_id): Path<String>,
) -> JsonResult<RotateSecretResp> {
    require_user_permission(&principal, "app:write")?;
    let new_secret = generate_app_secret()?;
    let ciphertext = state.cipher.seal(&app_id, new_secret.as_str())?;
    let updated = rotate_app_secret_by_app_id(state.pool, &app_id, &ciphertext).await?;
    if !updated {
        return Err(app_not_found(&app_id));
    }
    state.cache.del(&app_credential_cache_key(&app_id)).await?;
    Ok(Json(RotateSecretResp {
        app_id,
        app_secret: new_secret.to_string(),
    }))
}

#[utoipa::path(
    delete,
    path = "/apps/{app_id}",
    tag = "app",
    params(("app_id" = String, Path, description = "应用唯一标识")),
    responses((status = 204, description = "软删除应用凭证"))
)]
async fn delete_app(
    principal: Principal,
    State(state): State<AppRouterState>,
    Path(app_id): Path<String>,
) -> Result<StatusCode> {
    require_user_permission(&principal, "app:write")?;
    let deleted = soft_delete_app_by_app_id(state.pool, &app_id).await?;
    if !deleted {
        return Err(app_not_found(&app_id));
    }
    state.cache.del(&app_credential_cache_key(&app_id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(OpenApi)]
#[openapi(
    paths(
        create_app,
        list_apps,
        get_app,
        update_app,
        rotate_app_secret,
        delete_app,
    ),
    tags((name = "app", description = "应用凭证管理（仅用户主体可访问）"))
)]
struct AppApiDoc;

/// 返回 `/apps` 模块的 OpenAPI 文档片段，供根路由合并进全局规格。
pub fn openapi() -> utoipa::openapi::OpenApi {
    AppApiDoc::openapi()
}
