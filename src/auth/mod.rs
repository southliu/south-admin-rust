use std::{env, io};

use actix_web::{HttpRequest, http::header, web};
use chrono::Utc;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, MySqlConnection, MySqlPool};

use crate::{
    api::{ApiError, ApiResponse, success},
    middleware::audit::record_username,
    users::{User, find_user, roles_for_users},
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
    pub fn from_env() -> Result<Self, Box<dyn std::error::Error>> {
        let secret = env::var("JWT_SECRET")?;
        if secret.trim().is_empty() {
            return Err(io::Error::other("JWT_SECRET 必须有值").into());
        }
        let algorithm = match env::var("JWT_ALGORITHM").as_deref() {
            Ok("HS256") | Err(env::VarError::NotPresent) => Algorithm::HS256,
            Ok("HS384") => Algorithm::HS384,
            Ok("HS512") => Algorithm::HS512,
            _ => return Err(io::Error::other("JWT_ALGORITHM 必须是 HS256、HS384 或 HS512").into()),
        };
        let minutes = match env::var("JWT_EXPIRE_MINUTES") {
            Ok(value) => value.parse::<u64>()?,
            Err(env::VarError::NotPresent) => 1440,
            Err(error) => return Err(error.into()),
        };
        let lifetime_seconds = minutes
            .checked_mul(60)
            .filter(|seconds| *seconds > 0)
            .ok_or_else(|| io::Error::other("JWT_EXPIRE_MINUTES 必须是有效的正整数"))?;

        let mut validation = Validation::new(algorithm);
        validation.leeway = 0;
        validation.validate_nbf = true;
        validation.set_required_spec_claims(&["exp", "sub"]);

        Ok(Self {
            encoding_key: EncodingKey::from_secret(secret.as_bytes())?,
            decoding_key: DecodingKey::from_secret(secret.as_bytes())?,
            validation,
            lifetime_seconds,
        })
    }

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
