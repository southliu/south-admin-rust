use actix_web::{HttpRequest, web};
use serde_json::Value;
use sqlx::MySqlPool;

use crate::{
    api::{ApiError, ApiResponse, success},
    auth::{Tokens, authorized_user},
};

/// 校验登录身份，按现有接口契约返回数据总览占位列表。
pub async fn get(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
) -> Result<web::Json<ApiResponse<Vec<Value>>>, ApiError> {
    let mut connection = db.acquire().await?;
    authorized_user(&mut connection, &tokens, &request, &[]).await?;
    Ok(success("获取成功", Vec::new()))
}
