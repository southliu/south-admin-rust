use std::{
    panic::AssertUnwindSafe,
    str::FromStr,
    sync::atomic::{AtomicU64, Ordering},
    time::SystemTime,
};

use actix_web::{App, http::Method, middleware::from_fn, test as http_test, web};
use futures_util::FutureExt;
use serde_json::{Value, json};
use sqlx::{
    MySqlPool,
    mysql::{MySqlConnectOptions, MySqlPoolOptions},
};

use crate::{
    api,
    auth::Tokens,
    config::Jwt,
    middleware::{audit, readonly::ReadOnly},
};

struct Database {
    admin: MySqlPool,
    pool: MySqlPool,
    name: String,
}

static NEXT_DATABASE: AtomicU64 = AtomicU64::new(0);

impl Database {
    /// 仅从显式指定的测试库连接创建独立数据库，不读应用的 config.yaml。
    async fn create() -> Self {
        let url =
            std::env::var("TEST_DATABASE_URL").expect("provide TEST_DATABASE_URL ending in _test");
        let options = MySqlConnectOptions::from_str(&url).expect("valid test database URL");
        assert!(
            options
                .get_database()
                .is_some_and(|name| name.ends_with("_test")),
            "test database name must end in _test"
        );
        let admin = MySqlPoolOptions::new()
            .max_connections(2)
            .connect_with(options.clone())
            .await
            .unwrap();
        let suffix = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        // 时钟精度不能保证并发唯一；进程号和原子序号避免并行测试争用同一库。
        let sequence = NEXT_DATABASE.fetch_add(1, Ordering::Relaxed);
        let name = format!("south_test_{}_{suffix:x}_{sequence:x}", std::process::id());
        sqlx::QueryBuilder::new("CREATE DATABASE `")
            .push(&name)
            .push("` CHARACTER SET utf8mb4")
            .build()
            .execute(&admin)
            .await
            .unwrap();
        let pool = MySqlPoolOptions::new()
            .max_connections(8)
            .connect_with(options.database(&name))
            .await
            .unwrap();
        sqlx::raw_sql(include_str!("schema.sql"))
            .execute(&pool)
            .await
            .unwrap();
        let password = bcrypt::hash("fixture-password", 4).unwrap();
        sqlx::query("INSERT INTO sys_user (id, username, password) VALUES (1, 'admin', ?), (2, 'reader', ?)")
            .bind(&password).bind(&password).execute(&pool).await.unwrap();
        sqlx::raw_sql("INSERT INTO sys_role (id, name) VALUES (1, 'admin'), (2, 'reader'); INSERT INTO sys_user_role VALUES (1, 1), (2, 2);")
            .execute(&pool).await.unwrap();
        Self { admin, pool, name }
    }

    /// 关闭所有连接并删除本测试创建的数据库，包括断言失败后的数据。
    async fn cleanup(self) {
        self.pool.close().await;
        sqlx::QueryBuilder::new("DROP DATABASE `")
            .push(&self.name)
            .push("`")
            .build()
            .execute(&self.admin)
            .await
            .unwrap();
        self.admin.close().await;
    }
}

