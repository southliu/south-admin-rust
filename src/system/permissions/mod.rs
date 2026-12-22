use std::collections::HashMap;

use actix_web::{HttpRequest, web};
use chrono::{Local, NaiveDateTime};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, MySqlConnection, MySqlPool};

use crate::{
    api::{
        ApiError, ApiResponse,
        input::{max_bytes, max_chars, path_id, query_id},
        pagination::{Page, Pagination},
        serialize_datetime, success,
    },
    auth::{Tokens, authorized_user, is_admin},
    db::{filtered_page, soft_delete},
};

const READ: &[&str] = &["/authority/permission/index", "/authority/permission"];
const DETAIL: &[&str] = &[
    "/authority/permission/view",
    "/authority/permission/detail",
    "/authority/permission",
    "/authority/permission/update",
];
const MISSING: ApiError = ApiError::Business("权限不存在");
const COLUMNS: &str = "id, name, description, create_at AS created_at, update_at AS updated_at";

/// 注册权限路由，保留现有路径和 HTTP 方法。
pub fn configure(config: &mut web::ServiceConfig) {
    config.service(
        web::scope("/permission")
            .route("/page", web::get().to(page))
            .route("/detail", web::get().to(detail))
            .route("/list", web::get().to(list))
            .route("/create", web::post().to(create))
            .route("/update/{permission_id}", web::put().to(update))
            .route("/{permission_id}", web::delete().to(delete)),
    );
}

#[derive(FromRow, Serialize)]
struct Permission {
    id: i32,
    name: String,
    description: Option<String>,
}

#[derive(FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    #[sqlx(flatten)]
    #[serde(flatten)]
    permission: Permission,
    #[serde(serialize_with = "serialize_datetime")]
    created_at: Option<NaiveDateTime>,
    #[serde(serialize_with = "serialize_datetime")]
    updated_at: Option<NaiveDateTime>,
}

#[derive(Deserialize)]
struct Input {
    name: String,
    description: Option<String>,
}

impl Input {
    /// 验证权限名称和描述，避免超长文本变为数据库异常。
    fn validate(&self) -> Result<(), ApiError> {
        max_chars("name", Some(&self.name), 100)?;
        max_bytes("description", self.description.as_deref(), 65_535)
    }
}

/// 将权限名唯一约束冲突转换为业务错误，其他异常统一处理。
pub fn name_error(error: sqlx::Error) -> ApiError {
    if error
        .as_database_error()
        .is_some_and(|error| error.is_unique_violation())
    {
        ApiError::Business("权限名已存在")
    } else {
        error.into()
    }
}

/// 按唯一权限名复用或创建权限，并返回关联菜单所需的 ID。
pub async fn get_or_create(
    db: &mut MySqlConnection,
    name: &str,
    description: &str,
) -> Result<i64, ApiError> {
    let now = Local::now().naive_local();
    let result = sqlx::query("INSERT INTO sys_permission (name, description, is_deleted, create_at, update_at) VALUES (?, ?, 0, ?, ?) ON DUPLICATE KEY UPDATE id = LAST_INSERT_ID(id)")
        .bind(name).bind(description).bind(now).bind(now).execute(db).await.map_err(name_error)?;
    i64::try_from(result.last_insert_id()).map_err(|_| ApiError::Internal)
}

/// 验证当前用户身份及数据库中的管理员角色。
async fn admin(
    db: &mut MySqlConnection,
    tokens: &Tokens,
    request: &HttpRequest,
) -> Result<(), ApiError> {
    let user = authorized_user(db, tokens, request, &[]).await?;
    if !is_admin(db, user.id).await? {
        return Err(ApiError::Forbidden);
    }
    Ok(())
}

/// 校验访问权限，按筛选条件返回权限分页数据。
async fn page(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    query: web::Query<HashMap<String, String>>,
) -> Result<web::Json<ApiResponse<Page<Row>>>, ApiError> {
    let mut tx = db.begin().await?;
    authorized_user(&mut tx, &tokens, &request, READ).await?;
    let page = Pagination::parse(query.get("page"), query.get("pageSize"), 10)?;
    let rows = filtered_page(
        &mut tx,
        page,
        "sys_permission",
        COLUMNS,
        "name",
        query.get("name"),
    )
    .await?;
    tx.commit().await?;
    Ok(success("获取成功", rows))
}

