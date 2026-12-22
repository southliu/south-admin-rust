use std::collections::{BTreeSet, HashMap, HashSet};

use actix_web::{HttpRequest, web};
use serde::Serialize;
use sqlx::{FromRow, MySql, MySqlConnection, MySqlPool, QueryBuilder};

use crate::{
    api::{ApiError, ApiResponse, input::Integer, success},
    auth::{Tokens, active_user, is_admin, require_permission},
};

use super::{ID_CHUNK_SIZE, ROLE_UPDATE, push_ids};

#[derive(FromRow)]
struct Menu {
    id: i32,
    parent_id: Option<i32>,
    label: String,
    icon: Option<String>,
    #[sqlx(rename = "type")]
    kind: i32,
}

#[derive(Serialize)]
struct Node {
    title: String,
    value: String,
    key: String,
    #[serde(rename = "type")]
    kind: i32,
    icon: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    children: Vec<Node>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Authorization {
    tree_data: Vec<Node>,
    default_checked_keys: Vec<String>,
}

/// 解析并去重逗号分隔的角色 ID，仅接受 MySQL INT 范围内的正整数。
fn parse_role_ids(value: &str) -> Result<Vec<i32>, ApiError> {
    let mut ids = BTreeSet::new();
    for part in value.split(',').map(str::trim) {
        if part.len() > 10 || !part.bytes().all(|digit| digit.is_ascii_digit()) {
            return Err(ApiError::Business("角色 ID 格式无效"));
        }
        let id = part
            .parse::<i32>()
            .ok()
            .filter(|id| *id > 0)
            .ok_or(ApiError::Business("角色 ID 格式无效"))?;
        ids.insert(id);
    }
    Ok(ids.into_iter().collect())
}

/// 查询指定角色的菜单授权，非管理员只能读取自己持有的角色。
async fn requested_grants(
    db: &mut MySqlConnection,
    role_ids: &[i32],
    actor: i32,
    admin: bool,
) -> Result<BTreeSet<i32>, ApiError> {
    let mut granted = BTreeSet::new();
    for chunk in role_ids.chunks(ID_CHUNK_SIZE) {
        let mut query = QueryBuilder::<MySql>::new(
            "SELECT r.id, m.id FROM sys_role r
             LEFT JOIN sys_role_menu rm ON rm.role_id = r.id
             LEFT JOIN sys_menu m ON m.id = rm.menu_id AND m.is_deleted = 0
             WHERE r.is_deleted = 0 AND r.id IN ",
        );
        push_ids(&mut query, chunk);
        if !admin {
            query.push(" AND EXISTS (SELECT 1 FROM sys_user_role ur WHERE ur.role_id = r.id AND ur.user_id = ")
                .push_bind(actor).push(")");
        }
        let mut found = HashSet::new();
        for (id, menu_id) in query
            .build_query_as::<(i32, Option<i32>)>()
            .fetch_all(&mut *db)
            .await?
        {
            found.insert(id);
            granted.extend(menu_id);
        }
        if found.len() != chunk.len() {
            return Err(ApiError::Business("角色不存在或没有访问权限"));
        }
    }
    Ok(granted)
}

/// 构建授权选择树，隐藏不可见叶子并保留可见节点的祖先。
fn build_tree(
    by_parent: &mut HashMap<Option<i32>, Vec<Menu>>,
    parent: Option<i32>,
    visible: Option<&BTreeSet<i32>>,
) -> Vec<Node> {
    let mut tree = Vec::new();
    for menu in by_parent.remove(&parent).unwrap_or_default() {
        let children = build_tree(by_parent, Some(menu.id), visible);
        if visible.is_some_and(|ids| !ids.contains(&menu.id)) && children.is_empty() {
            continue;
        }
        let key = menu.id.to_string();
        tree.push(Node {
            title: menu.label,
            value: key.clone(),
            key,
            kind: menu.kind,
            icon: menu.icon,
            children,
        });
    }
    tree
}

/// 校验角色访问资格，返回可选菜单树及当前授权勾选项。
pub async fn get(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    query: web::Query<HashMap<String, String>>,
) -> Result<web::Json<ApiResponse<Authorization>>, ApiError> {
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
            ROLE_UPDATE,
            "/authority/role/create",
        ],
    )
    .await?;

    let role_ids = query
        .get("roleId")
        .ok_or_else(|| ApiError::Validation("query.roleId: Field required".into()))?;
    let role_ids = parse_role_ids(role_ids)?;
    let admin = is_admin(&mut tx, actor).await?;
    let granted = requested_grants(&mut tx, &role_ids, actor, admin).await?;
    let menus = if admin || !granted.is_empty() {
        sqlx::query_as::<_, Menu>(
            "SELECT id, parent_id, label, icon, type FROM sys_menu
             WHERE is_deleted = 0 ORDER BY `order`, id",
        )
        .fetch_all(&mut *tx)
        .await?
    } else {
        Vec::new()
    };
    tx.commit().await?;

    let mut by_parent: HashMap<_, Vec<_>> = HashMap::new();
    for menu in menus {
        by_parent.entry(menu.parent_id).or_default().push(menu);
    }
    let tree_data = build_tree(&mut by_parent, None, (!admin).then_some(&granted));
    let default_checked_keys = granted.into_iter().map(|id| id.to_string()).collect();
    Ok(success(
        "获取成功",
        Authorization {
            tree_data,
            default_checked_keys,
        },
    ))
}

/// 限制非管理员授予的菜单范围，拒绝操作者未持有的权限。
pub async fn require_owned_menus(
    db: &mut MySqlConnection,
    actor: i32,
    requested: &[Integer],
) -> Result<(), ApiError> {
    if requested.is_empty() {
        return Ok(());
    }
    let owned: HashSet<_> = sqlx::query_scalar::<_, i32>(
        "SELECT DISTINCT rm.menu_id FROM sys_user_role ur
         JOIN sys_role r ON r.id = ur.role_id AND r.is_deleted = 0
         JOIN sys_role_menu rm ON rm.role_id = r.id
         JOIN sys_menu m ON m.id = rm.menu_id AND m.is_deleted = 0
         WHERE ur.user_id = ?",
    )
    .bind(actor)
    .fetch_all(db)
    .await?
    .into_iter()
    .map(i64::from)
    .collect();
    if requested.iter().any(|id| !owned.contains(&id.0)) {
        return Err(ApiError::Business("不能授予自己未持有的菜单权限"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 验证角色 ID 查询拒绝空值、符号和溢出值，并按数值去重。
    #[test]
    fn role_id_query_only_accepts_positive_mysql_ids() {
        assert_eq!(parse_role_ids("2, 01,2").unwrap(), [1, 2]);
        for invalid in [
            "",
            "1,,2",
            "-1",
            "+1",
            "零",
            "0",
            "2147483648",
            "00000000001",
        ] {
            assert!(parse_role_ids(invalid).is_err(), "{invalid}");
        }
    }
}
