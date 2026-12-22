use std::collections::{HashMap, HashSet};

use actix_web::{HttpRequest, web};
use chrono::NaiveDateTime;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{FromRow, MySql, MySqlConnection, MySqlPool, QueryBuilder};

use crate::{
    api::{
        ApiError, ApiResponse,
        input::query_id,
        pagination::{Page, Pagination, integer_text, invalid_integer},
        serialize_datetime, success,
    },
    auth::{Tokens, active_user, authorized_user, permissions},
};

pub const MISSING: ApiError = ApiError::Business("菜单不存在");
const COLUMNS: &str = "m.id, m.label, m.label_en, m.icon, m.type, m.router, p.name AS rule,
                      m.`order`, m.state, m.parent_id, m.permission_id,
                      m.create_at AS created_at, m.update_at AS updated_at";
const SOURCE: &str =
    " FROM sys_menu m LEFT JOIN sys_permission p ON p.id = m.permission_id WHERE m.is_deleted = 0";

/// 构造菜单及关联权限的公共查询，排除软删除菜单。
fn menu_query() -> QueryBuilder<MySql> {
    let mut query = QueryBuilder::<MySql>::new("SELECT ");
    query.push(COLUMNS).push(SOURCE);
    query
}

#[derive(FromRow, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Menu {
    id: i32,
    label: String,
    label_en: String,
    icon: Option<String>,
    #[sqlx(rename = "type")]
    #[serde(rename = "type")]
    kind: i32,
    router: Option<String>,
    pub rule: Option<String>,
    order: i32,
    state: i32,
    parent_id: Option<i32>,
    pub permission_id: Option<i32>,
    #[serde(serialize_with = "serialize_datetime")]
    created_at: Option<NaiveDateTime>,
    #[serde(serialize_with = "serialize_datetime")]
    updated_at: Option<NaiveDateTime>,
}

impl Menu {
    /// 仅返回菜单写入接口约定的字段。
    pub fn write_response(self) -> Value {
        json!({"id": self.id, "label": self.label, "labelEn": self.label_en, "type": self.kind,
               "icon": self.icon, "router": self.router, "rule": self.rule, "order": self.order,
               "state": self.state, "parentId": self.parent_id})
    }
}

#[derive(Serialize)]
pub struct MenuNode {
    #[serde(flatten)]
    menu: Menu,
    title: String,
    #[serde(rename = "titleEn")]
    title_en: String,
    key: Option<String>,
    value: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    children: Vec<MenuNode>,
}

/// 按父子关系构建菜单树，保留目录及获授权子菜单的祖先。
fn build_tree(
    by_parent: &mut HashMap<Option<i32>, Vec<Menu>>,
    parent: Option<i32>,
    granted: Option<&HashSet<i32>>,
) -> Vec<MenuNode> {
    let mut tree = Vec::new();
    for menu in by_parent.remove(&parent).unwrap_or_default() {
        let children = build_tree(by_parent, Some(menu.id), granted);
        let allowed = granted.is_none_or(|ids| ids.contains(&menu.id));
        // Keep directories and parents of permitted children even without their own rule.
        if menu.kind == 1 || allowed || !children.is_empty() {
            tree.push(MenuNode {
                title: menu.label.clone(),
                title_en: menu.label_en.clone(),
                key: menu.router.clone(),
                value: menu.id.to_string(),
                menu,
                children,
            });
        }
    }
    tree
}

/// 按当前用户权限构建启用的导航菜单树，排除按钮菜单。
pub async fn list(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
) -> Result<web::Json<ApiResponse<Vec<MenuNode>>>, ApiError> {
    let user_id = tokens.subject(&request)?;
    let mut tx = db.begin().await?;
    active_user(&mut tx, &request, user_id).await?;
    let permissions = permissions(&mut tx, user_id).await?;
    if permissions.is_empty() {
        tx.commit().await?;
        return Ok(success("获取成功", Vec::new()));
    }

    let mut query = menu_query();
    query.push(" AND m.type <> 3 ORDER BY m.`order`, m.id");
    let menus = query.build_query_as::<Menu>().fetch_all(&mut *tx).await?;
    tx.commit().await?;

    let rules: HashSet<_> = permissions.iter().map(String::as_str).collect();
    let granted = menus
        .iter()
        .filter(|menu| {
            menu.rule
                .as_deref()
                .is_some_and(|rule| rules.contains(rule))
        })
        .map(|menu| menu.id)
        .collect::<HashSet<_>>();
    if granted.is_empty() {
        return Ok(success("获取成功", Vec::new()));
    }

    let mut by_parent: HashMap<_, Vec<_>> = HashMap::new();
    for menu in menus.into_iter().filter(|menu| menu.state == 1) {
        by_parent.entry(menu.parent_id).or_default().push(menu);
    }
    Ok(success(
        "获取成功",
        build_tree(&mut by_parent, None, Some(&granted)),
    ))
}

