use std::collections::HashMap;

use actix_web::{HttpRequest, web};
use chrono::{Local, NaiveDateTime};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sqlx::{FromRow, MySqlPool, types::Json};

use crate::{
    api::{
        ApiError, ApiResponse,
        input::{batch_ids, max_bytes, max_chars, path_id, query_id},
        pagination::{Page, Pagination},
        serialize_datetime, success,
    },
    auth::{Tokens, authorized_user},
    db::{filtered_page, soft_delete},
};

const LIST: &[&str] = &["/content/article/index", "/content/article"];
const VIEW: &[&str] = &[
    "/content/article/view",
    "/content/article/detail",
    "/content/article",
    "/content/article/update",
];
const UPDATE: &[&str] = &["/content/article/update"];
const DELETE: &[&str] = &["/content/article/delete"];
const MISSING: ApiError = ApiError::Business("文章不存在");
const COLUMNS: &str = "id, title, author, content, creator, updater, create_at AS created_at, update_at AS updated_at";

/// 注册文章路由，保留现有路径和 HTTP 方法。
pub fn configure(config: &mut web::ServiceConfig) {
    config.service(
        web::scope("/article")
            .route("/page", web::get().to(page))
            .route("/detail", web::get().to(detail))
            .route("/create", web::post().to(create))
            .route("/update/{article_id}", web::put().to(update))
            .route("/batchDelete", web::post().to(batch_delete))
            .route("/{article_id}", web::delete().to(delete)),
    );
}

#[derive(FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
struct Article {
    id: i32,
    title: String,
    author: Option<String>,
    content: Option<String>,
    creator: Option<String>,
    updater: Option<String>,
    #[serde(serialize_with = "serialize_datetime")]
    created_at: Option<NaiveDateTime>,
    #[serde(serialize_with = "serialize_datetime")]
    updated_at: Option<NaiveDateTime>,
}

#[derive(FromRow, Serialize)]
struct Detail {
    #[sqlx(flatten)]
    #[serde(flatten)]
    article: Article,
    demo: Option<Json<Value>>,
}

#[derive(Deserialize)]
struct Input {
    title: String,
    author: Option<String>,
    content: Option<String>,
    demo: Option<Map<String, Value>>,
}

impl Input {
    /// 在写入前验证文章的 VARCHAR 字符数和 TEXT 字节数。
    fn validate(&self) -> Result<(), ApiError> {
        max_chars("title", Some(&self.title), 200)?;
        max_chars("author", self.author.as_deref(), 100)?;
        max_bytes("content", self.content.as_deref(), 65_535)
    }
}

/// 校验访问权限，按筛选条件返回文章分页数据。
async fn page(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    query: web::Query<HashMap<String, String>>,
) -> Result<web::Json<ApiResponse<Page<Article>>>, ApiError> {
    let mut tx = db.begin().await?;
    authorized_user(&mut tx, &tokens, &request, LIST).await?;
    let page = Pagination::parse(query.get("page"), query.get("pageSize"), 10)?;
    let result = filtered_page(
        &mut tx,
        page,
        "sys_article",
        COLUMNS,
        "title",
        query.get("title"),
    )
    .await?;
    tx.commit().await?;
    Ok(success("获取成功", result))
}

/// 校验访问权限，返回未删除的文章详情。
async fn detail(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    query: web::Query<HashMap<String, String>>,
) -> Result<web::Json<ApiResponse<Detail>>, ApiError> {
    let mut tx = db.begin().await?;
    authorized_user(&mut tx, &tokens, &request, VIEW).await?;
    let article = sqlx::query_as(
        "SELECT id, title, author, content, demo, creator, updater, create_at AS created_at, update_at AS updated_at
         FROM sys_article WHERE id = ? AND is_deleted = 0",
    )
    .bind(query_id(&query)?)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(MISSING)?;
    tx.commit().await?;
    Ok(success("获取成功", article))
}

/// 校验操作权限，在事务中创建文章并返回结果。
async fn create(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    body: web::Json<Input>,
) -> Result<web::Json<ApiResponse<Value>>, ApiError> {
    let mut tx = db.begin().await?;
    let user = authorized_user(&mut tx, &tokens, &request, &["/content/article/create"]).await?;
    let input = body.into_inner();
    input.validate()?;
    let now = Local::now().naive_local();
    let inserted = sqlx::query("INSERT INTO sys_article (title, author, content, demo, creator, is_deleted, create_at, update_at) VALUES (?, ?, ?, ?, ?, 0, ?, ?)")
        .bind(input.title).bind(input.author.filter(|value| !value.is_empty())).bind(input.content.filter(|value| !value.is_empty()))
        .bind(Json(input.demo)).bind(user.display_name()).bind(now).bind(now).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(success(
        "创建成功",
        json!({"id": inserted.last_insert_id()}),
    ))
}

/// 校验操作权限，在事务中更新文章并保留约定的空值语义。
async fn update(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    id: web::Path<String>,
    body: web::Json<Input>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    let mut tx = db.begin().await?;
    let user = authorized_user(&mut tx, &tokens, &request, UPDATE).await?;
    let id = path_id(&id, "article_id")?;
    sqlx::query_scalar::<_, i32>(
        "SELECT id FROM sys_article WHERE id = ? AND is_deleted = 0 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(MISSING)?;
    let input = body.into_inner();
    input.validate()?;
    sqlx::query("UPDATE sys_article SET title = ?, author = ?, content = ?, demo = ?, updater = ?, update_at = ? WHERE id = ?")
        .bind(input.title).bind(input.author.filter(|value| !value.is_empty())).bind(input.content.filter(|value| !value.is_empty()))
        .bind(Json(input.demo)).bind(user.display_name()).bind(Local::now().naive_local()).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(success("更新成功", ()))
}

/// 校验操作权限，在事务中删除指定文章。
async fn delete(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    id: web::Path<String>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    let mut tx = db.begin().await?;
    authorized_user(&mut tx, &tokens, &request, DELETE).await?;
    if soft_delete(&mut tx, "sys_article", &[path_id(&id, "article_id")?]).await? == 0 {
        return Err(MISSING);
    }
    tx.commit().await?;
    Ok(success("删除成功", ()))
}

/// 校验操作权限和批量 ID，在事务中删除所选文章。
async fn batch_delete(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    body: web::Json<Value>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    let mut tx = db.begin().await?;
    authorized_user(&mut tx, &tokens, &request, DELETE).await?;
    let ids = batch_ids(body.into_inner(), "请选择要删除的文章")?;
    soft_delete(&mut tx, "sys_article", &ids).await?;
    tx.commit().await?;
    Ok(success("批量删除成功", ()))
}
