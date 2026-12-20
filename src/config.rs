use std::{fs, io, str::FromStr};

use serde::Deserialize;
use sqlx::mysql::MySqlConnectOptions;

/// 配置格式与 FastAPI 项目的 config.yaml 一致，便于两个项目共用同一份配置。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub database: Database,
    /// 登录凭证配置；允许缺省，密钥由 parse 校验非空并提示字段名。
    #[serde(default)]
    pub jwt: Jwt,
    /// 只读模式开关；允许缺省，缺省为关闭。
    #[serde(default)]
    pub readonly: ReadOnlyConfig,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Database {
    url: String,
}

impl Database {
    /// 解析 mysql[+驱动]:// 连接串并构造连接参数，用户名和密码按 URL 规则百分号解码。
    pub fn connect_options(&self) -> io::Result<MySqlConnectOptions> {
        let invalid = || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "config.yaml 中 database.url 无效，请参考 config.example.yaml",
            )
        };
        let (scheme, rest) = self.url.trim().split_once("://").ok_or_else(invalid)?;
        // FastAPI 使用 mysql+aiomysql 这类带驱动的写法，这里只接受 mysql 协议的连接串。
        if scheme != "mysql" && !scheme.starts_with("mysql+") {
            return Err(invalid());
        }
        // 用户信息与主机之间用最后一个 @ 分隔，密码里未编码的 @ 也能落在用户信息一侧。
        let authority = rest.split(['/', '?']).next().unwrap_or_default();
        let (userinfo, _) = authority.rsplit_once('@').ok_or_else(invalid)?;
        let username = userinfo.split_once(':').map_or(userinfo, |(user, _)| user);
        if username.trim().is_empty() {
            return Err(invalid());
        }
        let options =
            MySqlConnectOptions::from_str(&format!("mysql://{rest}")).map_err(|_| invalid())?;
        if options.get_host().trim().is_empty()
            || options.get_port() == 0
            || !options
                .get_database()
                .is_some_and(|name| !name.trim().is_empty())
        {
            return Err(invalid());
        }
        Ok(options)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Jwt {
    /// 签名密钥；允许缺省，统一由 parse 校验非空并提示字段名。
    #[serde(default)]
    pub secret_key: String,
    /// 签名算法，缺省为 HS256。
    #[serde(default = "default_algorithm")]
    pub algorithm: String,
    /// 登录凭证有效时长（分钟），缺省为 1440。
    #[serde(default = "default_expire_minutes")]
    pub access_token_expire_minutes: u64,
}

impl Default for Jwt {
    fn default() -> Self {
        Self {
            secret_key: String::new(),
            algorithm: default_algorithm(),
            access_token_expire_minutes: default_expire_minutes(),
        }
    }
}

fn default_algorithm() -> String {
    "HS256".to_owned()
}

fn default_expire_minutes() -> u64 {
    1440
}

/// 只读模式开关：readonly.enabled 为 1 时开启，其他值不生效。
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ReadOnlyConfig {
    enabled: i64,
}

impl ReadOnlyConfig {
    /// 仅当 enabled 为 1 时开启只读模式。
    pub fn is_enabled(&self) -> bool {
        self.enabled == 1
    }
}

impl Config {
    /// 读取运行目录的 config.yaml，读取失败时仅返回配置文件提示。
    pub fn load() -> io::Result<Self> {
        let yaml = fs::read_to_string("config.yaml").map_err(|error| {
            io::Error::new(
                error.kind(),
                "无法读取 config.yaml，请在运行目录创建该文件，可参考 config.example.yaml",
            )
        })?;
        Self::parse(&yaml)
    }

