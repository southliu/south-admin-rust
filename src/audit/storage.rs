use chrono::Local;
use sqlx::{Executor, MySql};

pub struct Entry {
    pub username: Option<String>,
    pub method: Option<String>,
    pub url: Option<String>,
    pub params: Option<String>,
    pub user_agent: Option<String>,
    pub status: &'static str,
    pub error: Option<String>,
    pub kind: i32,
    pub latency: i64,
}

/// 使用调用方连接或事务写入脱敏后的日志和服务端时间。
pub async fn insert<'e>(
    db: impl Executor<'e, Database = MySql>,
    entry: Entry,
) -> Result<(), sqlx::Error> {
    let now = Local::now().naive_local();
    sqlx::query(
        "INSERT INTO sys_log
            (username, method, url, params, user_agent, status, error, latency, type, create_at, update_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(entry.username)
    .bind(entry.method)
    .bind(entry.url)
    .bind(entry.params)
    .bind(entry.user_agent)
    .bind(entry.status)
    .bind(entry.error)
    .bind(entry.latency)
    .bind(entry.kind)
    .bind(now)
    .bind(now)
    .execute(db)
    .await?;
    Ok(())
}
