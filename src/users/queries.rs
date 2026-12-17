use std::collections::HashMap;

use actix_web::{HttpRequest, web};
use chrono::NaiveDateTime;
use serde::Serialize;
use sqlx::{FromRow, MySql, MySqlConnection, MySqlPool, QueryBuilder};

use crate::{
    api::{
        ApiError, ApiResponse,
        pagination::{Page, Pagination, integer_text},
        serialize_datetime, success,
    },
    auth::{Tokens, active_user, authorized_user, require_permission},
};

#[derive(FromRow, Serialize)]
pub struct User {
    pub id: i32,
    pub username: String,
    name: Option<String>,
    phone: Option<String>,
    email: Option<String>,
    pub status: i32,
}

impl User {
    /// 优先使用非空姓名，缺省时使用用户名作为操作人显示名称。
    pub fn display_name(&self) -> &str {
        self.name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or(&self.username)
    }
}

#[derive(FromRow, Serialize)]
pub struct UserOption {
    id: i32,
    username: String,
    name: Option<String>,
    email: Option<String>,
    phone: Option<String>,
}

/// 校验访问权限，返回可用的用户列表。
pub async fn list(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
) -> Result<web::Json<ApiResponse<Vec<UserOption>>>, ApiError> {
    let mut tx = db.begin().await?;
    authorized_user(
        &mut tx,
        &tokens,
        &request,
        &["/authority/user/index", "/authority/user"],
    )
    .await?;
    let users = sqlx::query_as("SELECT id, username, name, email, phone FROM sys_user WHERE is_deleted = 0 AND status = 1 ORDER BY id")
        .fetch_all(&mut *tx).await?;
    tx.commit().await?;
    Ok(success("获取成功", users))
}

/// 查询指定未删除用户的基础信息，不读取密码哈希。
pub async fn find_user(db: &mut MySqlConnection, id: i64) -> Result<Option<User>, sqlx::Error> {
    sqlx::query_as("SELECT id, username, name, phone, email, status FROM sys_user WHERE id = ? AND is_deleted = 0")
        .bind(id)
        .fetch_optional(db)
        .await
}

#[derive(Serialize)]
pub struct Role {
    pub id: i32,
    pub name: String,
}

