use actix_web::{
    Error, ResponseError,
    body::{BoxBody, MessageBody},
    dev::{ServiceRequest, ServiceResponse},
    http::Method,
    middleware::Next,
    web,
};

use crate::api::ApiError;

/// 只读模式开关，由 config.yaml 的 readonly.enabled 决定。
pub struct ReadOnly(pub bool);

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
