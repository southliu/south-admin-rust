use std::{cell::RefCell, rc::Rc, time::Instant};

use actix_web::{
    Error, HttpMessage, HttpRequest,
    body::MessageBody,
    dev::{Payload, ServiceRequest, ServiceResponse},
    http::{Method, header},
    middleware::Next,
    web,
};
use futures_util::StreamExt;
use sqlx::MySqlPool;

use crate::{
    api::{ApiError, BusinessCode},
    system::audit::{
        redaction::{MAX_AUDIT_BYTES, body_params, query_params, sanitize_url},
        storage::{self, Entry},
    },
};

#[derive(Default)]
struct Capture {
    username: Option<String>,
    body: Vec<u8>,
    oversized: bool,
}

impl Capture {
    /// 累计处理器读取的请求体，超过审计上限后丢弃缓存内容。
    fn push(&mut self, chunk: &[u8]) {
        if self.oversized {
            return;
        }
        if chunk.len() > MAX_AUDIT_BYTES - self.body.len() {
            self.oversized = true;
            self.body.clear();
        } else {
            self.body.extend_from_slice(chunk);
        }
    }
}

/// 将已验证的用户名加入本次请求的审计上下文。
pub fn record_username(request: &HttpRequest, username: &str) {
    if let Some(capture) = request.extensions().get::<Rc<RefCell<Capture>>>() {
        capture.borrow_mut().username = Some(username.to_owned());
    }
}

/// 包裹只读拦截与业务处理，脱敏并记录 HTTP 状态及业务码。
pub async fn record(
    db: web::Data<MySqlPool>,
    mut request: ServiceRequest,
    next: Next<impl MessageBody>,
) -> Result<ServiceResponse<impl MessageBody>, Error> {
    if matches!(
        request.path(),
        "/docs" | "/redoc" | "/openapi.json" | "/favicon.ico"
    ) {
        return next.call(request).await;
    }

    let started = Instant::now();
    let method: String = request.method().as_str().chars().take(10).collect();
    let url = {
        let connection = request.connection_info();
        sanitize_url(&format!(
            "{}://{}{}",
            connection.scheme(),
            connection.host(),
            request.path()
        ))
    };
    let user_agent = request
        .headers()
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .chars()
        .take(500)
        .collect();
    let is_get = request.method() == Method::GET;
    let query = is_get.then(|| query_params(request.query_string()));
    let capture = Rc::new(RefCell::new(Capture::default()));
    request.extensions_mut().insert(Rc::clone(&capture));
    if !is_get {
        let observed = Rc::clone(&capture);
        // Observe the chunks consumed by the handler without reading ahead of the read-only gate.
        let payload = request.take_payload().map(move |chunk| {
            if let Ok(bytes) = &chunk {
                observed.borrow_mut().push(bytes);
            }
            chunk
        });
        request.set_payload(Payload::Stream {
            payload: Box::pin(payload),
        });
    }

    let mut result = next.call(request).await;
    let code = match &result {
        Ok(response) => response
            .response()
            .extensions()
            .get::<BusinessCode>()
            .map_or(response.status().as_u16(), |code| code.0),
        Err(error) => error.as_error::<ApiError>().map_or_else(
            || error.as_response_error().status_code().as_u16(),
            ApiError::business_code,
        ),
    };
    let entry = {
        let mut capture = capture.borrow_mut();
        let params = if is_get {
            query
        } else {
            body_params(&capture.body, capture.oversized)
        };
        let success = result.is_ok() && code < 400;
        Entry {
            username: capture.username.take(),
            method: Some(method),
            url: Some(url),
            params,
            user_agent: Some(user_agent),
            status: if success { "success" } else { "error" },
            error: (!success).then(|| format!("请求失败（{code}）")),
            kind: i32::from(success),
            latency: i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX),
        }
    };
    let app_duration = started.elapsed();
    let audit_started = Instant::now();
    if let Err(error) = storage::insert(db.get_ref(), entry).await {
        let code = error.as_database_error().and_then(|error| error.code());
        log::warn!(
            "操作日志写入失败（{}）",
            code.as_deref().unwrap_or("数据库不可用")
        );
    }
    let audit_duration = audit_started.elapsed();
    let total_duration = started.elapsed();
    // 保留 sys_log.latency 的原有业务耗时语义，另行暴露包含同步落库的服务端总耗时。
    let timing = format!(
        "app;dur={:.3}, audit;dur={:.3}, total;dur={:.3}",
        app_duration.as_secs_f64() * 1000.0,
        audit_duration.as_secs_f64() * 1000.0,
        total_duration.as_secs_f64() * 1000.0,
    );
    if let Ok(response) = &mut result {
        response.headers_mut().append(
            header::HeaderName::from_static("server-timing"),
            header::HeaderValue::from_str(&timing).expect("timing contains only numbers and ASCII"),
        );
    }
    log::debug!("请求处理完成: {timing}, business_code={code}");
    result
}
