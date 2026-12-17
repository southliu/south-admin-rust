use std::env;

use actix_web::{
    Error, ResponseError,
    body::{BoxBody, MessageBody},
    dev::{ServiceRequest, ServiceResponse},
    http::Method,
    middleware::Next,
    web,
};

use crate::api::ApiError;

pub struct ReadOnly(pub bool);

impl ReadOnly {
    /// 读取并校验只读模式开关，未设置时默认关闭。
    pub fn from_env() -> Result<Self, Box<dyn std::error::Error>> {
        match env::var("READONLY_ENABLED") {
            Ok(value) => Ok(Self(value.trim().parse::<i64>()? == 1)),
            Err(env::VarError::NotPresent) => Ok(Self(false)),
            Err(error) => Err(error.into()),
        }
    }
}

/// 只读模式下允许查询及登录，拒绝其余写请求并返回业务错误。
pub async fn enforce(
    mode: web::Data<ReadOnly>,
    request: ServiceRequest,
    next: Next<impl MessageBody + 'static>,
) -> Result<ServiceResponse<BoxBody>, Error> {
    if mode.0
        && !matches!(
            *request.method(),
            Method::GET | Method::HEAD | Method::OPTIONS
        )
        && request.path() != "/system/user/login"
    {
        return Ok(request.into_response(ApiError::ReadOnly.error_response()));
    }

    Ok(next.call(request).await?.map_into_boxed_body())
}