/// 查询指定未删除菜单及关联权限，不存在时返回业务错误。
pub async fn find(db: &mut MySqlConnection, id: i64) -> Result<Menu, ApiError> {
    let mut query = menu_query();
    query.push(" AND m.id = ").push_bind(id);
    query
        .build_query_as::<Menu>()
        .fetch_optional(db)
        .await?
        .ok_or(MISSING)
}

/// 校验访问权限，返回未删除的菜单详情。
pub async fn detail(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    query: web::Query<HashMap<String, String>>,
) -> Result<web::Json<ApiResponse<Menu>>, ApiError> {
    let mut tx = db.begin().await?;
    authorized_user(
        &mut tx,
        &tokens,
        &request,
        &[
            "/authority/menu/view",
            "/authority/menu/detail",
            "/authority/menu",
            "/authority/menu/update",
        ],
    )
    .await?;
    let menu = find(&mut tx, query_id(&query)?).await?;
    tx.commit().await?;
    Ok(success("获取成功", menu))
}

/// 筛选菜单并补齐祖先，返回完整匹配层级及分页元数据。
pub async fn page(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    query: web::Query<HashMap<String, String>>,
) -> Result<web::Json<ApiResponse<Page<MenuNode>>>, ApiError> {
    let mut tx = db.begin().await?;
    authorized_user(
        &mut tx,
        &tokens,
        &request,
        &[
            "/authority/menu/index",
            "/authority/menu",
            "/authority/menu/create",
            "/authority/menu/update",
            "/authority/role/create",
            "/authority/role/update",
        ],
    )
    .await?;
    let page = Pagination::parse(query.get("page"), query.get("pageSize"), 10)?;
    let state = query
        .get("state")
        .map(|value| integer_text(value).parse::<i64>())
        .transpose()
        .map_err(|_| ApiError::Validation(invalid_integer("state")))?;
    let mut matched = QueryBuilder::<MySql>::new("SELECT m.id");
    matched.push(SOURCE);
    for (key, column) in [
        ("label", "m.label"),
        ("labelEn", "m.label_en"),
        ("rule", "p.name"),
    ] {
        if let Some(value) = query.get(key).filter(|value| !value.is_empty()) {
            matched
                .push(" AND ")
                .push(column)
                .push(" LIKE ")
                .push_bind(format!("%{value}%"));
        }
    }
    if let Some(state) = state {
        matched.push(" AND m.state = ").push_bind(state);
    }
    let matched = matched
        .build_query_scalar::<i32>()
        .fetch_all(&mut *tx)
        .await?;
    let total = matched.len() as u64;
    if total == 0 {
        tx.commit().await?;
        return Ok(success("获取成功", page.finish(Vec::new(), total)));
    }

    let mut query = menu_query();
    query.push(" ORDER BY m.`order`, m.id");
    let menus = query.build_query_as::<Menu>().fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let parents: HashMap<_, _> = menus.iter().map(|menu| (menu.id, menu.parent_id)).collect();
    let mut included: HashSet<_> = matched.iter().copied().collect();
    for id in matched {
        let mut current = id;
        while let Some(Some(parent)) = parents.get(&current) {
            if !included.insert(*parent) {
                break;
            }
            current = *parent;
        }
    }
    let mut by_parent: HashMap<_, Vec<_>> = HashMap::new();
    for menu in menus.into_iter().filter(|menu| included.contains(&menu.id)) {
        by_parent.entry(menu.parent_id).or_default().push(menu);
    }
    // FastAPI returns the whole matching hierarchy while retaining pagination metadata.
    Ok(success(
        "获取成功",
        page.finish(build_tree(&mut by_parent, None, None), total),
    ))
}
