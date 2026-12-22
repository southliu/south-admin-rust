use std::collections::HashSet;

use actix_web::{HttpRequest, web};
use chrono::Local;
use serde_json::Value;
use sqlx::{MySql, MySqlConnection, MySqlPool, QueryBuilder, Transaction};

use crate::{
    api::{
        ApiError, ApiResponse,
        input::{Integer, decode, limit_batch, normalize_ids},
        pagination::integer_text,
        success,
    },
    auth::{Tokens, active_user, is_admin, password, require_permission},
    db::validate_references,
};

use super::{
    input::{self, BatchDelete, Create, Update, UpdatePassword},
    queries::{User, find_user, roles_for_users},
};

const ID_CHUNK_SIZE: usize = 1000;
const USER_MISSING: ApiError = ApiError::Business("用户不存在");
const USERNAME_TAKEN: ApiError = ApiError::Business("用户名已存在");

/// 按 ID 顺序锁定操作者和目标用户，再验证账号状态及操作权限。
async fn begin_write(
    db: &MySqlPool,
    request: &HttpRequest,
    actor: i32,
    targets: &[i64],
    permissions: &[&str],
) -> Result<Transaction<'static, MySql>, ApiError> {
    let mut ids = targets.to_vec();
    ids.push(i64::from(actor));
    ids.sort_unstable();
    ids.dedup();

    let mut tx = db.begin().await?;
    // Serialize writes to the actor and targets before checking role grants and account status.
    for chunk in ids.chunks(ID_CHUNK_SIZE) {
        let mut lock = QueryBuilder::<MySql>::new("SELECT id FROM sys_user WHERE id IN ");
        push_ids(&mut lock, chunk);
        lock.push(" ORDER BY id FOR UPDATE");
        lock.build_query_scalar::<i32>().fetch_all(&mut *tx).await?;
    }
    active_user(&mut tx, request, actor).await?;
    if !permissions.is_empty() {
        require_permission(&mut tx, actor, permissions).await?;
    }
    Ok(tx)
}

/// 在密码计算前校验访问资格并释放读事务，写入阶段仍重新校验当前权限和数据。
async fn check_password_access(
    db: &MySqlPool,
    request: &HttpRequest,
    actor: i32,
    target: Option<i64>,
    roles: &[Integer],
    permission: &str,
    username: &str,
) -> Result<(), ApiError> {
    let mut tx = db.begin().await?;
    active_user(&mut tx, request, actor).await?;
    require_permission(&mut tx, actor, &[permission]).await?;
    if let Some(id) = target {
        find_user(&mut tx, id).await?.ok_or(USER_MISSING)?;
    }
    validate_grant(&mut tx, actor, target, roles).await?;
    validate_references(&mut tx, "sys_role", roles, "roleIds").await?;
    check_username(&mut tx, username, target).await?;
    tx.commit().await?;
    Ok(())
}

/// 将 ID 列表作为绑定参数写入 SQL 的 IN 条件。
fn push_ids(query: &mut QueryBuilder<MySql>, ids: &[i64]) {
    query.push("(");
    let mut list = query.separated(", ");
    for id in ids {
        list.push_bind(*id);
    }
    query.push(")");
}

/// 解析用户路径 ID，失败时返回对应字段的校验错误。
fn request_id(value: &str) -> Result<i64, ApiError> {
    integer_text(value).parse().map_err(|_| {
        ApiError::Validation(
            "path.user_id: Input should be a valid integer, unable to parse string as an integer"
                .into(),
        )
    })
}

