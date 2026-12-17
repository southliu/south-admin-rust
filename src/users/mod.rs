mod input;
mod mutations;
mod queries;

use actix_web::web;

use crate::auth;
pub use queries::{User, find_user, roles_for_users};

/// 注册用户路由，保留现有路径和 HTTP 方法。
pub fn configure(config: &mut web::ServiceConfig) {
    config.service(
        web::scope("/user")
            .route("/login", web::post().to(auth::login))
            .route("/forgetPassword", web::post().to(auth::forget_password))
            .route(
                "/logout",
                web::post().to(|| async { crate::api::success("退出登录成功", ()) }),
            )
            .route("/list", web::get().to(queries::list))
            .route(
                "/refreshPermissions",
                web::get().to(auth::refresh_permissions),
            )
            .route("/page", web::get().to(queries::page))
            .route("/detail", web::get().to(queries::detail))
            .route("/create", web::post().to(mutations::create))
            .route("/update/{user_id}", web::put().to(mutations::update))
            .route("/batchDelete", web::post().to(mutations::batch_delete))
            .route(
                "/updatePassword",
                web::post().to(mutations::update_password),
            )
            .route("/{user_id}", web::delete().to(mutations::delete)),
    );
}
