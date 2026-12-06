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

//! 示例业务资源模型：`Note`。

use serde::Serialize;
use sqlx::{FromRow, PgPool, Postgres, QueryBuilder, Transaction};
use tibba_error::Error as BaseError;
use tibba_model::{ACTIVE_WHERE, ModelListParams, escape_like, format_datetime};
use time::PrimitiveDateTime;
use utoipa::ToSchema;

const NOTE_ORDERABLE_COLUMNS: &[&str] = &["id", "created", "modified", "title"];

type Result<T, E = BaseError> = std::result::Result<T, E>;

#[derive(FromRow)]
struct NoteRow {
    id: i64,
    title: String,
    content: String,
    created_by: String,
    status: i16,
    created: PrimitiveDateTime,
    modified: PrimitiveDateTime,
}

/// 笔记对外视图。
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct NoteInfo {
    pub id: i64,
    pub title: String,
    pub content: String,
    pub created_by: String,
    pub status: i16,
    pub created: String,
    pub modified: String,
}

impl From<NoteRow> for NoteInfo {
    fn from(row: NoteRow) -> Self {
        Self {
            id: row.id,
            title: row.title,
            content: row.content,
            created_by: row.created_by,
            status: row.status,
            created: format_datetime(row.created),
            modified: format_datetime(row.modified),
        }
    }
}

/// 在给定数据库事务中插入笔记（与事务性入队共用同一事务边界）。
pub async fn insert_note_tx(
    tx: &mut Transaction<'_, Postgres>,
    title: &str,
    content: &str,
    created_by: &str,
) -> Result<NoteInfo> {
    let row: NoteRow = sqlx::query_as(
        "INSERT INTO notes (title, content, created_by, status) \
         VALUES ($1, $2, $3, 1) \
         RETURNING id, title, content, created_by, status, created, modified",
    )
    .bind(title)
    .bind(content)
    .bind(created_by)
    .fetch_one(&mut **tx)
    .await
    .map_err(|source| tibba_model::Error::Sqlx { source })?;
    Ok(row.into())
}

pub async fn get_note_by_id(pool: &PgPool, id: i64) -> Result<Option<NoteInfo>> {
    let row: Option<NoteRow> = sqlx::query_as(
        "SELECT id, title, content, created_by, status, created, modified \
         FROM notes WHERE deleted_at IS NULL AND id = $1 LIMIT 1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(|source| tibba_model::Error::Sqlx { source })?;
    Ok(row.map(NoteInfo::from))
}

pub async fn list_notes_and_count(
    pool: &PgPool,
    params: &ModelListParams,
) -> Result<(Vec<NoteInfo>, i64)> {
    let keyword_pattern = params
        .keyword
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|kw| format!("%{}%", escape_like(kw)));

    let mut count_qb = QueryBuilder::<Postgres>::new("SELECT COUNT(*)::BIGINT FROM notes");
    count_qb.push(ACTIVE_WHERE);
    if let Some(ref pattern) = keyword_pattern {
        count_qb.push(" AND title ILIKE ");
        count_qb.push_bind(pattern.as_str());
        count_qb.push(r#" ESCAPE '\'"#);
    }
    let count: i64 = count_qb
        .build_query_scalar()
        .fetch_one(pool)
        .await
        .map_err(|source| tibba_model::Error::Sqlx { source })?;

    let mut list_qb = QueryBuilder::<Postgres>::new(
        "SELECT id, title, content, created_by, status, created, modified FROM notes",
    );
    list_qb.push(ACTIVE_WHERE);
    if let Some(ref pattern) = keyword_pattern {
        list_qb.push(" AND title ILIKE ");
        list_qb.push_bind(pattern.as_str());
        list_qb.push(r#" ESCAPE '\'"#);
    }
    params.push_pagination(&mut list_qb, NOTE_ORDERABLE_COLUMNS);

    let rows: Vec<NoteRow> = list_qb
        .build_query_as()
        .fetch_all(pool)
        .await
        .map_err(|source| tibba_model::Error::Sqlx { source })?;
    Ok((rows.into_iter().map(NoteInfo::from).collect(), count))
}

pub async fn update_note_by_id(
    pool: &PgPool,
    id: i64,
    title: Option<&str>,
    content: Option<&str>,
    status: Option<i16>,
) -> Result<Option<NoteInfo>> {
    let mut qb = QueryBuilder::<Postgres>::new("UPDATE notes SET modified = NOW()");
    if let Some(t) = title {
        qb.push(", title = ");
        qb.push_bind(t);
    }
    if let Some(c) = content {
        qb.push(", content = ");
        qb.push_bind(c);
    }
    if let Some(s) = status {
        qb.push(", status = ");
        qb.push_bind(s);
    }
    qb.push(" WHERE id = ");
    qb.push_bind(id);
    qb.push(" AND deleted_at IS NULL RETURNING id, title, content, created_by, status, created, modified");

    let row: Option<NoteRow> = qb
        .build_query_as()
        .fetch_optional(pool)
        .await
        .map_err(|source| tibba_model::Error::Sqlx { source })?;
    Ok(row.map(NoteInfo::from))
}

pub async fn soft_delete_note_by_id(pool: &PgPool, id: i64) -> Result<bool> {
    let result = sqlx::query(
        "UPDATE notes SET deleted_at = NOW(), modified = NOW() \
         WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .execute(pool)
    .await
    .map_err(|source| tibba_model::Error::Sqlx { source })?;
    Ok(result.rows_affected() > 0)
}