/// 批量查询用户的有效角色关联，避免逐用户查询。
pub async fn roles_for_users(
    db: &mut MySqlConnection,
    user_ids: &[i32],
) -> Result<HashMap<i32, Vec<Role>>, sqlx::Error> {
    let mut roles: HashMap<i32, Vec<Role>> = HashMap::new();
    if user_ids.is_empty() {
        return Ok(roles);
    }

    let mut query = QueryBuilder::<MySql>::new(
        "SELECT ur.user_id, r.id, r.name FROM sys_user_role AS ur
         JOIN sys_role AS r ON r.id = ur.role_id AND r.is_deleted = 0
         WHERE ur.user_id IN (",
    );
    let mut ids = query.separated(", ");
    for id in user_ids {
        ids.push_bind(*id);
    }
    query.push(") ORDER BY ur.user_id, r.id");

    for (user_id, id, name) in query
        .build_query_as::<(i32, i32, String)>()
        .fetch_all(db)
        .await?
    {
        roles.entry(user_id).or_default().push(Role { id, name });
    }
    Ok(roles)
}

/// 为用户查询添加软删除条件和绑定参数的模糊筛选。
fn user_filters(query: &mut QueryBuilder<MySql>, filters: &HashMap<String, String>) {
    query.push(" WHERE is_deleted = 0");
    for column in ["username", "email", "phone"] {
        if let Some(value) = filters.get(column).filter(|value| !value.is_empty()) {
            query
                .push(" AND ")
                .push(column)
                .push(" LIKE ")
                .push_bind(format!("%{value}%"));
        }
    }
}

/// 解析用户分页参数及兼容别名，默认每页二十条。
fn pagination(query: &HashMap<String, String>) -> Result<Pagination, ApiError> {
    Pagination::parse(
        query.get("page"),
        query.get("pageSize").or_else(|| query.get("page_size")),
        20,
    )
}

#[derive(FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
struct UserPageRow {
    #[sqlx(flatten)]
    #[serde(flatten)]
    user: User,
    #[serde(serialize_with = "serialize_datetime")]
    created_at: Option<NaiveDateTime>,
    #[serde(serialize_with = "serialize_datetime")]
    updated_at: Option<NaiveDateTime>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserPageItem {
    #[serde(flatten)]
    row: UserPageRow,
    roles: Vec<Role>,
    roles_name: String,
    role_count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UserDetail {
    #[serde(flatten)]
    row: UserPageRow,
    role_ids: Vec<i32>,
    roles: Vec<Role>,
}

/// 校验访问权限，返回未删除的用户详情。
pub async fn detail(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    query: web::Query<HashMap<String, String>>,
) -> Result<web::Json<ApiResponse<UserDetail>>, ApiError> {
    let actor_id = tokens.subject(&request)?;
    let mut tx = db.begin().await?;
    active_user(&mut tx, &request, actor_id).await?;
    require_permission(
        &mut tx,
        actor_id,
        &[
            "/authority/user/view",
            "/authority/user/detail",
            "/authority/user",
            "/authority/user/update",
        ],
    )
    .await?;

    let id = query
        .get("id")
        .ok_or_else(|| ApiError::Validation("query.id: Field required".into()))?;
    let id = integer_text(id)
        .parse::<i64>()
        .map_err(|_| ApiError::Validation(crate::api::pagination::invalid_integer("id")))?;
    let row = sqlx::query_as::<_, UserPageRow>(
        "SELECT id, username, name, phone, email, status, create_at AS created_at, update_at AS updated_at
         FROM sys_user WHERE id = ? AND is_deleted = 0",
    ).bind(id).fetch_optional(&mut *tx).await?.ok_or(ApiError::Business("用户不存在"))?;
    let roles = roles_for_users(&mut tx, &[row.user.id])
        .await?
        .remove(&row.user.id)
        .unwrap_or_default();
    let role_ids = roles.iter().map(|role| role.id).collect();
    tx.commit().await?;
    Ok(success(
        "获取成功",
        UserDetail {
            row,
            role_ids,
            roles,
        },
    ))
}

/// 校验访问权限，按筛选条件返回用户分页数据。
pub async fn page(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    query: web::Query<HashMap<String, String>>,
) -> Result<web::Json<ApiResponse<Page<UserPageItem>>>, ApiError> {
    let user_id = tokens.subject(&request)?;
    let mut tx = db.begin().await?;
    active_user(&mut tx, &request, user_id).await?;
    require_permission(
        &mut tx,
        user_id,
        &["/authority/user/index", "/authority/user"],
    )
    .await?;

    let pagination = pagination(&query)?;

    let mut count_query =
        QueryBuilder::<MySql>::new("SELECT CAST(COUNT(*) AS UNSIGNED) FROM sys_user");
    user_filters(&mut count_query, &query);
    let total = count_query
        .build_query_scalar::<u64>()
        .fetch_one(&mut *tx)
        .await?;

    let offset = pagination.offset();
    let mut items = Vec::new();
    if offset < total {
        let mut page_query = QueryBuilder::<MySql>::new(
            "SELECT id, username, name, phone, email, status, create_at AS created_at, update_at AS updated_at FROM sys_user",
        );
        user_filters(&mut page_query, &query);
        page_query
            .push(" ORDER BY create_at DESC, id ASC LIMIT ")
            .push_bind(pagination.size)
            .push(" OFFSET ")
            .push_bind(offset);
        let rows = page_query
            .build_query_as::<UserPageRow>()
            .fetch_all(&mut *tx)
            .await?;
        let ids: Vec<_> = rows.iter().map(|row| row.user.id).collect();
        let mut roles = roles_for_users(&mut tx, &ids).await?;

        items = rows
            .into_iter()
            .map(|row| {
                let roles = roles.remove(&row.user.id).unwrap_or_default();
                UserPageItem {
                    roles_name: roles
                        .iter()
                        .map(|role| role.name.as_str())
                        .collect::<Vec<_>>()
                        .join(","),
                    role_count: roles.len(),
                    roles,
                    row,
                }
            })
            .collect();
    }
    tx.commit().await?;

    Ok(success("获取成功", pagination.finish(items, total)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 验证用户分页默认值、参数别名及重复参数取最后值的约定。
    #[test]
    fn pagination_keeps_defaults_aliases_and_the_last_value() {
        for (input, expected) in [
            ("", (1, 20)),
            ("page_size=4", (1, 4)),
            ("page=2.0&pageSize=3&page_size=4&pageSize=5", (2, 5)),
        ] {
            let query = web::Query::from_query(input).unwrap();
            let pagination = pagination(&query).unwrap();
            assert_eq!((pagination.page, pagination.size), expected);
        }
    }

    /// 验证页码和每页条数同时非法时能报告两个字段。
    #[test]
    fn pagination_reports_both_invalid_fields() {
        let query = web::Query::from_query("page=0&pageSize=201").unwrap();
        let Err(ApiError::Validation(message)) = pagination(&query) else {
            panic!("expected invalid pagination to produce a validation error");
        };
        assert!(message.contains("query.page:"));
        assert!(message.contains("query.pageSize:"));
    }
}
