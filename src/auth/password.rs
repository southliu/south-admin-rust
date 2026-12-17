use actix_web::web;

use crate::api::ApiError;

const MAX_PASSWORD_BYTES: usize = 72;

/// 在阻塞任务中校验 bcrypt 密码，拒绝超过 72 字节的输入。
pub async fn verify(password: String, hash: String) -> Result<bool, ApiError> {
    // Python bcrypt rejects passwords longer than 72 UTF-8 bytes.
    if password.len() > MAX_PASSWORD_BYTES {
        return Ok(false);
    }
    web::block(move || bcrypt::verify(password, &hash).unwrap_or(false))
        .await
        .map_err(|error| {
            log::error!("密码校验任务失败: {error}");
            ApiError::Internal
        })
}

/// 校验密码字节长度，并在阻塞任务中计算 bcrypt 哈希。
pub async fn hash(password: String) -> Result<String, ApiError> {
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(ApiError::Business("密码不能超过 72 字节"));
    }
    web::block(move || bcrypt::hash(password, bcrypt::DEFAULT_COST))
        .await
        .map_err(|error| {
            log::error!("密码哈希任务失败: {error}");
            ApiError::Internal
        })?
        .map_err(|error| {
            log::error!("密码哈希失败: {error}");
            ApiError::Internal
        })
}