/// 校验访问权限，返回未删除的权限详情。
async fn detail(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    query: web::Query<HashMap<String, String>>,
) -> Result<web::Json<ApiResponse<Row>>, ApiError> {
    let mut tx = db.begin().await?;
    authorized_user(&mut tx, &tokens, &request, DETAIL).await?;
    let permission = sqlx::query_as(
        "SELECT id, name, description, create_at AS created_at, update_at AS updated_at
         FROM sys_permission WHERE id = ? AND is_deleted = 0",
    )
    .bind(query_id(&query)?)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(MISSING)?;
    tx.commit().await?;
    Ok(success("获取成功", permission))
}

/// 校验访问权限，返回可用的权限列表。
async fn list(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
) -> Result<web::Json<ApiResponse<Vec<Permission>>>, ApiError> {
    let mut tx = db.begin().await?;
    authorized_user(&mut tx, &tokens, &request, READ).await?;
    let permissions = sqlx::query_as(
        "SELECT id, name, description FROM sys_permission WHERE is_deleted = 0 ORDER BY id",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(success("获取成功", permissions))
}

/// 查询未删除的权限，不存在时返回权限缺失的业务错误。
async fn find(db: &mut MySqlConnection, id: i64) -> Result<Permission, ApiError> {
    sqlx::query_as(
        "SELECT id, name, description FROM sys_permission WHERE id = ? AND is_deleted = 0",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or(MISSING)
}

/// 校验操作权限，在事务中创建权限并返回结果。
async fn create(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    body: web::Json<Input>,
) -> Result<web::Json<ApiResponse<Permission>>, ApiError> {
    let mut tx = db.begin().await?;
    admin(&mut tx, &tokens, &request).await?;
    let input = body.into_inner();
    input.validate()?;
    let now = Local::now().naive_local();
    let result = sqlx::query("INSERT INTO sys_permission (name, description, is_deleted, create_at, update_at) VALUES (?, ?, 0, ?, ?)")
        .bind(input.name).bind(input.description).bind(now).bind(now).execute(&mut *tx).await.map_err(name_error)?;
    let id = i64::try_from(result.last_insert_id()).map_err(|_| ApiError::Internal)?;
    let permission = find(&mut tx, id).await?;
    tx.commit().await?;
    Ok(success("创建成功", permission))
}

/// 校验操作权限，在事务中更新权限并保留约定的空值语义。
async fn update(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    id: web::Path<String>,
    body: web::Json<Input>,
) -> Result<web::Json<ApiResponse<Permission>>, ApiError> {
    let mut tx = db.begin().await?;
    admin(&mut tx, &tokens, &request).await?;
    let id = path_id(&id, "permission_id")?;
    sqlx::query_scalar::<_, i32>(
        "SELECT id FROM sys_permission WHERE id = ? AND is_deleted = 0 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(MISSING)?;
    let input = body.into_inner();
    input.validate()?;
    sqlx::query("UPDATE sys_permission SET name = ?, description = ?, update_at = ? WHERE id = ?")
        .bind(input.name)
        .bind(input.description.filter(|value| !value.is_empty()))
        .bind(Local::now().naive_local())
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(name_error)?;
    let permission = find(&mut tx, id).await?;
    tx.commit().await?;
    Ok(success("更新成功", permission))
}

/// 校验操作权限，在事务中删除指定权限。
async fn delete(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    id: web::Path<String>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    let mut tx = db.begin().await?;
    admin(&mut tx, &tokens, &request).await?;
    if soft_delete(&mut tx, "sys_permission", &[path_id(&id, "permission_id")?]).await? == 0 {
        return Err(MISSING);
    }
    tx.commit().await?;
    Ok(success("删除成功", ()))
}
