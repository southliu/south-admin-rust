use std::io;

use actix_web::{HttpRequest, http::header, web};
use chrono::Utc;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, MySqlConnection, MySqlPool};

use crate::{
    api::{ApiError, ApiResponse, success},
    config::Jwt,
    middleware::audit::record_username,
    system::users::{User, find_user, roles_for_users},
};

pub mod password;

pub struct Tokens {
    encoding_key: EncodingKey,
    decoding_key: DecodingKey,
    validation: Validation,
    lifetime_seconds: u64,
}

#[derive(Deserialize, Serialize)]
struct Claims {
    sub: String,
    exp: u64,
}

impl Tokens {
    /// 用配置中的签名密钥、算法和有效期构造实例，配置无效时拒绝启动。
    pub fn new(jwt: &Jwt) -> Result<Self, Box<dyn std::error::Error>> {
        let algorithm = match jwt.algorithm.as_str() {
            "HS256" => Algorithm::HS256,
            "HS384" => Algorithm::HS384,
            "HS512" => Algorithm::HS512,
            _ => {
                return Err(io::Error::other(
                    "config.yaml 中 jwt.algorithm 必须是 HS256、HS384 或 HS512",
                )
                .into());
            }
        };
        let lifetime_seconds = jwt
            .access_token_expire_minutes
            .checked_mul(60)
            .filter(|seconds| *seconds > 0)
            .ok_or_else(|| {
                io::Error::other("config.yaml 中 jwt.access_token_expire_minutes 必须是正整数")
            })?;

        let mut validation = Validation::new(algorithm);
        validation.leeway = 0;
        validation.validate_nbf = true;
        validation.set_required_spec_claims(&["exp", "sub"]);

        Ok(Self {
            encoding_key: EncodingKey::from_secret(jwt.secret_key.as_bytes())?,
            decoding_key: DecodingKey::from_secret(jwt.secret_key.as_bytes())?,
            validation,
            lifetime_seconds,
        })
    }

    /// 为指定用户签发含过期时间的 JWT，不在令牌中保存权限快照。
    fn issue(&self, user_id: i32) -> Result<String, ApiError> {
        let expires = (Utc::now().timestamp() as u64)
            .checked_add(self.lifetime_seconds)
            .ok_or(ApiError::Internal)?;
        encode(
            &Header::new(self.validation.algorithms[0]),
            &Claims {
                sub: user_id.to_string(),
                exp: expires,
            },
            &self.encoding_key,
        )
        .map_err(|error| {
            log::error!("JWT 签发失败: {error}");
            ApiError::Internal
        })
    }

    /// 验签 Bearer JWT，并检查 subject 是有效的正整数用户 ID。
    pub fn subject(&self, request: &HttpRequest) -> Result<i32, ApiError> {
        let (_, token) = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, token)| scheme.eq_ignore_ascii_case("Bearer") && !token.is_empty())
            .ok_or(ApiError::Unauthenticated)?;
        let claims = decode::<Claims>(token, &self.decoding_key, &self.validation)
            .map_err(|_| ApiError::Unauthenticated)?
            .claims;
        if !claims.sub.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(ApiError::Unauthenticated);
        }
        claims
            .sub
            .parse::<i32>()
            .ok()
            .filter(|id| *id > 0)
            .ok_or(ApiError::Unauthenticated)
    }
}

/// 读取数据库中的当前用户状态，拒绝已删除或禁用的账号。
pub async fn active_user(
    db: &mut MySqlConnection,
    request: &HttpRequest,
    user_id: i32,
) -> Result<User, ApiError> {
    let user = find_user(db, i64::from(user_id))
        .await?
        .filter(|user| user.status == 1)
        .ok_or(ApiError::Unauthenticated)?;
    record_username(request, &user.username);
    Ok(user)
}

/// 验证 JWT 和当前账号状态，并按需校验数据库中的当前权限。
pub async fn authorized_user(
    db: &mut MySqlConnection,
    tokens: &Tokens,
    request: &HttpRequest,
    permissions: &[&str],
) -> Result<User, ApiError> {
    let id = tokens.subject(request)?;
    let user = active_user(db, request, id).await?;
    if !permissions.is_empty() {
        require_permission(db, id, permissions).await?;
    }
    Ok(user)
}

