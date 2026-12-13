mod api;
mod articles;
mod audit;
mod auth;
mod dashboard;
mod db;
mod menu;
mod middleware;
mod permissions;
mod roles;
mod users;

use std::{env, net::SocketAddr};

use actix_web::{App, HttpServer, middleware::from_fn, web};
use sqlx::mysql::MySqlPoolOptions;

use crate::middleware::{audit as audit_middleware, readonly};

#[actix_web::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    env_logger::init();

    let address: SocketAddr = env::var("BIND_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8000".to_owned())
        .parse()?;
    let tokens = web::Data::new(auth::Tokens::from_env()?);
    let read_only = web::Data::new(readonly::ReadOnly::from_env()?);
    let pool = web::Data::new(
        MySqlPoolOptions::new()
            .max_connections(20)
            .connect(&env::var("DATABASE_URL")?)
            .await?,
    );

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
