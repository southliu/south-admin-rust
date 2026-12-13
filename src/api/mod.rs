use std::fmt;

use actix_web::{HttpResponse, ResponseError, http::StatusCode, web};
use chrono::NaiveDateTime;
use serde::{Serialize, Serializer};
use serde_json::json;

use crate::{articles, audit, dashboard, menu, permissions, roles, users};

pub mod input;
pub mod pagination;

pub fn configure(config: &mut web::ServiceConfig) {
    config
        .app_data(web::JsonConfig::default().error_handler(|_, _| {
            ApiError::Validation("请求体必须是有效的 JSON，且字段类型正确".into()).into()
        }))
        .app_data(
            web::QueryConfig::default()
                .error_handler(|_, _| ApiError::Validation("查询参数格式无效".into()).into()),
        )
        .route(
            "/",
            web::get().to(|| async { web::Json(json!({"message": "Hello World"})) }),
        )
        .route("/dashboard", web::get().to(dashboard::get))
        .service(web::scope("/content").configure(articles::configure))
        .service(
            web::scope("/system")
                .configure(users::configure)
                .configure(roles::configure)
                .configure(menu::configure)
                .configure(permissions::configure)
                .configure(audit::configure),
        );
}

#[derive(Serialize)]
pub struct ApiResponse<T> {
    code: u16,
    message: &'static str,
    data: T,
}

pub fn success<T: Serialize>(message: &'static str, data: T) -> web::Json<ApiResponse<T>> {
    web::Json(ApiResponse {
        code: 200,
        message,
        data,
    })
}

pub fn serialize_datetime<S: Serializer>(
    date: &Option<NaiveDateTime>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    date.map(|date| date.format("%Y-%m-%d %H:%M:%S").to_string())
        .serialize(serializer)
}

#[derive(Debug)]
pub enum ApiError {
    Unauthenticated,
    Forbidden,
    ReadOnly,
    Business(&'static str),
    Validation(String),
    Internal,
}

#[derive(Clone, Copy)]
pub struct BusinessCode(pub u16);

impl ApiError {
    pub fn business_code(&self) -> u16 {
        match self {
            Self::Unauthenticated => 401,
            Self::Forbidden => 403,
            Self::Validation(_) => 422,
            _ => 500,
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unauthenticated => formatter.write_str("登录过期请重新登录"),
            Self::Forbidden => formatter.write_str("无权限访问"),
            Self::ReadOnly => formatter.write_str("系统处于只读模式，仅允许查询和登录操作"),
            Self::Business(message) => formatter.write_str(message),
            Self::Validation(message) => write!(formatter, "参数校验失败: {message}"),
            Self::Internal => formatter.write_str("网络异常，请稍后重试"),
        }
    }
}

impl ResponseError for ApiError {
    fn status_code(&self) -> StatusCode {
        match self {
            Self::Validation(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::OK,
        }
    }

    fn error_response(&self) -> HttpResponse {
        let code = self.business_code();
        let message = self.to_string();
        let data = match self {
            Self::Unauthenticated | Self::Forbidden | Self::ReadOnly => {
                json!({"code": code, "message": message, "data": ""})
            }
            _ => json!({"code": code, "message": message}),
        };
        let mut response = HttpResponse::build(self.status_code()).json(data);
        response.extensions_mut().insert(BusinessCode(code));
        response
    }
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        log::error!("数据库查询失败: {error}");
        Self::Internal
    }
}
