use chrono::Local;
use sqlx::{FromRow, MySql, MySqlConnection, QueryBuilder, mysql::MySqlRow};

use crate::api::pagination::{Page, Pagination};

pub const ID_CHUNK_SIZE: usize = 1000;

/// 将 ID 列表作为绑定参数写入 SQL 的 IN 条件。
pub fn push_ids<T: Into<i64> + Copy>(query: &mut QueryBuilder<MySql>, ids: &[T]) {
    query.push("(");
    let mut list = query.separated(", ");
    for id in ids {
        list.push_bind((*id).into());
    }
    query.push(")");
}

/// 分批标记业务记录为已删除，同时更新删除时间和修改时间。
pub async fn soft_delete(
    db: &mut MySqlConnection,
    table: &'static str,
    ids: &[i64],
) -> Result<u64, sqlx::Error> {
    let now = Local::now().naive_local();
    let mut affected = 0;
    for chunk in ids.chunks(ID_CHUNK_SIZE) {
        let mut query = QueryBuilder::<MySql>::new("UPDATE ");
        query
            .push(table)
            .push(" SET is_deleted = 1, deleted_at = ")
            .push_bind(now)
            .push(", update_at = ")
            .push_bind(now)
            .push(" WHERE is_deleted = 0 AND id IN ");
        push_ids(&mut query, chunk);
        affected += query.build().execute(&mut *db).await?.rows_affected();
    }
    Ok(affected)
}

/// 使用调用方固定的表列名和绑定 ID，分批删除关联记录。
pub async fn delete_rows(
    db: &mut MySqlConnection,
    table: &'static str,
    column: &'static str,
    ids: &[i64],
) -> Result<u64, sqlx::Error> {
    let mut affected = 0;
    for chunk in ids.chunks(ID_CHUNK_SIZE) {
        let mut query = QueryBuilder::<MySql>::new("DELETE FROM ");
        query.push(table).push(" WHERE ").push(column).push(" IN ");
        push_ids(&mut query, chunk);
        affected += query.build().execute(&mut *db).await?.rows_affected();
    }
    Ok(affected)
}

// Table and column names come from the calling feature's SQL constants.
/// 对固定业务表执行绑定参数的模糊筛选，返回分页数据和总数。
pub async fn filtered_page<T>(
    db: &mut MySqlConnection,
    page: Pagination,
    table: &'static str,
    columns: &'static str,
    field: &'static str,
    filter: Option<&String>,
) -> Result<Page<T>, sqlx::Error>
where
    T: for<'r> FromRow<'r, MySqlRow> + Send + Unpin,
{
    let source = |query: &mut QueryBuilder<MySql>| {
        query
            .push(" FROM ")
            .push(table)
            .push(" WHERE is_deleted = 0");
        if let Some(value) = filter.filter(|value| !value.is_empty()) {
            query
                .push(" AND ")
                .push(field)
                .push(" LIKE ")
                .push_bind(format!("%{value}%"));
        }
    };
    let mut count = QueryBuilder::<MySql>::new("SELECT CAST(COUNT(*) AS UNSIGNED)");
    source(&mut count);
    let total = count
        .build_query_scalar::<u64>()
        .fetch_one(&mut *db)
        .await?;
    let offset = page.offset();
    let rows = if offset < total {
        let mut query = QueryBuilder::<MySql>::new("SELECT ");
        query.push(columns);
        source(&mut query);
        query
            .push(" ORDER BY create_at DESC, id ASC LIMIT ")
            .push_bind(page.size)
            .push(" OFFSET ")
            .push_bind(offset);
        query.build_query_as::<T>().fetch_all(db).await?
    } else {
        Vec::new()
    };
    Ok(page.finish(rows, total))
}