/// 汇总用户有效角色关联的菜单权限，排除软删除数据并排序去重。
pub async fn permissions(db: &mut MySqlConnection, user_id: i32) -> Result<Vec<String>, ApiError> {
    let mut permissions = sqlx::query_scalar::<_, String>(
        "SELECT p.name FROM sys_user_role AS ur
         JOIN sys_role AS r ON r.id = ur.role_id AND r.is_deleted = 0
         JOIN sys_role_menu AS rm ON rm.role_id = r.id
         JOIN sys_menu AS m ON m.id = rm.menu_id AND m.is_deleted = 0
         JOIN sys_permission AS p ON p.id = m.permission_id AND p.is_deleted = 0
         WHERE ur.user_id = ?",
    )
    .bind(user_id)
    .fetch_all(db)
    .await?;
    permissions.sort_unstable();
    permissions.dedup();
    Ok(permissions)
}

/// 按数据库当前角色关联判断用户是否拥有 admin 角色。
pub async fn is_admin(db: &mut MySqlConnection, user_id: i32) -> Result<bool, ApiError> {
    Ok(sqlx::query_scalar::<_, i32>(
        "SELECT r.id FROM sys_user_role ur JOIN sys_role r ON r.id = ur.role_id
         WHERE ur.user_id = ? AND r.is_deleted = 0 AND r.name = 'admin' LIMIT 1",
    )
    .bind(user_id)
    .fetch_optional(db)
    .await?
    .is_some())
}

/// 允许管理员访问，否则检查当前权限及现有路径别名。
pub async fn require_permission(
    db: &mut MySqlConnection,
    user_id: i32,
    accepted: &[&str],
) -> Result<(), ApiError> {
    let roles = roles_for_users(db, &[user_id]).await?;
    if roles
        .get(&user_id)
        .is_some_and(|roles| roles.iter().any(|role| role.name == "admin"))
    {
        return Ok(());
    }
    let granted = permissions(db, user_id).await?;
    if granted.iter().any(|permission| {
        accepted.iter().any(|path| {
            permission.as_str() == *path
                || permission
                    .strip_prefix("/system/")
                    .is_some_and(|suffix| path.strip_prefix("/authority/") == Some(suffix))
        })
    }) {
        return Ok(());
    }
    Err(ApiError::Forbidden)
}

#[derive(Deserialize)]
pub struct LoginRequest {
    username: String,
    password: String,
}

#[derive(FromRow)]
struct Account {
    id: i32,
    password: String,
}

#[derive(Serialize)]
struct SessionUser {
    #[serde(flatten)]
    user: User,
    roles: Vec<i32>,
}

#[derive(Serialize)]
pub struct UserSession {
    user: SessionUser,
    roles: Vec<i32>,
    permissions: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    token: Option<String>,
}

/// 构建用户、角色和权限响应；仅登录时额外附加令牌。
async fn user_session(db: &mut MySqlConnection, user: User) -> Result<UserSession, ApiError> {
    let mut role_map = roles_for_users(db, &[user.id]).await?;
    let roles: Vec<_> = role_map
        .remove(&user.id)
        .unwrap_or_default()
        .into_iter()
        .map(|role| role.id)
        .collect();
    let permissions = permissions(db, user.id).await?;
    Ok(UserSession {
        user: SessionUser {
            user,
            roles: roles.clone(),
        },
        roles,
        permissions,
        token: None,
    })
}

/// 校验账号密码和启用状态，返回登录令牌及当前角色权限。
pub async fn login(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    http_request: HttpRequest,
    request: web::Json<LoginRequest>,
) -> Result<web::Json<ApiResponse<UserSession>>, ApiError> {
    let request = request.into_inner();
    let wrong_credentials = ApiError::Business("用户名或密码错误");
    let account = sqlx::query_as::<_, Account>(
        "SELECT id, password FROM sys_user WHERE username = ? AND is_deleted = 0",
    )
    .bind(&request.username)
    .fetch_optional(db.get_ref())
    .await?
    .ok_or(wrong_credentials)?;

    let user_id = account.id;
    if !password::verify(request.password, account.password).await? {
        return Err(ApiError::Business("用户名或密码错误"));
    }

    let mut tx = db.begin().await?;
    let user = find_user(&mut tx, i64::from(user_id))
        .await?
        .ok_or(ApiError::Business("用户名或密码错误"))?;
    if user.status != 1 {
        return Err(ApiError::Business("用户已被禁用"));
    }
    record_username(&http_request, &user.username);
    let mut session = user_session(&mut tx, user).await?;
    tx.commit().await?;
    session.token = Some(tokens.issue(user_id)?);
    Ok(success("登录成功", session))
}

