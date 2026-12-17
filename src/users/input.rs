use serde::Deserialize;

use crate::api::{ApiError, input::Integer};

pub const ROLE_FIELDS: &[(&str, &str)] = &[("roleIds", "role_ids")];
pub const PASSWORD_FIELDS: &[(&str, &str)] = &[
    ("oldPassword", "old_password"),
    ("newPassword", "new_password"),
    ("confirmPassword", "confirm_password"),
];

/// 将用户状态转换为 MySQL INT，溢出时返回字段校验错误。
pub fn status(value: Integer) -> Result<i32, ApiError> {
    value
        .0
        .try_into()
        .map_err(|_| ApiError::Validation("body.status: 数值超出范围".into()))
}

#[derive(Deserialize)]
pub struct Profile {
    pub username: String,
    pub name: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
}

impl Profile {
    /// 按数据库列约束校验用户名、姓名、邮箱和手机号的长度。
    pub fn validate(&self) -> Result<(), ApiError> {
        for (field, value, max_length) in [
            ("username", Some(self.username.as_str()), 100),
            ("name", self.name.as_deref(), 100),
            ("email", self.email.as_deref(), 100),
            ("phone", self.phone.as_deref(), 20),
        ] {
            if value.is_some_and(|value| value.chars().nth(max_length).is_some()) {
                return Err(ApiError::Validation(format!(
                    "body.{field}: 最多允许 {max_length} 个字符"
                )));
            }
        }
        Ok(())
    }
}

/// 提供新建用户的默认启用状态。
fn enabled() -> Integer {
    Integer(1)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Create {
    #[serde(flatten)]
    pub profile: Profile,
    pub password: String,
    #[serde(default = "enabled")]
    pub status: Integer,
    #[serde(default)]
    pub role_ids: Vec<Integer>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Update {
    #[serde(flatten)]
    pub profile: Profile,
    pub password: Option<String>,
    pub status: Option<Integer>,
    pub role_ids: Option<Vec<Integer>>,
}

#[derive(Deserialize)]
pub struct BatchDelete {
    pub ids: Vec<Integer>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePassword {
    pub old_password: String,
    pub new_password: String,
    pub confirm_password: String,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::api::input::decode;

    /// 验证用户更新字段别名冲突时保留 camelCase 的显式空值。
    #[test]
    fn user_update_prefers_camel_case_with_explicit_null() {
        let update: Update = decode(
            json!({"username": "name", "roleIds": null, "role_ids": [7]}),
            ROLE_FIELDS,
        )
        .unwrap();
        assert!(update.role_ids.is_none());
        let update: Update =
            decode(json!({"username": "name", "role_ids": ["7"]}), ROLE_FIELDS).unwrap();
        assert_eq!(update.role_ids.unwrap()[0].0, 7);
        let update: Update =
            decode(json!({"username": "name", "roleIds": []}), ROLE_FIELDS).unwrap();
        assert!(update.role_ids.unwrap().is_empty());
    }
}
