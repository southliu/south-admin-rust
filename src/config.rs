use std::{fs, io};

use serde::Deserialize;
use sqlx::mysql::MySqlConnectOptions;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub database: Database,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Database {
    host: String,
    port: u16,
    username: String,
    password: String,
    database: String,
}

impl Config {
    pub fn load() -> io::Result<Self> {
        let yaml = fs::read_to_string("config.yaml").map_err(|error| {
            io::Error::new(
                error.kind(),
                "无法读取 config.yaml，请在运行目录创建该文件，可参考 config.example.yaml",
            )
        })?;
        Self::parse(&yaml)
    }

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
        let database = &config.database;
        if database.host.trim().is_empty()
            || database.username.trim().is_empty()
            || database.database.trim().is_empty()
            || database.port == 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "config.yaml 中数据库 host、username、database 不能为空，port 必须为 1–65535",
            ));
        }
        Ok(config)
    }
}

impl Database {
    pub fn connect_options(&self) -> MySqlConnectOptions {
        MySqlConnectOptions::new()
            .host(&self.host)
            .port(self.port)
            .username(&self.username)
            .password(&self.password)
            .database(&self.database)
    }
}

#[cfg(test)]
mod tests {
    use super::Config;

    #[test]
    fn invalid_config_errors_do_not_expose_values() {
        for yaml in [
            "database: {host: secret-value}",
            "database: {password: [secret-value]}",
            "database: {password: 'secret-value}",
            "secret-value: unexpected",
        ] {
            let error = Config::parse(yaml).err().expect("invalid config must fail");
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
            assert!(!error.to_string().contains("secret-value"));
        }
    }

    #[test]
    fn rejects_empty_connection_fields_and_invalid_ports() {
        let example = include_str!("../config.example.yaml");
        for yaml in [
            example.replace("'127.0.0.1'", "''"),
            example.replace("'south_admin'", "' '"),
            example.replace("3306", "0"),
            example.replace("3306", "65536"),
        ] {
            assert!(Config::parse(&yaml).is_err());
        }
    }

    #[test]
    fn accepts_example_and_literal_passwords() {
        let example = include_str!("../config.example.yaml");
        let example_password = Config::parse(example).unwrap().database.password;
        let password = "p@ss:#/% word";
        let yaml = example.replace(&example_password, password);
        let config = Config::parse(&yaml).unwrap();
        assert_eq!(config.database.password, password);
        assert!(Config::parse(&example.replace(&example_password, "")).is_ok());
    }
}