    /// 反序列化并校验配置，错误提示不包含配置原值。
    fn parse(yaml: &str) -> io::Result<Self> {
        // YAML 错误可能包含配置原值，启动错误中只保留位置，避免泄露密码。
        let config: Self = serde_yaml_ng::from_str(yaml).map_err(|error| {
            let location = error
                .location()
                .map(|location| {
                    format!("（第 {} 行，第 {} 列）", location.line(), location.column())
                })
                .unwrap_or_default();
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("config.yaml 格式或字段无效{location}，请参考 config.example.yaml"),
            )
        })?;
        config.database.connect_options()?;
        if config.jwt.secret_key.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "config.yaml 中 jwt.secret_key 不能为空",
            ));
        }
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::{Config, Jwt};

    /// 验证非法配置的报错不会暴露配置中的敏感值。
    #[test]
    fn invalid_config_errors_do_not_expose_values() {
        for yaml in [
            "database: {url: secret-value}",
            "database: {url: [secret-value]}",
            "database: {url: 'secret-value}",
            "secret-value: unexpected",
        ] {
            let error = Config::parse(yaml).err().expect("invalid config must fail");
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert!(!error.to_string().contains("secret-value"));
        }
    }

    /// 验证连接串必须使用 mysql 协议，并包含用户名、主机、有效端口和库名。
    #[test]
    fn rejects_incomplete_or_invalid_database_urls() {
        let example = include_str!("../config.example.yaml");
        for yaml in [
            example.replace("root:your_password@", ""),
            example.replace("@localhost:3306", "@:3306"),
            example.replace("/south_admin?", "/ ?"),
            example.replace(":3306/", ":0/"),
            example.replace(":3306/", ":65536/"),
            example.replace("mysql+aiomysql://", "postgresql://"),
            example.replace("mysql+aiomysql://", "secret-value://"),
        ] {
            let error = Config::parse(&yaml).err().expect("invalid url must fail");
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert!(!error.to_string().contains("secret-value"));
            assert!(!error.to_string().contains("your_password"));
        }
    }

    /// 验证配置模板、空密码和百分号编码的密码可以读取，主机端口和库名按连接串解析。
    #[test]
    fn accepts_example_empty_and_encoded_passwords() {
        let example = include_str!("../config.example.yaml");
        let options = Config::parse(example)
            .unwrap()
            .database
            .connect_options()
            .unwrap();
        assert_eq!(options.get_host(), "localhost");
        assert_eq!(options.get_port(), 3306);
        assert_eq!(options.get_username(), "root");
        assert_eq!(options.get_database(), Some("south_admin"));
        for yaml in [
            example.replace("root:your_password@", "root:@"),
            example.replace("your_password", "p%40ss%3A%23%2F%25%20word"),
        ] {
            assert!(Config::parse(&yaml).is_ok());
        }
    }

    /// 验证缺少或空白的签名密钥被拒绝，提示字段名且不包含密钥原值。
    #[test]
    fn rejects_missing_or_blank_jwt_secret_key() {
        let example = include_str!("../config.example.yaml");
        let example_secret = Config::parse(example).unwrap().jwt.secret_key;
        let missing = example
            .lines()
            .filter(|line| !line.starts_with("  secret_key:"))
            .collect::<Vec<_>>()
            .join("\n");
        let blank = example.replace(&example_secret, " ");
        for yaml in [missing.as_str(), blank.as_str()] {
            let error = Config::parse(yaml)
                .err()
                .expect("blank secret_key must fail");
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert!(error.to_string().contains("jwt.secret_key"));
        }

        let invalid_url = example
            .replace("@localhost:3306", "@:3306")
            .replace(&example_secret, "secret-value");
        let error = Config::parse(&invalid_url)
            .err()
            .expect("invalid host must fail");
        assert!(!error.to_string().contains("secret-value"));
    }

    /// 验证 jwt 段省略字段时沿用 FastAPI 示例的默认算法和有效期。
    #[test]
    fn jwt_fields_default_to_the_example_values() {
        let example = include_str!("../config.example.yaml");
        let omitted = example
            .lines()
            .filter(|line| {
                !line.starts_with("  algorithm:")
                    && !line.starts_with("  access_token_expire_minutes:")
            })
            .collect::<Vec<_>>()
            .join("\n");
        let jwt = Config::parse(&omitted).unwrap().jwt;
        assert_eq!(jwt.algorithm, "HS256");
        assert_eq!(jwt.access_token_expire_minutes, 1440);
        assert_eq!(Jwt::default().algorithm, "HS256");
        assert_eq!(Jwt::default().access_token_expire_minutes, 1440);
    }

    /// 验证只读开关沿用 FastAPI 的 readonly.enabled 语义：仅 1 开启，缺省和其他值关闭。
    #[test]
    fn readonly_flag_only_enables_with_one() {
        let example = include_str!("../config.example.yaml");
        let missing = example
            .lines()
            .filter(|line| !line.starts_with("readonly:") && !line.starts_with("  enabled:"))
            .collect::<Vec<_>>()
            .join("\n");
        for yaml in [
            example.to_owned(),
            missing,
            example.replace("enabled: 0", "enabled: 2"),
            example.replace("enabled: 0", "enabled: -1"),
        ] {
            assert!(!Config::parse(&yaml).unwrap().readonly.is_enabled());
        }
        let enabled = example.replace("enabled: 0", "enabled: 1");
        assert!(Config::parse(&enabled).unwrap().readonly.is_enabled());

        for yaml in [
            example.replace("enabled: 0", "enabled: true"),
            example.replace("enabled: 0", "enabled: secret-value"),
            example.replace("enabled: 0", "enable: 1"),
        ] {
            let error = Config::parse(&yaml)
                .err()
                .expect("invalid readonly flag must fail");
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert!(!error.to_string().contains("secret-value"));
        }
    }
}