/// 使用真实路由和 MySQL 验证字段边界、角色关联、业务码及审计计时。
#[actix_web::test]
#[ignore = "requires TEST_DATABASE_URL pointing to an isolated MySQL test database"]
async fn http_contracts() {
    let db = Database::create().await;
    let result = AssertUnwindSafe(async {
        let tokens = Tokens::new(&Jwt { secret_key: "integration-test-secret-with-at-least-32-bytes".into(), ..Jwt::default() }).unwrap();
        let app = http_test::init_service(App::new()
            .app_data(web::Data::new(db.pool.clone()))
            .app_data(web::Data::new(tokens))
            .app_data(web::Data::new(ReadOnly(false)))
            .wrap(from_fn(crate::middleware::readonly::enforce))
            .wrap(from_fn(audit::record))
            .configure(api::configure)).await;

        macro_rules! request {
            ($method:expr, $uri:expr, $token:expr, $body:expr, $status:expr, $code:expr) => {{
                let req = http_test::TestRequest::default().method($method).uri($uri)
                    .insert_header(("Authorization", format!("Bearer {}", $token)))
                    .set_json($body).to_request();
                let response = http_test::call_service(&app, req).await;
                assert_eq!(response.status().as_u16(), $status, "{}", $uri);
                let body: Value = http_test::read_body_json(response).await;
                assert_eq!(body["code"], $code, "{}: {}", $uri, body);
                body
            }};
        }
        let login = request!(Method::POST, "/system/user/login", "", json!({"username":"admin", "password":"fixture-password"}), 200, 200);
        let token = login["data"]["token"].as_str().unwrap();
        request!(Method::GET, "/system/log/page", "", json!({}), 200, 401);
        let reader = request!(Method::POST, "/system/user/login", "", json!({"username":"reader", "password":"fixture-password"}), 200, 200);
        let reader = reader["data"]["token"].as_str().unwrap();
        request!(Method::GET, "/system/log/page", reader, json!({}), 200, 403);
        sqlx::raw_sql("INSERT INTO sys_permission (id, name) VALUES (10, '/system/log/index'); INSERT INTO sys_menu (id, label, label_en, type, permission_id) VALUES (10, '日志', 'Logs', 2, 10); INSERT INTO sys_role_menu VALUES (2, 10)")
            .execute(&db.pool).await.unwrap();
        request!(Method::GET, "/system/log/page", reader, json!({}), 200, 200);
        sqlx::query("UPDATE sys_permission SET is_deleted = 1 WHERE id = 10").execute(&db.pool).await.unwrap();
        request!(Method::GET, "/system/log/page", reader, json!({}), 200, 403);

        // 这些输入超过已有表的 VARCHAR/TEXT 容量，应在 SQL 写入前统一返回 422。
        for (uri, body) in [
            ("/content/article/create", json!({"title": "中".repeat(201)})),
            ("/content/article/create", json!({"title":"ok", "author":"中".repeat(101)})),
            ("/content/article/create", json!({"title":"ok", "content":"中".repeat(21846)})),
            ("/system/permission/create", json!({"name":"x".repeat(101)})),
            ("/system/permission/create", json!({"name":"valid", "description":"中".repeat(21846)})),
            ("/system/menu/create", json!({"label":"中".repeat(51), "labelEn":"ok", "type":2})),
            ("/system/menu/create", json!({"label":"ok", "label_en":"ok", "type":2, "rule":"x".repeat(96), "actions":["create"]})),
        ] {
            request!(Method::POST, uri, token, body, 422, 422);
        }
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sys_article").fetch_one(&db.pool).await.unwrap(), 0);

        let article = request!(Method::POST, "/content/article/create", token,
            json!({"title":"中".repeat(200), "author":"中".repeat(100), "content":"中".repeat(21845), "demo":{"a":null}}), 200, 200);
        let article_id = article["data"]["id"].as_i64().unwrap();
        let detail = request!(Method::GET, &format!("/content/article/detail?id={article_id}"), token, json!({}), 200, 200);
        assert_eq!(detail["data"]["demo"], json!({"a":null}));
        request!(Method::PUT, &format!("/content/article/update/{article_id}"), token, json!({"title":"x".repeat(201)}), 422, 422);
        request!(Method::PUT, &format!("/content/article/update/{article_id}"), token, json!({"title":"updated", "author":"", "content":"", "demo":null}), 200, 200);
        let detail = request!(Method::GET, &format!("/content/article/detail?id={article_id}"), token, json!({}), 200, 200);
        for field in ["author", "content", "demo"] { assert!(detail["data"][field].is_null(), "{field}"); }

        let permission = request!(Method::POST, "/system/permission/create", token,
            json!({"name":"x".repeat(100), "description":"中".repeat(21845)}), 200, 200);
        let permission_id = permission["data"]["id"].as_i64().unwrap();
        request!(Method::PUT, &format!("/system/permission/update/{permission_id}"), token, json!({"name":"x".repeat(101)}), 422, 422);

        let user = request!(Method::POST, "/system/user/create", token,
            json!({"username":"created", "password":"old-password", "role_ids":[2,"2"]}), 200, 200);
        let user_id = user["data"]["id"].as_i64().unwrap();
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sys_user_role WHERE user_id = ?").bind(user_id).fetch_one(&db.pool).await.unwrap(), 1);
        request!(Method::PUT, &format!("/system/user/update/{user_id}"), token,
            json!({"username":"should-rollback", "roleIds":[999999]}), 422, 422);
        let user = request!(Method::GET, &format!("/system/user/detail?id={user_id}"), token, json!({}), 200, 200);
        assert_eq!(user["data"]["username"], "created");
        request!(Method::PUT, &format!("/system/user/update/{user_id}"), token,
            json!({"username":"created", "roleIds":null, "role_ids":[1]}), 200, 200);
        let roles: Vec<i32> = sqlx::query_scalar("SELECT role_id FROM sys_user_role WHERE user_id = ?").bind(user_id).fetch_all(&db.pool).await.unwrap();
        assert_eq!(roles, [2]);
        request!(Method::PUT, &format!("/system/user/update/{user_id}"), token,
            json!({"username":"created", "roleIds":[], "password":"admin-updated-password"}), 200, 200);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sys_user_role WHERE user_id = ?").bind(user_id).fetch_one(&db.pool).await.unwrap(), 0);
        request!(Method::POST, "/system/user/login", "", json!({"username":"created", "password":"admin-updated-password"}), 200, 200);
        request!(Method::PUT, &format!("/system/user/update/{user_id}"), token,
            json!({"username":"created", "roleIds":["2",2], "password":"old-password"}), 200, 200);
        request!(Method::POST, "/system/user/batchDelete", token, json!({"ids":vec![user_id;10001]}), 422, 422);

        let menu = request!(Method::POST, "/system/menu/create", token, json!({"label":"fixture", "label_en":"Fixture", "type":"2", "rule":"/fixture"}), 200, 200);
        let menu_id = menu["data"]["id"].as_i64().unwrap();
        let role = request!(Method::POST, "/system/role/create", token, json!({"name":"created-role", "authorize":[menu_id,menu_id]}), 200, 200);
        let role_id = role["data"]["id"].as_i64().unwrap();
        request!(Method::POST, "/system/role/authorize", token, json!({"roleId":role_id, "menuIds":[menu_id,menu_id]}), 200, 200);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sys_role_menu WHERE role_id = ?").bind(role_id).fetch_one(&db.pool).await.unwrap(), 1);
        request!(Method::POST, "/system/role/authorize", token, json!({"roleId":role_id, "menuIds":[999999]}), 422, 422);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sys_role_menu WHERE role_id = ?").bind(role_id).fetch_one(&db.pool).await.unwrap(), 1);

        sqlx::raw_sql("INSERT INTO sys_log (id, username, type, create_at) VALUES (50001, 'log-fixture', 0, '2026-01-02'), (50002, 'log-fixture', 1, '2026-01-02'), (50003, 'log-fixture', 0, '2026-01-01')")
            .execute(&db.pool).await.unwrap();
        let page = request!(Method::GET, "/system/log/page?username=log-fixture&page=2&pageSize=1&type=-1", token, json!({}), 200, 200);
        assert_eq!(page["data"]["items"][0]["id"], 50001);
        assert_eq!(page["data"]["total"], 3);
        assert_eq!(page["data"]["totalPages"], 3);
        let page = request!(Method::GET, "/system/log/page?username=log-fixture&type=0", token, json!({}), 200, 200);
        assert_eq!(page["data"]["items"][0]["id"], 50001);
        assert_eq!(page["data"]["items"][1]["id"], 50003);
        request!(Method::GET, "/system/log/page?page=0&pageSize=201", token, json!({}), 422, 422);

        let req = http_test::TestRequest::get().uri("/system/log/page?page=1&pageSize=20&type=-1")
            .insert_header(("Authorization", format!("Bearer {token}"))).to_request();
        let response = http_test::call_service(&app, req).await;
        let timing = response.headers().get("server-timing").expect("server timing is present").to_str().unwrap();
        for metric in ["app;dur=", "audit;dur=", "total;dur="] { assert!(timing.contains(metric), "{timing}"); }
        let logs: Value = http_test::read_body_json(response).await;
        assert_eq!(logs["code"], 200);
        for field in ["items", "page", "pageSize", "total", "totalPages"] { assert!(logs["data"].get(field).is_some(), "{field}"); }

        let login = request!(Method::POST, "/system/user/login", "", json!({"username":"created", "password":"old-password"}), 200, 200);
        let created_token = login["data"]["token"].as_str().unwrap();
        request!(Method::POST, "/system/user/updatePassword", created_token,
            json!({"old_password":"old-password", "new_password":"new-password", "confirm_password":"new-password"}), 200, 200);
        request!(Method::POST, "/system/user/login", "", json!({"username":"created", "password":"old-password"}), 200, 500);
        request!(Method::POST, "/system/user/login", "", json!({"username":"created", "password":"new-password"}), 200, 200);
        sqlx::query("UPDATE sys_user SET status = 0 WHERE id = ?").bind(user_id).execute(&db.pool).await.unwrap();
        request!(Method::GET, "/system/user/refreshPermissions", created_token, json!({}), 200, 401);
        let leaked: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sys_log WHERE params LIKE '%fixture-password%' OR params LIKE '%new-password%'").fetch_one(&db.pool).await.unwrap();
        assert_eq!(leaked, 0);
    }).catch_unwind().await;
    db.cleanup().await;
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}

