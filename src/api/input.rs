use std::collections::HashMap;

use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;

use super::{
    ApiError,
    pagination::{integer_text, invalid_integer},
};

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

    fn try_from(value: IntegerInput) -> Result<Self, Self::Error> {
        match value {
            IntegerInput::Number(value) => Ok(Self(value)),
            IntegerInput::Text(value) => integer_text(&value).parse().map(Self),
        }
    }
}

impl Integer {
    pub fn i32(self, field: &str) -> Result<i32, ApiError> {
        self.0
            .try_into()
            .map_err(|_| ApiError::Validation(format!("body.{field}: 数值超出范围")))
    }
}

pub fn query_id(query: &HashMap<String, String>) -> Result<i64, ApiError> {
    let value = query
        .get("id")
        .ok_or_else(|| ApiError::Validation("query.id: Field required".into()))?;
    integer_text(value)
        .parse()
        .map_err(|_| ApiError::Validation(invalid_integer("id")))
}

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
