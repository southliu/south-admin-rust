use std::collections::HashMap;

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use super::{
    ApiError,
    pagination::{integer_text, invalid_integer},
};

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
    if batch.ids.is_empty() {
        return Err(ApiError::Business(empty));
    }
    let mut ids: Vec<_> = batch.ids.into_iter().map(|id| id.0).collect();
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}