/// 用真实慢写入区分业务、审计与总耗时，避免再次将审计等待隐藏在接口耗时之外。
#[actix_web::test]
#[ignore = "requires TEST_DATABASE_URL pointing to an isolated MySQL test database"]
async fn audit_timing_includes_database_wait() {
    let db = Database::create().await;
    let result = AssertUnwindSafe(async {
        sqlx::raw_sql("CREATE TRIGGER slow_audit BEFORE INSERT ON sys_log FOR EACH ROW DO SLEEP(0.2)")
            .execute(&db.pool).await.unwrap();
        let app = http_test::init_service(App::new().app_data(web::Data::new(db.pool.clone()))
            .wrap(from_fn(audit::record)).route("/", web::get().to(|| async { api::success("ok", ()) }))).await;
        let response = http_test::call_service(&app, http_test::TestRequest::get().uri("/").to_request()).await;
        assert_eq!(response.status().as_u16(), 200);
        let timing = response.headers().get("server-timing").expect("timing header").to_str().unwrap();
        let metrics: std::collections::HashMap<_, _> = timing.split(", ").map(|metric| {
            let (name, value) = metric.split_once(";dur=").unwrap();
            (name, value.parse::<f64>().unwrap())
        }).collect();
        assert!(metrics["audit"] >= 180.0, "{timing}");
        assert!(metrics["total"] >= metrics["app"] + metrics["audit"] - 0.1, "{timing}");
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sys_log").fetch_one(&db.pool).await.unwrap(), 1);
        // 审计失败沿用原来的业务返回行为，计时仍能显示失败写入的耗时。
        sqlx::raw_sql("DROP TRIGGER slow_audit; CREATE TRIGGER reject_audit BEFORE INSERT ON sys_log FOR EACH ROW SIGNAL SQLSTATE '45000' SET MESSAGE_TEXT = 'fixture failure'")
            .execute(&db.pool).await.unwrap();
        let response = http_test::call_service(&app, http_test::TestRequest::get().uri("/").to_request()).await;
        assert!(response.headers().contains_key("server-timing"));
        let body: Value = http_test::read_body_json(response).await;
        assert_eq!(body["code"], 200);
    }).catch_unwind().await;
    db.cleanup().await;
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}