/// 重新验证当前身份，并从数据库刷新用户信息与权限。
pub async fn refresh_permissions(
    db: web::Data<MySqlPool>,
    tokens: web::Data<Tokens>,
    request: HttpRequest,
) -> Result<web::Json<ApiResponse<UserSession>>, ApiError> {
    let user_id = tokens.subject(&request)?;
    let mut tx = db.begin().await?;
    let user = active_user(&mut tx, &request, user_id).await?;
    let session = user_session(&mut tx, user).await?;
    tx.commit().await?;
    Ok(success("获取成功", session))
}

/// 接收前端密码找回请求；短信身份验证尚未接入时拒绝修改账号密码。
pub async fn forget_password(
    _body: web::Json<serde_json::Map<String, serde_json::Value>>,
) -> Result<web::Json<ApiResponse<()>>, ApiError> {
    Err(ApiError::Business("暂未开通密码找回，请联系管理员"))
}

#[cfg(test)]
mod tests {
    use actix_web::{App, http::header, test};
    use chrono::Utc;
    use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode};
    use serde_json::{Value, json};

    use super::{Claims, Tokens};
    use crate::{
        api::{self, ApiError},
        config::Jwt,
    };

    /// 验证密码找回入口返回业务错误，且不将缺少身份验证的请求报告为成功。
    #[actix_web::test]
    async fn password_recovery_is_unavailable_without_identity_verification() {
        let app = test::init_service(App::new().configure(api::configure)).await;
        let request = test::TestRequest::post()
            .uri("/system/user/forgetPassword")
            .set_json(json!({
                "username": "admin", "newPassword": "Newpass123", "confirmPassword": "Newpass123",
                "phone": 13800138000_i64, "verification": 123456
            }))
            .to_request();
        let response = test::call_service(&app, request).await;
        assert_eq!(response.status().as_u16(), 200);
        let body: Value = test::read_body_json(response).await;
        assert_eq!(
            body,
            json!({"code": 500, "message": "暂未开通密码找回，请联系管理员"})
        );

        let request = test::TestRequest::post()
            .uri("/system/user/forgetPassword")
            .set_json(json!([]))
            .to_request();
        let response = test::call_service(&app, request).await;
        assert_eq!(response.status().as_u16(), 422);
        let body: Value = test::read_body_json(response).await;
        assert_eq!(body["code"], 422);
    }

    /// 验证令牌由配置中的签名密钥签发和校验，换用其他密钥的实例无法验签。
    #[actix_web::test]
    async fn tokens_are_signed_with_the_configured_secret() {
        let jwt = |secret_key: &str| Jwt {
            secret_key: secret_key.to_owned(),
            ..Jwt::default()
        };
        let tokens = Tokens::new(&jwt("configured-secret")).unwrap();
        let token = tokens.issue(7).unwrap();
        let request = test::TestRequest::get()
            .insert_header((header::AUTHORIZATION, format!("Bearer {token}")))
            .to_http_request();
        assert_eq!(tokens.subject(&request).unwrap(), 7);

        let other = Tokens::new(&jwt("another-secret")).unwrap();
        assert!(matches!(
            other.subject(&request),
            Err(ApiError::Unauthenticated)
        ));
    }

    /// 验证令牌的算法和有效期取自配置，不支持的算法或非正的有效期拒绝启动。
    #[actix_web::test]
    async fn tokens_follow_the_configured_algorithm_and_lifetime() {
        let jwt = Jwt {
            secret_key: "configured-secret".to_owned(),
            algorithm: "HS512".to_owned(),
            access_token_expire_minutes: 5,
        };
        let tokens = Tokens::new(&jwt).unwrap();
        let token = tokens.issue(7).unwrap();
        let validation = Validation::new(Algorithm::HS512);
        let key = DecodingKey::from_secret(b"configured-secret").unwrap();
        let claims = decode::<Claims>(&token, &key, &validation).unwrap().claims;
        let remaining_seconds = claims.exp as i64 - Utc::now().timestamp();
        assert!((280..=300).contains(&remaining_seconds));

        let unsupported = Jwt {
            algorithm: "RS256".to_owned(),
            ..Jwt::default()
        };
        assert!(Tokens::new(&unsupported).is_err());
        let never_expires = Jwt {
            access_token_expire_minutes: 0,
            ..Jwt::default()
        };
        assert!(Tokens::new(&never_expires).is_err());
    }
}