/// 检查目标用户集合是否包含仍有效的管理员账号。
async fn contains_admin(db: &mut MySqlConnection, ids: &[i64]) -> Result<bool, ApiError> {
    for chunk in ids.chunks(ID_CHUNK_SIZE) {
        let mut query = QueryBuilder::<MySql>::new(
            "SELECT ur.user_id FROM sys_user_role ur
             JOIN sys_user u ON u.id = ur.user_id AND u.is_deleted = 0
             JOIN sys_role r ON r.id = ur.role_id AND r.is_deleted = 0
             WHERE r.name = 'admin' AND ur.user_id IN ",
        );
        push_ids(&mut query, chunk);
        query.push(" LIMIT 1");
        if query
            .build_query_scalar::<i32>()
            .fetch_optional(&mut *db)
            .await?
            .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 保护管理员账号，并限制非管理员分配自己未持有的角色。
async fn validate_grant(
    db: &mut MySqlConnection,
    actor: i32,
    target: Option<i64>,
    roles: &[Integer],
) -> Result<(), ApiError> {
    if is_admin(db, actor).await? {
        return Ok(());
    }
    if let Some(target) = target
        && contains_admin(db, &[target]).await?
    {
        return Err(ApiError::Business("不能修改管理员账号"));
    }
    if !roles.is_empty() {
        let mut owned = roles_for_users(db, &[actor]).await?;
        let owned: HashSet<_> = owned
            .remove(&actor)
            .unwrap_or_default()
            .into_iter()
            .map(|role| i64::from(role.id))
            .collect();
        if roles.iter().any(|role| !owned.contains(&role.0)) {
            return Err(ApiError::Business("不能分配自己未持有的角色"));
        }
    }
    Ok(())
}

/// 检查用户名唯一性，更新时允许保留当前账号的用户名。
async fn check_username(
    db: &mut MySqlConnection,
    username: &str,
    current: Option<i64>,
) -> Result<(), ApiError> {
    let existing = sqlx::query_scalar::<_, i32>("SELECT id FROM sys_user WHERE username = ?")
        .bind(username)
        .fetch_optional(db)
        .await?;
    if existing.is_some_and(|id| Some(i64::from(id)) != current) {
        return Err(USERNAME_TAKEN);
    }
    Ok(())
}

/// 将用户名唯一约束冲突转换为业务错误。
fn username_error(error: sqlx::Error) -> ApiError {
    if error
        .as_database_error()
        .is_some_and(|error| error.is_unique_violation())
    {
        USERNAME_TAKEN
    } else {
        error.into()
    }
}

/// 在当前事务中全量替换用户与角色的关联。
async fn replace_roles(
    db: &mut MySqlConnection,
    id: i64,
    roles: &[Integer],
) -> Result<(), ApiError> {
    validate_references(db, "sys_role", roles, "roleIds").await?;
    sqlx::query("DELETE FROM sys_user_role WHERE user_id = ?")
        .bind(id)
        .execute(&mut *db)
        .await?;
    for chunk in roles.chunks(ID_CHUNK_SIZE) {
        let mut insert =
            QueryBuilder::<MySql>::new("INSERT INTO sys_user_role (user_id, role_id) ");
        insert.push_values(chunk, |mut row, role| {
            row.push_bind(id).push_bind(role.0);
        });
        insert.build().execute(&mut *db).await?;
    }
    Ok(())
}

/// 分批软删除用户，同时写入删除时间和修改时间。
async fn soft_delete(db: &mut MySqlConnection, ids: &[i64]) -> Result<(), ApiError> {
    let now = Local::now().naive_local();
    for chunk in ids.chunks(ID_CHUNK_SIZE) {
        let mut query =
            QueryBuilder::<MySql>::new("UPDATE sys_user SET is_deleted = 1, deleted_at = ");
        query
            .push_bind(now)
            .push(", update_at = ")
            .push_bind(now)
            .push(" WHERE is_deleted = 0 AND id IN ");
        push_ids(&mut query, chunk);
        query.build().execute(&mut *db).await?;
    }
    Ok(())
}

/// 校验操作权限，在事务中创建用户并返回结果。
pub async fn create(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    body: web::Json<Value>,
) -> Result<web::Json<ApiResponse<User>>, ApiError> {
    let actor = tokens.subject(&request)?;
    let mut input: Create = decode(body.into_inner(), input::ROLE_FIELDS)?;
    normalize_ids(&mut input.role_ids, "roleIds")?;
    check_password_access(
        &db,
        &request,
        actor,
        None,
        &input.role_ids,
        "/authority/user/create",
        &input.profile.username,
    )
    .await?;
    input.profile.validate()?;
    let status = input::status(input.status)?;
    let hash = password::hash(input.password).await?;

    let mut tx = begin_write(&db, &request, actor, &[], &["/authority/user/create"]).await?;
    validate_grant(&mut tx, actor, None, &input.role_ids).await?;
    let username = input.profile.username;
    check_username(&mut tx, &username, None).await?;
    let now = Local::now().naive_local();
    let result = sqlx::query(
        "INSERT INTO sys_user (username, password, name, email, phone, status, is_deleted, create_at, update_at)
         VALUES (?, ?, ?, ?, ?, ?, 0, ?, ?)",
    ).bind(username).bind(hash).bind(input.profile.name).bind(input.profile.email)
        .bind(input.profile.phone).bind(status).bind(now).bind(now)
        .execute(&mut *tx).await.map_err(username_error)?;
    let id = i64::try_from(result.last_insert_id()).map_err(|_| ApiError::Internal)?;
    if !input.role_ids.is_empty() {
        replace_roles(&mut tx, id, &input.role_ids).await?;
    }
    let user = find_user(&mut tx, id).await?.ok_or(ApiError::Internal)?;
    tx.commit().await?;
    Ok(success("创建成功", user))
}

/// 校验操作权限，在事务中更新用户并保留约定的空值语义。
pub async fn update(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    path: web::Path<String>,
    body: web::Json<Value>,
) -> Result<web::Json<ApiResponse<User>>, ApiError> {
    let actor = tokens.subject(&request)?;
    let id = request_id(&path)?;
    let mut input: Update = decode(body.into_inner(), input::ROLE_FIELDS)?;
    if let Some(roles) = &mut input.role_ids {
        normalize_ids(roles, "roleIds")?;
    }
    let hash = match input
        .password
        .take()
        .filter(|password| !password.is_empty())
    {
        Some(password) => {
            check_password_access(
                &db,
                &request,
                actor,
                Some(id),
                input.role_ids.as_deref().unwrap_or_default(),
                "/authority/user/update",
                &input.profile.username,
            )
            .await?;
            input.profile.validate()?;
            Some(password::hash(password).await?)
        }
        None => None,
    };
    let mut tx = begin_write(&db, &request, actor, &[id], &["/authority/user/update"]).await?;
    find_user(&mut tx, id).await?.ok_or(USER_MISSING)?;
    validate_grant(
        &mut tx,
        actor,
        Some(id),
        input.role_ids.as_deref().unwrap_or_default(),
    )
    .await?;
    input.profile.validate()?;
    let status = input.status.map(input::status).transpose()?;
    check_username(&mut tx, &input.profile.username, Some(id)).await?;

    sqlx::query(
        "UPDATE sys_user SET username = ?, name = ?, email = ?, phone = ?,
         status = COALESCE(?, status), password = COALESCE(?, password), update_at = ? WHERE id = ?",
    ).bind(input.profile.username)
        .bind(input.profile.name.filter(|value| !value.is_empty()))
        .bind(input.profile.email.filter(|value| !value.is_empty()))
        .bind(input.profile.phone.filter(|value| !value.is_empty()))
        .bind(status).bind(hash).bind(Local::now().naive_local()).bind(id)
        .execute(&mut *tx).await.map_err(username_error)?;
    if let Some(roles) = input.role_ids {
        replace_roles(&mut tx, id, &roles).await?;
    }
    let user = find_user(&mut tx, id).await?.ok_or(ApiError::Internal)?;
    tx.commit().await?;
    Ok(success("更新成功", user))
}

/// 校验操作权限，在事务中删除指定用户。
pub async fn delete(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    path: web::Path<String>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    let actor = tokens.subject(&request)?;
    let id = request_id(&path)?;
    let mut tx = begin_write(&db, &request, actor, &[id], &["/authority/user/delete"]).await?;
    find_user(&mut tx, id).await?.ok_or(USER_MISSING)?;
    validate_grant(&mut tx, actor, Some(id), &[]).await?;
    soft_delete(&mut tx, &[id]).await?;
    tx.commit().await?;
    Ok(success("删除成功", ()))
}

/// 校验操作权限和批量 ID，在事务中删除所选用户。
pub async fn batch_delete(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    body: web::Json<Value>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    let actor = tokens.subject(&request)?;
    let input: BatchDelete = decode(body.into_inner(), &[])?;
    limit_batch("ids", input.ids.len())?;
    let mut ids: Vec<_> = input.ids.into_iter().map(|id| id.0).collect();
    ids.sort_unstable();
    ids.dedup();
    let mut tx = begin_write(&db, &request, actor, &ids, &["/authority/user/delete"]).await?;
    if ids.is_empty() {
        return Err(ApiError::Business("请选择要删除的用户"));
    }
    if !is_admin(&mut tx, actor).await? && contains_admin(&mut tx, &ids).await? {
        return Err(ApiError::Business("不能删除管理员账号"));
    }
    soft_delete(&mut tx, &ids).await?;
    tx.commit().await?;
    Ok(success("批量删除成功", ()))
}

/// 在事务外计算密码，持锁写入前重新核对账号状态和当前密码，避免覆盖并发重置。
pub async fn update_password(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    body: web::Json<Value>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    let actor = tokens.subject(&request)?;
    let input: UpdatePassword = decode(body.into_inner(), input::PASSWORD_FIELDS)?;
    let mut tx = db.begin().await?;
    active_user(&mut tx, &request, actor).await?;
    if input.new_password != input.confirm_password {
        return Err(ApiError::Business("新旧密码不一致"));
    }
    let current = sqlx::query_scalar::<_, String>(
        "SELECT password FROM sys_user WHERE id = ? AND is_deleted = 0",
    )
    .bind(actor)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(USER_MISSING)?;
    tx.commit().await?;
    if !password::verify(input.old_password, current.clone()).await? {
        return Err(ApiError::Business("旧密码错误"));
    }
    let new_hash = password::hash(input.new_password).await?;
    let mut tx = begin_write(&db, &request, actor, &[], &[]).await?;
    let latest: String =
        sqlx::query_scalar("SELECT password FROM sys_user WHERE id = ? AND is_deleted = 0")
            .bind(actor)
            .fetch_one(&mut *tx)
            .await?;
    if latest != current {
        return Err(ApiError::Business("旧密码错误"));
    }
    sqlx::query("UPDATE sys_user SET password = ?, update_at = ? WHERE id = ?")
        .bind(new_hash)
        .bind(Local::now().naive_local())
        .bind(actor)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(success("更新成功", ()))
}