/// 迁移应识别已有覆盖索引，并允许在已有库及 SQLx 重启流程中重复执行。
#[actix_web::test]
#[ignore = "requires TEST_DATABASE_URL pointing to an isolated MySQL test database"]
async fn log_indexes_are_repeatable() {
    let db = Database::create().await;
    let result = AssertUnwindSafe(async {
        sqlx::query("CREATE INDEX existing_log_time ON sys_log (create_at, id, username)")
            .execute(&db.pool).await.unwrap();
        let migrations = sqlx::migrate!("./migrations");
        migrations.run(&db.pool).await.unwrap();
        sqlx::raw_sql(include_str!("../../migrations/202612220001_add_log_page_indexes.sql"))
            .execute(&db.pool).await.unwrap();
        migrations.run(&db.pool).await.unwrap();
        let indexes: Vec<String> = sqlx::query_scalar("SELECT GROUP_CONCAT(column_name ORDER BY seq_in_index) FROM information_schema.statistics WHERE table_schema = DATABASE() AND table_name = 'sys_log' GROUP BY index_name")
            .fetch_all(&db.pool).await.unwrap();
        assert_eq!(indexes.iter().filter(|cols| cols.starts_with("create_at,id")).count(), 1);
        assert!(indexes.iter().any(|cols| cols == "type,create_at,id"), "{indexes:?}");
        // 同前导列但方向混合的索引不能用于原有双 DESC 排序，不能误认为已覆盖。
        sqlx::raw_sql("DROP INDEX existing_log_time ON sys_log; CREATE INDEX mixed_log_time ON sys_log (create_at ASC, id DESC)")
            .execute(&db.pool).await.unwrap();
        sqlx::raw_sql(include_str!("../../migrations/202612220001_add_log_page_indexes.sql"))
            .execute(&db.pool).await.unwrap();
        let usable: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM information_schema.statistics WHERE table_schema = DATABASE() AND table_name = 'sys_log' AND index_name = 'idx_sys_log_created_id'")
            .fetch_one(&db.pool).await.unwrap();
        assert_eq!(usable, 2);
    }).catch_unwind().await;
    db.cleanup().await;
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}

