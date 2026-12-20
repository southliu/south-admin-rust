mod api;
mod articles;
mod audit;
mod auth;
mod config;
mod dashboard;
mod db;
mod menu;
mod middleware;
mod permissions;
mod roles;
mod users;

use std::{env, io, net::SocketAddr};

use actix_web::{App, HttpServer, middleware::from_fn, web};
use sqlx::mysql::MySqlPoolOptions;

use crate::middleware::{audit as audit_middleware, readonly};

/// 加载配置、连接数据库并执行迁移，随后启动带审计和只读拦截的服务。
#[actix_web::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::init();

    let config = config::Config::load()?;
    let address: SocketAddr = env::var("BIND_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8000".to_owned())
        .parse()?;
    let tokens = web::Data::new(auth::Tokens::new(&config.jwt)?);
    let read_only = web::Data::new(readonly::ReadOnly(config.readonly.is_enabled()));
    // 连接串在加载配置时已校验，这里解析不会失败。
    let options = config.database.connect_options()?;
    let pool = web::Data::new(
        MySqlPoolOptions::new()
            .max_connections(20)
            .connect_with(options)
            .await
            .map_err(|_| io::Error::other("数据库连接失败，请检查 config.yaml 和 MySQL 服务"))?,
    );

    sqlx::migrate!("./migrations")
        .run(pool.get_ref())
        .await
        .map_err(|_| {
            io::Error::other("数据库迁移失败，请检查 migrations 文件、执行记录和数据库权限")
        })?;

    let server = HttpServer::new(move || {
        App::new()
            .app_data(pool.clone())
            .app_data(tokens.clone())
            .app_data(read_only.clone())
            .wrap(from_fn(readonly::enforce))
            .wrap(from_fn(audit_middleware::record))
            .configure(api::configure)
    })
    .bind(address)?;

    println!("South Admin API listening on http://{address}");
    server.run().await?;
    Ok(())
}
