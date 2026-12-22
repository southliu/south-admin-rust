use actix_web::{HttpRequest, web};
use chrono::Local;
use serde::Deserialize;
use serde_json::Value;
use sqlx::{MySql, MySqlConnection, MySqlPool, QueryBuilder, Transaction};

use crate::{
    api::{
        ApiError, ApiResponse,
        input::{Integer, decode, normalize_ids},
        pagination::integer_text,
        success,
    },
    auth::{Tokens, active_user, is_admin, require_permission},
    db::validate_references,
};

use super::{
    ID_CHUNK_SIZE, ROLE_UPDATE,
    authorization::require_owned_menus,
    push_ids,
    queries::{ROLE_MISSING, RoleOption, find_role},
};

const NAME_TAKEN: ApiError = ApiError::Business("角色名已存在");
const AUTHORIZATION_ALIASES: &[(&str, &str)] = &[("roleId", "role_id"), ("menuIds", "menu_ids")];

#[derive(Deserialize)]
struct RoleInput {
    name: String,
    description: Option<String>,
    authorize: Option<Vec<Integer>>,
}

impl RoleInput {
    /// 按数据库字段长度校验角色名称和描述。
    fn validate(&self) -> Result<(), ApiError> {
        if self.name.chars().nth(50).is_some() {
            return Err(ApiError::Validation("body.name: 最多允许 50 个字符".into()));
        }
        if self
            .description
            .as_ref()
            .is_some_and(|text| text.len() > 65_535)
        {
            return Err(ApiError::Validation(
                "body.description: 最多允许 65535 个字节".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SaveAuthorization {
    role_id: Integer,
    menu_ids: Vec<Integer>,
}

/// 锁定操作者及相关角色，在事务中重新验证账号状态和操作权限。
async fn begin_write(
    db: &MySqlPool,
    request: &HttpRequest,
    actor: i32,
    target: Option<i64>,
    permission: &str,
) -> Result<Transaction<'static, MySql>, ApiError> {
    let mut tx = db.begin().await?;
    // Lock the actor before their memberships, then serialize edits to the relevant roles.
    sqlx::query_scalar::<_, i32>("SELECT id FROM sys_user WHERE id = ? FOR UPDATE")
        .bind(actor)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    let mut roles: Vec<i64> = sqlx::query_scalar::<_, i32>(
        "SELECT role_id FROM sys_user_role WHERE user_id = ? ORDER BY role_id FOR UPDATE",
    )
    .bind(actor)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(i64::from)
    .collect();
    roles.extend(target);
    roles.sort_unstable();
    roles.dedup();
    for chunk in roles.chunks(ID_CHUNK_SIZE) {
        let mut lock = QueryBuilder::<MySql>::new("SELECT id FROM sys_role WHERE id IN ");
        push_ids(&mut lock, chunk);
        lock.push(" ORDER BY id FOR UPDATE");
        lock.build_query_scalar::<i32>().fetch_all(&mut *tx).await?;
    }
    active_user(&mut tx, request, actor).await?;
    require_permission(&mut tx, actor, &[permission]).await?;
    Ok(tx)
}

/// 解析角色路径 ID，失败时返回对应字段的校验错误。
fn request_id(value: &str) -> Result<i64, ApiError> {
    integer_text(value).parse().map_err(|_| {
        ApiError::Validation(
            "path.role_id: Input should be a valid integer, unable to parse string as an integer"
                .into(),
        )
    })
}

/// 保护管理员角色，并限制非管理员的角色名称与菜单授权范围。
async fn validate_grant(
    db: &mut MySqlConnection,
    actor: i32,
    id: Option<i64>,
    new_name: Option<&str>,
    requested: &[Integer],
) -> Result<(), ApiError> {
    let protected = match id {
        Some(id) => sqlx::query_scalar::<_, bool>(
            "SELECT name = 'admin' FROM sys_role WHERE id = ? AND is_deleted = 0",
        )
        .bind(id)
        .fetch_optional(&mut *db)
        .await?
        .ok_or(ROLE_MISSING)?,
        None => false,
    };
    if is_admin(db, actor).await? {
        return Ok(());
    }
    if protected {
        return Err(ApiError::Business("不能修改管理员角色"));
    }
    if let Some(name) = new_name {
        // The database uses this name to identify administrative grants, including collation equivalents.
        let reserved = sqlx::query_scalar::<_, bool>("SELECT ? = 'admin'")
            .bind(name)
            .fetch_one(&mut *db)
            .await?;
        if reserved {
            return Err(ApiError::Business("不能修改管理员角色"));
        }
    }
    require_owned_menus(db, actor, requested).await
}

/// 将角色名唯一约束冲突转换为业务错误。
fn name_error(error: sqlx::Error) -> ApiError {
    if error
        .as_database_error()
        .is_some_and(|error| error.is_unique_violation())
    {
        NAME_TAKEN
    } else {
        error.into()
    }
}

/// 在当前事务中全量替换角色与菜单的关联。
async fn replace_menus(
    db: &mut MySqlConnection,
    id: i64,
    menus: &[Integer],
) -> Result<(), ApiError> {
    validate_references(db, "sys_menu", menus, "menuIds").await?;
    sqlx::query("DELETE FROM sys_role_menu WHERE role_id = ?")
        .bind(id)
        .execute(&mut *db)
        .await?;
    for chunk in menus.chunks(ID_CHUNK_SIZE) {
        let mut insert =
            QueryBuilder::<MySql>::new("INSERT INTO sys_role_menu (role_id, menu_id) ");
        insert.push_values(chunk, |mut row, menu| {
            row.push_bind(id).push_bind(menu.0);
        });
        insert.build().execute(&mut *db).await?;
    }
    Ok(())
}

/// 校验操作权限，在事务中创建角色并返回结果。
pub async fn create(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    body: web::Json<Value>,
) -> Result<web::Json<ApiResponse<RoleOption>>, ApiError> {
    let actor = tokens.subject(&request)?;
    let mut role: RoleInput = decode(body.into_inner(), &[])?;
    if let Some(menus) = &mut role.authorize {
        normalize_ids(menus, "authorize")?;
    }
    let mut tx = begin_write(&db, &request, actor, None, "/authority/role/create").await?;
    let menus = role.authorize.as_deref().unwrap_or_default();
    validate_grant(&mut tx, actor, None, Some(&role.name), menus).await?;
    role.validate()?;
    let now = Local::now().naive_local();
    let result = sqlx::query(
        "INSERT INTO sys_role (name, description, is_deleted, create_at, update_at) VALUES (?, ?, 0, ?, ?)",
    ).bind(role.name).bind(role.description).bind(now).bind(now)
        .execute(&mut *tx).await.map_err(name_error)?;
    let id = i64::try_from(result.last_insert_id()).map_err(|_| ApiError::Internal)?;
    if !menus.is_empty() {
        replace_menus(&mut tx, id, menus).await?;
    }
    let role = find_role(&mut tx, id).await?;
    tx.commit().await?;
    Ok(success("创建成功", role))
}

/// 校验操作权限，在事务中更新角色并保留约定的空值语义。
pub async fn update(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    path: web::Path<String>,
    body: web::Json<Value>,
) -> Result<web::Json<ApiResponse<RoleOption>>, ApiError> {
    let actor = tokens.subject(&request)?;
    let id = request_id(&path)?;
    let mut role: RoleInput = decode(body.into_inner(), &[])?;
    if let Some(menus) = &mut role.authorize {
        normalize_ids(menus, "authorize")?;
    }
    let mut tx = begin_write(&db, &request, actor, Some(id), ROLE_UPDATE).await?;
    validate_grant(
        &mut tx,
        actor,
        Some(id),
        Some(&role.name),
        role.authorize.as_deref().unwrap_or_default(),
    )
    .await?;
    role.validate()?;
    sqlx::query("UPDATE sys_role SET name = ?, description = ?, update_at = ? WHERE id = ?")
        .bind(role.name)
        .bind(role.description.filter(|value| !value.is_empty()))
        .bind(Local::now().naive_local())
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(name_error)?;
    if let Some(menus) = role.authorize {
        replace_menus(&mut tx, id, &menus).await?;
    }
    let role = find_role(&mut tx, id).await?;
    tx.commit().await?;
    Ok(success("更新成功", role))
}

/// 校验操作权限，在事务中删除指定角色。
pub async fn delete(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    path: web::Path<String>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    let actor = tokens.subject(&request)?;
    let id = request_id(&path)?;
    let mut tx = begin_write(&db, &request, actor, Some(id), "/authority/role/delete").await?;
    validate_grant(&mut tx, actor, Some(id), None, &[]).await?;
    let now = Local::now().naive_local();
    sqlx::query("UPDATE sys_role SET is_deleted = 1, deleted_at = ?, update_at = ? WHERE id = ?")
        .bind(now)
        .bind(now)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(success("删除成功", ()))
}

/// 验证角色授权边界，在事务中全量替换所选角色的菜单授权。
pub async fn save_authorization(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    body: web::Json<Value>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    let actor = tokens.subject(&request)?;
    let mut input: SaveAuthorization = decode(body.into_inner(), AUTHORIZATION_ALIASES)?;
    normalize_ids(&mut input.menu_ids, "menuIds")?;
    let id = input.role_id.0;
    let mut tx = begin_write(&db, &request, actor, Some(id), ROLE_UPDATE).await?;
    validate_grant(&mut tx, actor, Some(id), None, &input.menu_ids).await?;
    replace_menus(&mut tx, id, &input.menu_ids).await?;
    tx.commit().await?;
    Ok(success("保存成功", ()))
}
