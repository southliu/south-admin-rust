use std::collections::HashMap;

use actix_web::{HttpRequest, web};
use chrono::NaiveDateTime;
use serde::Serialize;
use sqlx::{FromRow, MySql, MySqlPool, QueryBuilder};

use crate::{
    api::{
        ApiError, ApiResponse,
        pagination::{Page, Pagination, integer_text, invalid_integer},
        serialize_datetime, success,
    },
    auth::{Tokens, active_user, require_permission},
};

#[derive(FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogItem {
    id: i32,
    username: Option<String>,
    method: Option<String>,
    url: Option<String>,
    status: Option<String>,
    error: Option<String>,
    latency: i64,
    #[sqlx(rename = "type")]
    #[serde(rename = "type")]
    kind: i32,
    #[serde(serialize_with = "serialize_datetime")]
    created_at: Option<NaiveDateTime>,
}

/// 校验访问权限，按筛选条件返回日志分页数据。
pub async fn page(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    query: web::Query<HashMap<String, String>>,
) -> Result<web::Json<ApiResponse<Page<LogItem>>>, ApiError> {
    let user_id = tokens.subject(&request)?;
    let mut tx = db.begin().await?;
    active_user(&mut tx, &request, user_id).await?;
    require_permission(
        &mut tx,
        user_id,
        &["/authority/log/index", "/authority/log"],
    )
    .await?;

    let pagination = Pagination::parse(query.get("page"), query.get("pageSize"), 10)?;
    let kind = query
        .get("type")
        .map(|value| integer_text(value).parse::<i64>())
        .transpose()
        .map_err(|_| ApiError::Validation(invalid_integer("type")))?;
    let username = query.get("username").filter(|value| !value.is_empty());
    let add_filters = |query: &mut QueryBuilder<MySql>| {
        query.push(" WHERE 1 = 1");
        if let Some(username) = username {
            query
                .push(" AND username LIKE ")
                .push_bind(format!("%{username}%"));
        }
        if let Some(kind) = kind.filter(|kind| *kind >= 0) {
            query.push(" AND type = ").push_bind(kind);
        }
    };

    let mut count = QueryBuilder::<MySql>::new("SELECT CAST(COUNT(*) AS UNSIGNED) FROM sys_log");
    add_filters(&mut count);
    let total = count
        .build_query_scalar::<u64>()
        .fetch_one(&mut *tx)
        .await?;

    let offset = pagination.offset();
    let items = if offset < total {
        let mut entries = QueryBuilder::<MySql>::new(
            "SELECT id, username, method, url, status, error, latency, type, create_at AS created_at FROM sys_log",
        );
        add_filters(&mut entries);
        entries
            .push(" ORDER BY create_at DESC, id DESC LIMIT ")
            .push_bind(pagination.size)
            .push(" OFFSET ")
            .push_bind(offset);
        entries
            .build_query_as::<LogItem>()
            .fetch_all(&mut *tx)
            .await?
    } else {
        Vec::new()
    };
    tx.commit().await?;
    Ok(success("获取成功", pagination.finish(items, total)))
}
