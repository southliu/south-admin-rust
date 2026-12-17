use serde_json::{Map, Value, json};

pub const MAX_AUDIT_BYTES: usize = 16 * 1024;
const MAX_DEPTH: usize = 64;
const SENSITIVE_KEYS: &[&str] = &[
    "password",
    "token",
    "secret",
    "authorization",
    "cookie",
    "apikey",
    "accesskey",
    "privatekey",
    "credential",
    "verification",
    "phone",
    "email",
    "error",
];

/// 对审计请求体脱敏，超长内容仅保留省略说明。
pub fn body_params(body: &[u8], oversized: bool) -> Option<String> {
    if oversized {
        return Some(json!({"note": "参数过长，已省略"}).to_string());
    }
    sanitize_bytes(body, 0)
}

/// 仅解析长度受限的 JSON 内容，无法安全解析时返回省略说明。
fn sanitize_bytes(body: &[u8], depth: usize) -> Option<String> {
    if body.is_empty() {
        return None;
    }
    if body.len() > MAX_AUDIT_BYTES {
        return Some("[参数过长，已省略]".into());
    }
    let Ok(value) = serde_json::from_slice(body) else {
        return Some("[非 JSON 参数，已省略]".into());
    };
    Some(sanitize_params(value, depth))
}

/// 解析并脱敏查询参数，重复字段保留最后一个值。
pub fn query_params(query: &str) -> String {
    if query.len() > MAX_AUDIT_BYTES {
        return "[参数过长，已省略]".into();
    }
    let values: Map<String, Value> = form_urlencoded::parse(query.as_bytes())
        .map(|(key, value)| (key.into_owned(), Value::String(value.into_owned())))
        .collect();
    sanitize_params(Value::Object(values), 0)
}

/// 限制审计参数的结构和最终长度，并递归处理敏感字段。
fn sanitize_params(mut value: Value, depth: usize) -> String {
    if !value.is_object() && !value.is_array() {
        return "[非结构化参数，已省略]".into();
    }
    redact(&mut value, depth);
    let value = value.to_string();
    if value.len() > MAX_AUDIT_BYTES {
        "[脱敏后参数过长，已省略]".into()
    } else {
        value
    }
}

/// 递归遮蔽敏感字段和嵌套 JSON，限制最大嵌套深度。
fn redact(value: &mut Value, depth: usize) {
    if depth == MAX_DEPTH {
        *value = Value::String("[嵌套过深，已省略]".into());
        return;
    }
    match value {
        Value::Object(fields) => {
            for (key, item) in fields {
                let normalized = key.to_lowercase().replace(['_', '-'], "");
                if SENSITIVE_KEYS
                    .iter()
                    .any(|sensitive| normalized.contains(sensitive))
                {
                    *item = Value::String("[REDACTED]".into());
                } else if normalized.ends_with("url")
                    && let Value::String(url) = item
                {
                    *url = sanitize_url(url);
                } else if normalized == "params"
                    && let Value::String(params) = item
                {
                    *item = sanitize_bytes(params.as_bytes(), depth + 1)
                        .map_or(Value::Null, Value::String);
                } else {
                    redact(item, depth + 1);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                redact(item, depth + 1);
            }
        }
        Value::String(nested) if nested.trim_start().starts_with(['{', '[']) => {
            *nested = match serde_json::from_str(nested) {
                Ok(mut parsed) => {
                    redact(&mut parsed, depth + 1);
                    parsed.to_string()
                }
                Err(_) => "[无法解析的嵌套参数，已省略]".into(),
            };
        }
        _ => {}
    }
}

/// 移除 URL 中的凭证、查询串和片段，并限制存储长度。
pub fn sanitize_url(url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let authority_start = url
        .find("://")
        .map(|index| index + 3)
        .or_else(|| url.starts_with("//").then_some(2));
    if let Some(start) = authority_start {
        let rest = &url[start..];
        let end = rest.find('/').unwrap_or(rest.len());
        if let Some((_, host)) = rest[..end].rsplit_once('@') {
            return url[..start]
                .chars()
                .chain(host.chars())
                .chain(rest[end..].chars())
                .take(500)
                .collect();
        }
    }
    url.chars().take(500).collect()
}
