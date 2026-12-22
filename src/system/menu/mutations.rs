use std::collections::{HashMap, HashSet};

use actix_web::{HttpRequest, web};
use chrono::Local;
use serde::Deserialize;
use serde_json::Value;
use sqlx::{MySql, MySqlConnection, MySqlPool, QueryBuilder, Transaction};

use crate::{
    api::{
        ApiError, ApiResponse,
        input::{Integer, batch_ids, decode, max_chars, path_id},
        success,
    },
    auth::{Tokens, active_user, permissions, require_permission},
    db::{ID_CHUNK_SIZE, delete_rows, push_ids, soft_delete},
    system::permissions as permission_store,
    system::users::roles_for_users,
};

use super::queries::{MISSING, find};

const ALIASES: &[(&str, &str)] = &[("labelEn", "label_en"), ("parentId", "parent_id")];
const UPDATE: &str = "/authority/menu/update";
const DELETE: &str = "/authority/menu/delete";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fields {
    label: String,
    label_en: String,
    icon: Option<String>,
    router: Option<String>,
    rule: Option<String>,
    parent_id: Option<Integer>,
}

impl Fields {
    /// 菜单及关联权限沿用已有表的 VARCHAR 容量。
    fn validate(&self) -> Result<(), ApiError> {
        for (field, value, limit) in [
            ("label", Some(self.label.as_str()), 50),
            ("labelEn", Some(self.label_en.as_str()), 50),
            ("icon", self.icon.as_deref(), 100),
            ("router", self.router.as_deref(), 255),
            ("rule", self.rule.as_deref(), 100),
        ] {
            max_chars(field, value, limit)?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Create {
    #[serde(flatten)]
    fields: Fields,
    #[serde(rename = "type")]
    kind: Integer,
    #[serde(default = "zero")]
    order: Integer,
    #[serde(default = "enabled")]
    state: Integer,
    actions: Option<Vec<String>>,
}

/// 提供菜单排序字段的默认值零。
fn zero() -> Integer {
    Integer(0)
}
/// 提供菜单启用状态的默认值一。
fn enabled() -> Integer {
    Integer(1)
}

#[derive(Deserialize)]
struct Update {
    #[serde(flatten)]
    fields: Fields,
    #[serde(rename = "type")]
    kind: Option<Integer>,
    order: Option<Integer>,
    state: Option<Integer>,
}

#[derive(Deserialize)]
pub struct ChangeState {
    id: Integer,
    state: Integer,
}

struct MenuWrite {
    tx: Transaction<'static, MySql>,
    actor: i32,
    roles: Vec<i32>,
    parents: HashMap<i64, Option<i64>>,
}

/// 锁定用户、角色和菜单层级，在事务中验证当前操作权限。
async fn begin_write(
    db: &MySqlPool,
    tokens: &Tokens,
    request: &HttpRequest,
    permission: &str,
) -> Result<MenuWrite, ApiError> {
    let actor = tokens.subject(request)?;
    let mut tx = db.begin().await?;
    sqlx::query_scalar::<_, i32>("SELECT id FROM sys_user WHERE id = ? FOR UPDATE")
        .bind(actor)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError::Unauthenticated)?;
    let roles = sqlx::query_scalar::<_, i32>(
        "SELECT role_id FROM sys_user_role WHERE user_id = ? ORDER BY role_id FOR UPDATE",
    )
    .bind(actor)
    .fetch_all(&mut *tx)
    .await?;
    for chunk in roles.chunks(ID_CHUNK_SIZE) {
        let mut query = QueryBuilder::<MySql>::new("SELECT id FROM sys_role WHERE id IN ");
        push_ids(&mut query, chunk);
        query.push(" ORDER BY id FOR UPDATE");
        query
            .build_query_scalar::<i32>()
            .fetch_all(&mut *tx)
            .await?;
    }
    // Serialize menu edits so simultaneous reparenting cannot create a cycle.
    let parents = sqlx::query_as::<_, (i32, Option<i32>)>(
        "SELECT id, parent_id FROM sys_menu WHERE is_deleted = 0 ORDER BY id FOR UPDATE",
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|(id, parent)| (i64::from(id), parent.map(i64::from)))
    .collect();
    active_user(&mut tx, request, actor).await?;
    require_permission(&mut tx, actor, &[permission]).await?;
    Ok(MenuWrite {
        tx,
        actor,
        roles,
        parents,
    })
}

/// 检查父菜单存在，并拒绝自身引用和循环层级。
fn validate_parent(
    parents: &HashMap<i64, Option<i64>>,
    parent: Option<i64>,
    target: Option<i64>,
) -> Result<(), ApiError> {
    let Some(parent) = parent else { return Ok(()) };
    if !parents.contains_key(&parent) {
        return Err(ApiError::Business("父菜单不存在"));
    }
    let mut seen: HashSet<_> = target.into_iter().collect();
    let mut current = Some(parent);
    while let Some(id) = current {
        if !seen.insert(id) {
            return Err(ApiError::Business("菜单不能形成循环层级"));
        }
        current = parents.get(&id).copied().flatten();
    }
    Ok(())
}

/// 除管理员外，只允许分配操作者已经持有的权限规则。
async fn validate_rules(
    db: &mut MySqlConnection,
    actor: i32,
    rules: &[&str],
) -> Result<(), ApiError> {
    if rules.is_empty() {
        return Ok(());
    }
    let roles = roles_for_users(db, &[actor]).await?;
    if roles
        .get(&actor)
        .is_some_and(|roles| roles.iter().any(|role| role.name == "admin"))
    {
        return Ok(());
    }
    let granted = permissions(db, actor).await?;
    if rules
        .iter()
        .any(|rule| !granted.iter().any(|granted| granted.as_str() == *rule))
    {
        return Err(ApiError::Business("不能分配自己未持有的权限规则"));
    }
    Ok(())
}

/// 将支持的按钮动作映射为中英文菜单文案。
fn action_labels(action: &str) -> Option<(&'static str, &'static str)> {
    match action {
        "create" => Some(("新增", "Create")),
        "update" => Some(("修改", "Update")),
        "delete" => Some(("删除", "Delete")),
        "detail" => Some(("详情", "Detail")),
        "export" => Some(("导出权限", "Export")),
        "status" => Some(("状态权限", "Status")),
        _ => None,
    }
}

/// 新增菜单，并将其关联到操作者当前持有的角色。
async fn insert_menu(
    db: &mut MySqlConnection,
    fields: &Fields,
    kind: i32,
    order: i32,
    state: i32,
    permission_id: Option<i64>,
    roles: &[i32],
) -> Result<i64, ApiError> {
    let now = Local::now().naive_local();
    let result = sqlx::query("INSERT INTO sys_menu (label, label_en, type, icon, router, `order`, state, parent_id, permission_id, is_deleted, create_at, update_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?)")
        .bind(&fields.label).bind(&fields.label_en).bind(kind).bind(&fields.icon).bind(&fields.router)
        .bind(order).bind(state).bind(fields.parent_id.as_ref().map(|id| id.0)).bind(permission_id)
        .bind(now).bind(now).execute(&mut *db).await?;
    let id = i64::try_from(result.last_insert_id()).map_err(|_| ApiError::Internal)?;
    for chunk in roles.chunks(ID_CHUNK_SIZE) {
        let mut insert =
            QueryBuilder::<MySql>::new("INSERT INTO sys_role_menu (role_id, menu_id) ");
        insert.push_values(chunk, |mut row, role| {
            row.push_bind(*role).push_bind(id);
        });
        insert.build().execute(&mut *db).await?;
    }
    Ok(id)
}

/// 按规则复用、新建或重命名权限；清空规则时仅解除关联。
async fn set_permission(
    db: &mut MySqlConnection,
    fields: &Fields,
    current: Option<i32>,
    current_rule: Option<&str>,
) -> Result<Option<i64>, ApiError> {
    let Some(rule) = fields.rule.as_deref().filter(|rule| !rule.is_empty()) else {
        return Ok(None);
    };
    if let Some(id) = current {
        if current_rule != Some(rule) {
            sqlx::query("UPDATE sys_permission SET name = ?, update_at = ? WHERE id = ?")
                .bind(rule)
                .bind(Local::now().naive_local())
                .bind(id)
                .execute(db)
                .await
                .map_err(permission_store::name_error)?;
        }
        return Ok(Some(i64::from(id)));
    }
    Ok(Some(
        permission_store::get_or_create(db, rule, &fields.label).await?,
    ))
}

/// 校验操作权限，在事务中创建菜单并返回结果。
pub async fn create(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    body: web::Json<Value>,
) -> Result<web::Json<ApiResponse<Value>>, ApiError> {
    let input: Create = decode(body.into_inner(), ALIASES)?;
    let mut write = begin_write(&db, &tokens, &request, "/authority/menu/create").await?;
    input.fields.validate()?;
    let rule = input.fields.rule.as_deref().filter(|rule| !rule.is_empty());
    let mut actions = Vec::new();
    if let Some(rule) = rule {
        for action in input.actions.as_deref().unwrap_or_default() {
            if let Some((label, label_en)) = action_labels(action) {
                actions.push((label, label_en, format!("{rule}/{action}")));
            }
        }
    }
    let rules: Vec<_> = rule
        .into_iter()
        .chain(actions.iter().map(|(_, _, rule)| rule.as_str()))
        .collect();
    for rule in &rules {
        // 动作后缀也会存入 sys_permission.name，必须在任何菜单落库前验证。
        max_chars("actions", Some(rule), 100)?;
    }
    validate_rules(&mut write.tx, write.actor, &rules).await?;
    validate_parent(
        &write.parents,
        input.fields.parent_id.as_ref().map(|id| id.0),
        None,
    )?;

    let permission = set_permission(&mut write.tx, &input.fields, None, None).await?;
    let id = insert_menu(
        &mut write.tx,
        &input.fields,
        input.kind.i32("type")?,
        input.order.i32("order")?,
        input.state.i32("state")?,
        permission,
        &write.roles,
    )
    .await?;
    for (label, label_en, rule) in actions {
        let permission = permission_store::get_or_create(&mut write.tx, &rule, label).await?;
        let button = Fields {
            label: label.into(),
            label_en: label_en.into(),
            icon: None,
            router: Some(String::new()),
            rule: None,
            parent_id: Some(Integer(id)),
        };
        insert_menu(
            &mut write.tx,
            &button,
            3,
            0,
            1,
            Some(permission),
            &write.roles,
        )
        .await?;
    }
    let menu = find(&mut write.tx, id).await?.write_response();
    write.tx.commit().await?;
    Ok(success("创建成功", menu))
}

/// 校验操作权限，在事务中更新菜单并保留约定的空值语义。
pub async fn update(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    id: web::Path<String>,
    body: web::Json<Value>,
) -> Result<web::Json<ApiResponse<Value>>, ApiError> {
    let input: Update = decode(body.into_inner(), ALIASES)?;
    let mut write = begin_write(&db, &tokens, &request, UPDATE).await?;
    input.fields.validate()?;
    let id = path_id(&id, "menu_id")?;
    let menu = find(&mut write.tx, id).await?;
    let rules: Vec<_> = input
        .fields
        .rule
        .as_deref()
        .filter(|rule| !rule.is_empty())
        .into_iter()
        .collect();
    validate_rules(&mut write.tx, write.actor, &rules).await?;
    let parent = input.fields.parent_id.as_ref().map(|id| id.0);
    validate_parent(&write.parents, parent, Some(id))?;

    let permission = set_permission(
        &mut write.tx,
        &input.fields,
        menu.permission_id,
        menu.rule.as_deref(),
    )
    .await?;
    let fields = input.fields;
    sqlx::query("UPDATE sys_menu SET label = ?, label_en = ?, icon = ?, router = ?, parent_id = ?, permission_id = ?, type = COALESCE(?, type), `order` = COALESCE(?, `order`), state = COALESCE(?, state), update_at = ? WHERE id = ?")
        .bind(fields.label).bind(fields.label_en).bind(fields.icon).bind(fields.router).bind(parent).bind(permission)
        .bind(input.kind.map(|value| value.i32("type")).transpose()?)
        .bind(input.order.map(|value| value.i32("order")).transpose()?)
        .bind(input.state.map(|value| value.i32("state")).transpose()?)
        .bind(Local::now().naive_local()).bind(id).execute(&mut *write.tx).await?;
    let menu = find(&mut write.tx, id).await?.write_response();
    write.tx.commit().await?;
    Ok(success("更新成功", menu))
}

/// 删除角色菜单关联并软删除菜单，保留独立维护的权限记录。
async fn delete_menus(db: &mut MySqlConnection, ids: &[i64]) -> Result<(), ApiError> {
    delete_rows(db, "sys_role_menu", "menu_id", ids).await?;
    soft_delete(db, "sys_menu", ids).await?;
    Ok(())
}

/// 校验操作权限，在事务中删除指定菜单。
pub async fn delete(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    id: web::Path<String>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    let mut write = begin_write(&db, &tokens, &request, DELETE).await?;
    let id = path_id(&id, "menu_id")?;
    if !write.parents.contains_key(&id) {
        return Err(MISSING);
    }
    delete_menus(&mut write.tx, &[id]).await?;
    write.tx.commit().await?;
    Ok(success("删除成功", ()))
}

/// 校验操作权限和批量 ID，在事务中删除所选菜单。
pub async fn batch_delete(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    body: web::Json<Value>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    let mut write = begin_write(&db, &tokens, &request, DELETE).await?;
    let ids = batch_ids(body.into_inner(), "请选择要删除的菜单")?;
    delete_menus(&mut write.tx, &ids).await?;
    write.tx.commit().await?;
    Ok(success("批量删除成功", ()))
}

/// 校验操作权限和菜单存在性，在事务中修改菜单状态。
pub async fn change_state(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    body: web::Json<ChangeState>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    let mut write = begin_write(&db, &tokens, &request, UPDATE).await?;
    let input = body.into_inner();
    if !write.parents.contains_key(&input.id.0) {
        return Err(MISSING);
    }
    sqlx::query("UPDATE sys_menu SET state = ?, update_at = ? WHERE id = ?")
        .bind(input.state.i32("state")?)
        .bind(Local::now().naive_local())
        .bind(input.id.0)
        .execute(&mut *write.tx)
        .await?;
    write.tx.commit().await?;
    Ok(success("修改成功", ()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 验证菜单不能移动到自身或后代下，且父菜单必须存在。
    #[test]
    fn reparenting_rejects_self_and_descendants() {
        let parents = HashMap::from([(1, None), (2, Some(1)), (3, Some(2))]);
        assert!(matches!(
            validate_parent(&parents, Some(3), Some(1)),
            Err(ApiError::Business("菜单不能形成循环层级"))
        ));
        assert!(validate_parent(&parents, Some(2), Some(3)).is_ok());
        assert!(matches!(
            validate_parent(&parents, Some(9), None),
            Err(ApiError::Business("父菜单不存在"))
        ));
    }
}
