mod history;
mod mutations;
pub(crate) mod redaction;
pub(crate) mod storage;

use actix_web::web;

/// 注册日志路由，保留现有路径和 HTTP 方法。
pub fn configure(config: &mut web::ServiceConfig) {
    config.service(
        web::scope("/log")
            .route("/page", web::get().to(history::page))
            .route("/create", web::post().to(mutations::create))
            .route("/batchDelete", web::post().to(mutations::batch_delete))
            .route("/{log_id}", web::delete().to(mutations::delete)),
    );
}