/// 清理脚本默认不删除数据，只分批删除显式截止日期之前的日志。
#[actix_web::test]
#[ignore = "requires TEST_DATABASE_URL pointing to an isolated MySQL test database"]
async fn log_retention_requires_an_explicit_cutoff() {
    let db = Database::create().await;
    let result = AssertUnwindSafe(async {
        let mut connection = db.pool.acquire().await.unwrap();
        for _ in 0..1005 {
            sqlx::query("INSERT INTO sys_log (create_at) VALUES ('2020-01-01')")
                .execute(&mut *connection)
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO sys_log (create_at) VALUES ('2026-01-01')")
            .execute(&mut *connection)
            .await
            .unwrap();
        let prune = include_str!("../../scripts/prune-logs.sql");
        sqlx::raw_sql(prune)
            .execute(&mut *connection)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sys_log")
                .fetch_one(&mut *connection)
                .await
                .unwrap(),
            1006
        );
        sqlx::query("SET @log_retention_before = '2026-01-01'")
            .execute(&mut *connection)
            .await
            .unwrap();
        sqlx::raw_sql(prune)
            .execute(&mut *connection)
            .await
            .unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sys_log")
                .fetch_one(&mut *connection)
                .await
                .unwrap(),
            6
        );
        sqlx::raw_sql(prune)
            .execute(&mut *connection)
            .await
            .unwrap();
        let remaining: Vec<String> =
            sqlx::query_scalar("SELECT DATE_FORMAT(create_at, '%Y-%m-%d') FROM sys_log")
                .fetch_all(&mut *connection)
                .await
                .unwrap();
        assert_eq!(remaining, ["2026-01-01"]);
    })
    .catch_unwind()
    .await;
    db.cleanup().await;
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}

/// 密码计算期间另一事务应能修改同一用户，并阻止旧密码覆盖并发完成的重置。
#[actix_web::test]
#[ignore = "requires TEST_DATABASE_URL pointing to an isolated MySQL test database"]
async fn password_work_releases_locks_and_rechecks_the_current_hash() {
    let db = Database::create().await;
    let result = AssertUnwindSafe(async {
        let app = http_test::init_service(App::new()
            .app_data(web::Data::new(db.pool.clone()))
            .app_data(web::Data::new(Tokens::new(&Jwt { secret_key: "integration-test-secret-with-at-least-32-bytes".into(), ..Jwt::default() }).unwrap()))
            .configure(api::configure)).await;
        let login = http_test::TestRequest::post().uri("/system/user/login")
            .set_json(json!({"username":"reader", "password":"fixture-password"})).to_request();
        let login: Value = http_test::call_and_read_body_json(&app, login).await;
        let token = login["data"]["token"].as_str().unwrap();
        let request = http_test::TestRequest::post().uri("/system/user/updatePassword")
            .insert_header(("Authorization", format!("Bearer {token}")))
            .set_json(json!({"oldPassword":"fixture-password", "newPassword":"request-password", "confirmPassword":"request-password"})).to_request();
        let reset_hash = bcrypt::hash("concurrent-reset", 4).unwrap();
        let concurrent_reset = async {
            // 等待处理器进入默认 cost 的密码计算；NOWAIT 使持锁回归立即失败而不拖长测试。
            actix_web::rt::time::sleep(std::time::Duration::from_millis(50)).await;
            let mut tx = db.pool.begin().await.unwrap();
            let lock = sqlx::query_scalar::<_, i32>("SELECT id FROM sys_user WHERE id = 2 FOR UPDATE NOWAIT")
                .fetch_one(&mut *tx).await;
            if lock.is_ok() {
                sqlx::query("UPDATE sys_user SET password = ? WHERE id = 2").bind(&reset_hash).execute(&mut *tx).await.unwrap();
                tx.commit().await.unwrap();
            }
            lock
        };
        let (response, lock) = futures_util::future::join(http_test::call_service(&app, request), concurrent_reset).await;
        assert!(lock.is_ok(), "password work must not hold the user's row lock: {lock:?}");
        let body: Value = http_test::read_body_json(response).await;
        assert_eq!(body["code"], 500, "a concurrent password reset must not be overwritten");
        let stored: String = sqlx::query_scalar("SELECT password FROM sys_user WHERE id = 2").fetch_one(&db.pool).await.unwrap();
        assert_eq!(stored, reset_hash);
    }).catch_unwind().await;
    db.cleanup().await;
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}

