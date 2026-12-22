use actix_web::{App, HttpRequest, middleware::from_fn, test as http_test, web};
use serde_json::{Value, json};
use sqlx::{MySqlPool, mysql::MySqlPoolOptions};

use super::{
    audit::{record, record_username},
    readonly::{self, ReadOnly},
};
use crate::{
    api::{ApiError, ApiResponse, success},
    system::audit::redaction,
};

/// 验证嵌套参数、凭证 URL 及超长请求的审计脱敏行为。
#[test]
fn redacts_nested_fields_and_url_credentials() {
    let params = redaction::body_params(
        br#"{"password":"hidden","verification":"hidden","nested":[{"ACCESS_TOKEN":"hidden"}],"params":"{\"Email\":\"hidden\"}","nextUrl":"https://user:hidden@example.test/path?token=hidden#fragment","label":"ok"}"#,
        false,
    ).unwrap();
    let parsed: Value = serde_json::from_str(&params).unwrap();
    assert_eq!(parsed["password"], "[REDACTED]");
    assert_eq!(parsed["verification"], "[REDACTED]");
    assert_eq!(parsed["nested"][0]["ACCESS_TOKEN"], "[REDACTED]");
    assert_eq!(parsed["params"], r#"{"Email":"[REDACTED]"}"#);
    assert_eq!(parsed["nextUrl"], "https://example.test/path");
    assert_eq!(parsed["label"], "ok");
    assert!(!params.contains("hidden"));
    assert_eq!(
        redaction::query_params("email=hidden&part=first&part=second"),
        r#"{"email":"[REDACTED]","part":"second"}"#
    );
    assert_eq!(
        redaction::body_params(b"raw secret", false).unwrap(),
        "[非 JSON 参数，已省略]"
    );
    assert!(
        !redaction::body_params(&[b'x'; redaction::MAX_AUDIT_BYTES + 1], false)
            .unwrap()
            .contains('x')
    );
}

/// 为只读审计集成测试提供可观察的数据库写入处理器。
async fn probe(
    pool: web::Data<MySqlPool>,
    request: HttpRequest,
    payload: web::Json<Value>,
) -> Result<web::Json<ApiResponse<Value>>, ApiError> {
    record_username(&request, "audit-probe");
    sqlx::query("INSERT INTO audit_probe (label) VALUES (?)")
        .bind(payload["label"].as_str().unwrap())
        .execute(pool.get_ref())
        .await?;
    Ok(success("写入成功", Value::Null))
}

/// 验证只读拦截阻止业务落库，同时仍记录拒绝请求的审计结果。
#[actix_web::test]
#[ignore = "requires AUDIT_TEST_DATABASE_URL pointing to an isolated MySQL test database"]
async fn rejected_writes_are_audited_without_running_the_handler() {
    let url = std::env::var("AUDIT_TEST_DATABASE_URL").expect("provide an isolated MySQL test URL");
    // Temporary tables are scoped to this connection, including when a schema already has sys_log.
    let pool = MySqlPoolOptions::new()
        .max_connections(1)
        .connect(&url)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TEMPORARY TABLE sys_log (
             id INT AUTO_INCREMENT PRIMARY KEY, username VARCHAR(100), method VARCHAR(10),
             url VARCHAR(500), params TEXT, user_agent VARCHAR(500), status VARCHAR(20),
             error TEXT, latency BIGINT, type INT, create_at DATETIME, update_at DATETIME
         )",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("CREATE TEMPORARY TABLE audit_probe (label VARCHAR(100))")
        .execute(&pool)
        .await
        .unwrap();

    for read_only in [false, true] {
        let app = http_test::init_service(
            App::new()
                .app_data(web::Data::new(pool.clone()))
                .app_data(web::Data::new(ReadOnly(read_only)))
                .wrap(from_fn(readonly::enforce))
                .wrap(from_fn(record))
                .route("/probe/write", web::post().to(probe)),
        )
        .await;
        let request = http_test::TestRequest::post()
            .uri("/probe/write?access_token=never-store")
            .insert_header(("user-agent", "audit-test"))
            .set_json(json!({"label": if read_only { "blocked" } else { "allowed" }, "accessToken": "never-store"}))
            .to_request();
        let response = http_test::call_service(&app, request).await;
        assert_eq!(response.status().as_u16(), 200);
        let body: Value = http_test::read_body_json(response).await;
        if read_only {
            assert_eq!(
                body,
                json!({"code": 500, "data": "", "message": "系统处于只读模式，仅允许查询和登录操作"})
            );
        } else {
            assert_eq!(body["code"], 200);
        }
    }

    let persisted: Vec<String> = sqlx::query_scalar("SELECT label FROM audit_probe")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(persisted, ["allowed"]);
    let entries = sqlx::query_as::<_, (Option<String>, String, String, Option<String>, String, String, Option<String>, i64, i32)>(
        "SELECT username, method, url, params, user_agent, status, error, latency, type FROM sys_log ORDER BY id",
    ).fetch_all(&pool).await.unwrap();
    assert_eq!(entries.len(), 2);
    let (username, method, url, params, agent, status, error, latency, kind) = &entries[0];
    assert_eq!(username.as_deref(), Some("audit-probe"));
    assert_eq!(method, "POST");
    assert!(url.ends_with("/probe/write"));
    assert_eq!(
        params.as_deref(),
        Some(r#"{"accessToken":"[REDACTED]","label":"allowed"}"#)
    );
    assert_eq!(agent, "audit-test");
    assert_eq!(status, "success");
    assert_eq!(*error, None);
    assert!(*latency >= 0);
    assert_eq!(*kind, 1);

    let (username, _, url, params, _, status, error, latency, kind) = &entries[1];
    assert_eq!(*username, None);
    assert!(url.ends_with("/probe/write"));
    assert_eq!(*params, None);
    assert_eq!(status, "error");
    assert_eq!(error.as_deref(), Some("请求失败（500）"));
    assert!(*latency >= 0);
    assert_eq!(*kind, 0);
    pool.close().await;
}
