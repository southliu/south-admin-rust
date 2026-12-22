mod mutations;
mod queries;

use actix_web::web;

/// 注册菜单路由，保留现有路径和 HTTP 方法。
pub fn configure(config: &mut web::ServiceConfig) {
    config.service(
        web::scope("/menu")
            .route("/list", web::get().to(queries::list))
            .route("/page", web::get().to(queries::page))
            .route("/detail", web::get().to(queries::detail))
            .route("/create", web::post().to(mutations::create))
            .route("/update/{menu_id}", web::put().to(mutations::update))
            .route("/batchDelete", web::post().to(mutations::batch_delete))
            .route("/changeState", web::put().to(mutations::change_state))
            .route("/{menu_id}", web::delete().to(mutations::delete)),
    );
}
