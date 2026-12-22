use actix_web::{HttpRequest, web};
use serde::Deserialize;
use serde_json::Value;
use sqlx::MySqlPool;

use crate::{
    api::{
        ApiError, ApiResponse,
        input::{batch_ids, decode, path_id},
        success,
    },
    auth::{Tokens, authorized_user},
    db::delete_rows,
};

use super::{
    redaction::{body_params, sanitize_url},
    storage::{Entry, insert},
};

const DELETE: &[&str] = &["/authority/log/delete"];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClientLog {
    method: Option<String>,
    url: Option<String>,
    params: Option<String>,
    user_agent: Option<String>,
    error: Option<String>,
    #[serde(default)]
    latency: i64,
}

/// 以当前用户身份记录客户端错误，强制服务端日志类型并脱敏参数。
pub async fn create(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    body: web::Json<Value>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    let mut tx = db.begin().await?;
    let user = authorized_user(&mut tx, &tokens, &request, &[]).await?;
    let input: ClientLog = decode(body.into_inner(), &[("userAgent", "user_agent")])?;
    insert(
        &mut *tx,
        Entry {
            username: Some(user.username),
            method: input.method.map(|method| method.chars().take(10).collect()),
            url: input
                .url
                .filter(|url| !url.is_empty())
                .map(|url| sanitize_url(&url)),
            params: input
                .params
                .and_then(|value| body_params(value.as_bytes(), false)),
            user_agent: input
                .user_agent
                .map(|value| value.chars().take(500).collect()),
            status: "error",
            error: input
                .error
                .filter(|error| !error.is_empty())
                .map(|_| "客户端错误".into()),
            kind: 3,
            latency: input.latency,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(success("创建成功", ()))
}

/// 校验操作权限，在事务中删除指定日志。
pub async fn delete(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    id: web::Path<String>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    let mut tx = db.begin().await?;
    authorized_user(&mut tx, &tokens, &request, DELETE).await?;
    if delete_rows(&mut tx, "sys_log", "id", &[path_id(&id, "log_id")?]).await? == 0 {
        return Err(ApiError::Business("日志不存在"));
    }
    tx.commit().await?;
    Ok(success("删除成功", ()))
}

/// 校验操作权限和批量 ID，在事务中删除所选日志。
pub async fn batch_delete(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
    body: web::Json<Value>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    let mut tx = db.begin().await?;
    authorized_user(&mut tx, &tokens, &request, DELETE).await?;
    let ids = batch_ids(body.into_inner(), "请选择要删除的日志")?;
    delete_rows(&mut tx, "sys_log", "id", &ids).await?;
    tx.commit().await?;
    Ok(success("批量删除成功", ()))
}
