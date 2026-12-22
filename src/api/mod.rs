use std::fmt;

use actix_web::{HttpResponse, ResponseError, http::StatusCode, web};
use chrono::NaiveDateTime;
use serde::{Serialize, Serializer};
use serde_json::json;

use crate::{
    content::articles,
    dashboard,
    system::{audit, menu, permissions, roles, users},
};

pub mod input;
pub mod pagination;

/// 注册业务接口路由，保留现有路径和 HTTP 方法。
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

/// 按统一的 code、message、data 结构构造成功响应。
pub fn success<T: Serialize>(message: &'static str, data: T) -> web::Json<ApiResponse<T>> {
    web::Json(ApiResponse {
        code: 200,
        message,
        data,
    })
}

/// 将可空时间序列化为约定的日期时间字符串或 null。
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
    /// 将错误类别映射为客户端和请求审计使用的业务码。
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
    /// 生成可对外展示的错误文案，不暴露内部异常细节。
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
    /// 按接口契约映射 HTTP 状态，认证和权限错误保持 HTTP 200。
    fn status_code(&self) -> StatusCode {
        match self {
            Self::Validation(_) => StatusCode::UNPROCESSABLE_ENTITY,
            Self::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::OK,
        }
    }

    /// 生成统一错误响应，并将业务码附加到响应供审计读取。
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
    /// 记录数据库异常并转换为对外隐藏内部细节的服务错误。
    fn from(error: sqlx::Error) -> Self {
        log::error!("数据库查询失败: {error}");
        Self::Internal
    }
}