struct Server {
    process: std::process::Child,
    directory: std::path::PathBuf,
    address: std::net::SocketAddr,
}

impl Server {
    /// 从独立工作目录启动真实二进制，配置只指向本测试新建的数据库。
    fn start(db: &Database) -> Self {
        let directory = std::env::temp_dir().join(&db.name);
        std::fs::create_dir_all(&directory).unwrap();
        let url = std::env::var("TEST_DATABASE_URL").unwrap();
        let (prefix, _) = url.rsplit_once('/').unwrap();
        let config = json!({
            "database":{"url":format!("{prefix}/{}", db.name)},
            "jwt":{"secret_key":"integration-test-secret-with-at-least-32-bytes"},
            "readonly":{"enabled":0}
        });
        std::fs::write(
            directory.join("config.yaml"),
            serde_json::to_vec(&config).unwrap(),
        )
        .unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        drop(listener);
        let binary = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/debug")
            .join(format!("south-admin-rust{}", std::env::consts::EXE_SUFFIX));
        let log = std::fs::File::create(directory.join("server.log")).unwrap();
        let process = std::process::Command::new(binary)
            .current_dir(&directory)
            .env("BIND_ADDR", address.to_string())
            .env("RUST_LOG", "info")
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .expect("run cargo build --locked before database tests");
        let mut server = Self {
            process,
            directory,
            address,
        };
        for _ in 0..200 {
            if std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_millis(50))
                .is_ok()
            {
                return server;
            }
            if server.process.try_wait().unwrap().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        panic!(
            "server failed to start: {}",
            std::fs::read_to_string(server.directory.join("server.log")).unwrap()
        );
    }

    /// 通过真实 TCP/HTTP 请求核对服务启动后的状态码、计时头及 JSON 响应。
    fn request(&self, method: &str, path: &str, token: &str, body: Value) -> (u16, String, Value) {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(self.address).unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        let body = serde_json::to_string(&body).unwrap();
        write!(stream, "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut bytes = Vec::new();
        stream.read_to_end(&mut bytes).unwrap();
        let split = bytes
            .windows(4)
            .position(|part| part == b"\r\n\r\n")
            .unwrap();
        let headers = String::from_utf8(bytes[..split].to_vec()).unwrap();
        let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        let body = serde_json::from_slice(&bytes[split + 4..]).unwrap();
        (status, headers.to_lowercase(), body)
    }
}

impl Drop for Server {
    /// 即使断言失败也停止测试进程并清理临时配置和日志。
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// 从 main 启动服务，验证真实 HTTP 入口和重启后迁移行为，覆盖编译外的启动错误。
#[actix_web::test]
#[ignore = "requires TEST_DATABASE_URL and cargo build --locked"]
async fn compiled_server_starts_and_serves_http() {
    let db = Database::create().await;
    let result = AssertUnwindSafe(async {
        let server = Server::start(&db);
        let (status, _, body) = server.request("GET", "/system/log/page", "", json!({}));
        assert_eq!(status, 200);
        assert_eq!(body["code"], 401);
        let (status, _, login) = server.request(
            "POST",
            "/system/user/login",
            "",
            json!({"username":"admin", "password":"fixture-password"}),
        );
        assert_eq!(status, 200);
        let token = login["data"]["token"].as_str().unwrap();
        let (status, headers, body) = server.request(
            "GET",
            "/system/log/page?page=3&pageSize=20",
            token,
            json!({}),
        );
        assert_eq!(status, 200);
        assert_eq!(body["code"], 200);
        assert_eq!(body["data"]["items"], json!([]));
        assert!(headers.contains("server-timing: app;dur="));
        let (status, _, body) = server.request(
            "POST",
            "/content/article/create",
            token,
            json!({"title":"x".repeat(201)}),
        );
        assert_eq!(status, 422);
        assert_eq!(body["code"], 422);
        drop(server);
        let server = Server::start(&db);
        let (status, _, _) = server.request("GET", "/", "", json!({}));
        assert_eq!(status, 200);
        let migrations: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations WHERE success = TRUE")
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(migrations, 1);
    })
    .catch_unwind()
    .await;
    db.cleanup().await;
    if let Err(error) = result {
        std::panic::resume_unwind(error);
    }
}
