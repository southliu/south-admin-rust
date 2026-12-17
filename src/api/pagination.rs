use serde::Serialize;

use super::ApiError;

pub struct Pagination {
    pub page: u64,
    pub size: u64,
}

impl Pagination {
    /// 校验页码和每页条数，使用调用方默认值并汇总非法字段。
    pub fn parse(
        page: Option<&String>,
        size: Option<&String>,
        default_size: u64,
    ) -> Result<Self, ApiError> {
        let page = page_number(page, "page", 1);
        let size = page_number(size, "pageSize", default_size).and_then(|size| {
            if size > 200 {
                Err("query.pageSize: Input should be less than or equal to 200".into())
            } else {
                Ok(size)
            }
        });
        match (page, size) {
            (Ok(page), Ok(size)) => Ok(Self { page, size }),
            (Err(page), Err(size)) => Err(ApiError::Validation(format!("{page}; {size}"))),
            (Err(error), _) | (_, Err(error)) => Err(ApiError::Validation(error)),
        }
    }

    /// 计算分页偏移量，数值溢出时饱和到 u64 上限。
    pub fn offset(&self) -> u64 {
        (self.page - 1).saturating_mul(self.size)
    }

    /// 将列表和总数封装为包含总页数的分页响应。
    pub fn finish<T>(self, items: Vec<T>, total: u64) -> Page<T> {
        Page {
            items,
            page: self.page,
            page_size: self.size,
            total,
            total_pages: total.div_ceil(self.size),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    items: Vec<T>,
    page: u64,
    page_size: u64,
    total: u64,
    total_pages: u64,
}

/// 去掉外围空白及全零小数部分，兼容客户端的整数字符串。
pub fn integer_text(value: &str) -> &str {
    let value = value.trim();
    value
        .split_once('.')
        .filter(|(_, fractional)| fractional.bytes().all(|digit| digit == b'0'))
        .map_or(value, |(whole, _)| whole)
}

/// 生成包含查询字段名的整数格式错误提示。
pub fn invalid_integer(field: &str) -> String {
    format!("query.{field}: Input should be a valid integer, unable to parse string as an integer")
}

/// 解析大于零的分页参数，缺省时使用指定默认值。
fn page_number(value: Option<&String>, field: &str, default: u64) -> Result<u64, String> {
    let Some(value) = value else {
        return Ok(default);
    };
    let integer = integer_text(value);
    let number = integer.parse::<u64>();
    if number == Ok(0)
        || integer
            .strip_prefix('-')
            .is_some_and(|digits| digits.parse::<u64>().is_ok())
    {
        return Err(format!(
            "query.{field}: Input should be greater than or equal to 1"
        ));
    }
    number.map_err(|_| invalid_integer(field))
}
