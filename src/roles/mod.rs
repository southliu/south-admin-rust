mod authorization;
mod mutations;
mod queries;

use actix_web::web;

const ROLE_UPDATE: &str = "/authority/role/update";
const ID_CHUNK_SIZE: usize = 1000;

/// 注册角色路由，保留现有路径和 HTTP 方法。
pub fn configure(config: &mut web::ServiceConfig) {
    config.service(
        web::scope("/role")
            .route("/list", web::get().to(queries::list))
            .route("/page", web::get().to(queries::page))
            .route("/detail", web::get().to(queries::detail))
            .route("/create", web::post().to(mutations::create))
            .route("/update/{role_id}", web::put().to(mutations::update))
            .service(
                web::resource("/authorize")
                    .route(web::get().to(authorization::get))
                    .route(web::post().to(mutations::save_authorization)),
            )
            .route("/{role_id}", web::delete().to(mutations::delete)),
    );
}

/// 将 ID 列表作为绑定参数写入 SQL 的 IN 条件。
fn push_ids<T: Into<i64> + Copy>(query: &mut sqlx::QueryBuilder<sqlx::MySql>, ids: &[T]) {
    query.push("(");
    let mut list = query.separated(", ");
    for id in ids {
        list.push_bind((*id).into());
    }
    query.push(")");
}
