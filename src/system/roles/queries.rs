use std::collections::HashMap;

use actix_web::{HttpRequest, web};
use chrono::NaiveDateTime;
use serde::Serialize;
use sqlx::{FromRow, MySql, MySqlConnection, MySqlPool, QueryBuilder};

use crate::{
    api::{
        ApiError, ApiResponse,
        pagination::{Page, Pagination, integer_text, invalid_integer},
        serialize_datetime, success,
    },
    auth::{Tokens, active_user, require_permission},
};

#[derive(FromRow, Serialize)]
pub struct RoleOption {
    id: i32,
    name: String,
    description: Option<String>,
}

#[derive(FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleRow {
    #[sqlx(flatten)]
    #[serde(flatten)]
    role: RoleOption,
    #[serde(serialize_with = "serialize_datetime")]
    created_at: Option<NaiveDateTime>,
    #[serde(serialize_with = "serialize_datetime")]
    updated_at: Option<NaiveDateTime>,
}

#[derive(Serialize)]
pub struct RoleDetail {
    #[serde(flatten)]
    row: RoleRow,
    authorize: Vec<i32>,
}

pub const ROLE_MISSING: ApiError = ApiError::Business("角色不存在");
const ROLE_COLUMNS: &str =
    "id, name, description, create_at AS created_at, update_at AS updated_at";

/// 查询未删除的角色，不存在时返回角色缺失的业务错误。
pub async fn find_role(db: &mut MySqlConnection, id: i64) -> Result<RoleOption, ApiError> {
    sqlx::query_as("SELECT id, name, description FROM sys_role WHERE id = ? AND is_deleted = 0")
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or(ROLE_MISSING)
}

/// 校验访问权限，按筛选条件返回角色分页数据。
pub async fn page(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    query: web::Query<HashMap<String, String>>,
) -> Result<web::Json<ApiResponse<Page<RoleRow>>>, ApiError> {
    let actor = tokens.subject(&request)?;
    let mut tx = db.begin().await?;
    active_user(&mut tx, &request, actor).await?;
    require_permission(
        &mut tx,
        actor,
        &["/authority/role/index", "/authority/role"],
    )
    .await?;

    let page = Pagination::parse(query.get("page"), query.get("pageSize"), 10)?;
    let apply_name = |sql: &mut QueryBuilder<MySql>| {
        if let Some(name) = query.get("name").filter(|name| !name.is_empty()) {
            sql.push(" AND name LIKE ").push_bind(format!("%{name}%"));
        }
    };
    let mut count = QueryBuilder::<MySql>::new(
        "SELECT CAST(COUNT(*) AS UNSIGNED) FROM sys_role WHERE is_deleted = 0",
    );
    apply_name(&mut count);
    let total = count
        .build_query_scalar::<u64>()
        .fetch_one(&mut *tx)
        .await?;
    let offset = page.offset();
    let items = if offset < total {
        let mut rows = QueryBuilder::<MySql>::new("SELECT ");
        rows.push(ROLE_COLUMNS)
            .push(" FROM sys_role WHERE is_deleted = 0");
        apply_name(&mut rows);
        rows.push(" ORDER BY create_at DESC, id ASC LIMIT ")
            .push_bind(page.size)
            .push(" OFFSET ")
            .push_bind(offset);
        rows.build_query_as::<RoleRow>().fetch_all(&mut *tx).await?
    } else {
        Vec::new()
    };
    tx.commit().await?;
    Ok(success("获取成功", page.finish(items, total)))
}

/// 校验访问权限，返回未删除的角色详情。
pub async fn detail(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    query: web::Query<HashMap<String, String>>,
) -> Result<web::Json<ApiResponse<RoleDetail>>, ApiError> {
    let actor = tokens.subject(&request)?;
    let mut tx = db.begin().await?;
    active_user(&mut tx, &request, actor).await?;
    require_permission(
        &mut tx,
        actor,
        &[
            "/authority/role/view",
            "/authority/role/detail",
            "/authority/role",
            super::ROLE_UPDATE,
        ],
    )
    .await?;
    let id = query
        .get("id")
        .ok_or_else(|| ApiError::Validation("query.id: Field required".into()))?;
    let id = integer_text(id)
        .parse::<i64>()
        .map_err(|_| ApiError::Validation(invalid_integer("id")))?;
    let mut sql = QueryBuilder::<MySql>::new("SELECT ");
    sql.push(ROLE_COLUMNS)
        .push(" FROM sys_role WHERE is_deleted = 0 AND id = ")
        .push_bind(id);
    let row = sql
        .build_query_as::<RoleRow>()
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ROLE_MISSING)?;
    let authorize = sqlx::query_scalar(
        "SELECT rm.menu_id FROM sys_role_menu rm JOIN sys_menu m ON m.id = rm.menu_id
         WHERE rm.role_id = ? AND m.is_deleted = 0 ORDER BY rm.menu_id",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(success("获取成功", RoleDetail { row, authorize }))
}

/// 校验访问权限，返回可用的角色列表。
pub async fn list(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
) -> Result<web::Json<ApiResponse<Vec<RoleOption>>>, ApiError> {
    let actor_id = tokens.subject(&request)?;
    let mut tx = db.begin().await?;
    active_user(&mut tx, &request, actor_id).await?;
    require_permission(
        &mut tx,
        actor_id,
        &[
            "/authority/role/index",
            "/authority/role",
            "/authority/user/create",
            "/authority/user/update",
        ],
    )
    .await?;

    let roles = sqlx::query_as(
        "SELECT id, name, description FROM sys_role WHERE is_deleted = 0 ORDER BY id",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(success("获取成功", roles))
}
