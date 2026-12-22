use std::collections::HashMap;

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use super::{
    ApiError,
    pagination::{integer_text, invalid_integer},
};

/// 按 MySQL VARCHAR 的字符容量验证文本，不裁剪或改变已有空值语义。
pub fn max_chars(field: &str, value: Option<&str>, limit: usize) -> Result<(), ApiError> {
    if value.is_some_and(|value| value.chars().nth(limit).is_some()) {
        return Err(ApiError::Validation(format!(
            "body.{field}: 最多允许 {limit} 个字符"
        )));
    }
    Ok(())
}

/// 按 MySQL TEXT 的字节容量验证 UTF-8 文本。
pub fn max_bytes(field: &str, value: Option<&str>, limit: usize) -> Result<(), ApiError> {
    if value.is_some_and(|value| value.len() > limit) {
        return Err(ApiError::Validation(format!(
            "body.{field}: 最多允许 {limit} 个字节"
        )));
    }
    Ok(())
}

/// 归并请求字段别名后反序列化，冲突时优先保留 camelCase 字段。
pub fn decode<T: DeserializeOwned>(
    mut body: Value,
    aliases: &[(&str, &str)],
) -> Result<T, ApiError> {
    if let Some(fields) = body.as_object_mut() {
        for &(canonical, alias) in aliases {
            if let Some(value) = fields.remove(alias) {
                fields.entry(canonical).or_insert(value);
            }
        }
    }
    serde_json::from_value(body)
        .map_err(|_| ApiError::Validation("请求体必须是有效的 JSON，且字段类型正确".into()))
}

#[derive(Deserialize)]
#[serde(untagged)]
enum IntegerInput {
    Number(i64),
    Text(String),
}

#[derive(Deserialize)]
#[serde(try_from = "IntegerInput")]
pub struct Integer(pub i64);

/// 限制单次批量请求大小，SQL 分块不会解除整个请求的事务和锁开销。
pub fn limit_batch(field: &str, count: usize) -> Result<(), ApiError> {
    if count > 10_000 {
        return Err(ApiError::Validation(format!(
            "body.{field}: 单次最多允许 10000 项"
        )));
    }
    Ok(())
}

/// 校验关联 ID 的数据库范围，并按数值排序去重，保留显式空列表。
pub fn normalize_ids(ids: &mut Vec<Integer>, field: &str) -> Result<(), ApiError> {
    limit_batch(field, ids.len())?;
    if ids.iter().any(|id| i32::try_from(id.0).is_err()) {
        return Err(ApiError::Validation(format!("body.{field}: 数值超出范围")));
    }
    ids.sort_unstable_by_key(|id| id.0);
    ids.dedup_by_key(|id| id.0);
    Ok(())
}

impl TryFrom<IntegerInput> for Integer {
    type Error = std::num::ParseIntError;

    /// 将 JSON 整数或兼容的整数字符串转换为统一整数类型。
    fn try_from(value: IntegerInput) -> Result<Self, Self::Error> {
        match value {
            IntegerInput::Number(value) => Ok(Self(value)),
            IntegerInput::Text(value) => integer_text(&value).parse().map(Self),
        }
    }
}

impl Integer {
    /// 检查整数是否落在 MySQL INT 范围内，并返回对应字段的校验错误。
    pub fn i32(self, field: &str) -> Result<i32, ApiError> {
        self.0
            .try_into()
            .map_err(|_| ApiError::Validation(format!("body.{field}: 数值超出范围")))
    }
}

/// 读取必填的查询 ID，解析失败时返回参数校验错误。
pub fn query_id(query: &HashMap<String, String>) -> Result<i64, ApiError> {
    let value = query
        .get("id")
        .ok_or_else(|| ApiError::Validation("query.id: Field required".into()))?;
    integer_text(value)
        .parse()
        .map_err(|_| ApiError::Validation(invalid_integer("id")))
}

/// 解析路径中的整数 ID，并在错误中保留路径字段名。
pub fn path_id(value: &str, field: &str) -> Result<i64, ApiError> {
    integer_text(value).parse().map_err(|_| {
        ApiError::Validation(format!(
            "path.{field}: Input should be a valid integer, unable to parse string as an integer",
        ))
    })
}

#[derive(Deserialize)]
struct BatchIds {
    ids: Vec<Integer>,
}

/// 解析批量 ID，拒绝空列表并排序去重。
pub fn batch_ids(value: Value, empty: &'static str) -> Result<Vec<i64>, ApiError> {
    let batch: BatchIds = decode(value, &[])?;
    limit_batch("ids", batch.ids.len())?;
    if batch.ids.is_empty() {
        return Err(ApiError::Business(empty));
    }
    let mut ids: Vec<_> = batch.ids.into_iter().map(|id| id.0).collect();
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}
