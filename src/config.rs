// Copyright 2026 Tree xie.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use axum_extra::extract::cookie::Key;
use ipnet::IpNet;
use serde::Deserialize;
use std::borrow::Cow;
use std::fmt;
use std::sync::OnceLock;
use std::time::Duration;
use tibba_auth::SessionParams;
use tibba_config::{Config, humantime_serde};
use tibba_error::Error;
use tibba_util::{is_development, is_test};
use tracing::info;
use validator::{Validate, ValidationError};

/// 脚手架自带的开发用示例 `basic.secret`（见 configs/default.toml）。
/// 生产环境必须覆盖（`TIBBA_WEB__BASIC__SECRET`），否则启动校验失败。
const DEV_PLACEHOLDER_SECRET: &str = "tibba-dev-insecure-secret-do-not-use-in-production";

/// 本模块所有日志事件的 tracing target。
const LOG_TARGET: &str = "tibba:config";

type Result<T, E = Error> = std::result::Result<T, E>;
static CONFIGS: OnceLock<Config> = OnceLock::new();

fn embedded_config(name: &str) -> Option<&'static str> {
    match name {
        "default.toml" => Some(include_str!("../configs/default.toml")),
        "dev.toml" => Some(include_str!("../configs/dev.toml")),
        "production.toml" => Some(include_str!("../configs/production.toml")),
        "test.toml" => Some(include_str!("../configs/test.toml")),
        _ => None,
    }
}

/// 将配置校验 / 反序列化失败包装为 `tibba_error::Error`（category=config）。
fn config_error(err: impl ToString) -> Error {
    Error::new(err).with_category("config")
}

fn default_commit_id() -> String {
    let raw = include_str!("../configs/commit_id.txt").trim();
    if raw.is_empty() {
        "--".to_string()
    } else {
        raw.to_string()
    }
}

fn redact_secret(value: &str) -> &'static str {
    if value.is_empty() { "" } else { "[REDACTED]" }
}

/// 同时支持 TOML 字符串数组与环境变量逗号分隔列表。
fn deserialize_string_list<'de, D>(deserializer: D) -> std::result::Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct ListVisitor;
    impl<'de> serde::de::Visitor<'de> for ListVisitor {
        type Value = Vec<String>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a sequence of strings or a comma-separated string")
        }

        fn visit_str<E>(self, v: &str) -> std::result::Result<Self::Value, E> {
            Ok(v.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect())
        }

        fn visit_seq<A>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            let mut out = Vec::new();
            while let Some(item) = seq.next_element::<String>()? {
                out.push(item);
            }
            Ok(out)
        }
    }
    deserializer.deserialize_any(ListVisitor)
}

/// 基础应用配置。
#[derive(Clone, Default, Validate, Deserialize)]
pub struct BasicConfig {
    /// 监听地址
    #[validate(custom(function = "tibba_util::x_listen_addr"))]
    pub listen: String,
    /// 最大并发请求数，0 表示不限制
    #[validate(range(max = 100000))]
    pub processing_limit: u32,
    /// 请求超时时间
    #[serde(with = "humantime_serde")]
    pub timeout: Duration,
    /// 应用密钥（签名登录挑战与应用凭证加解密密钥，生产禁止用示例值）
    #[validate(length(min = 32), custom(function = "validate_basic_secret"))]
    pub secret: String,
    /// 可选密码哈希全局 pepper，配置后会在启动期注入 `tibba_crypto::PasswordPolicy`。
    #[serde(default)]
    pub password_pepper: Option<String>,
    /// API 路由前缀
    pub prefix: Option<String>,
    /// Git commit ID
    #[serde(default = "default_commit_id")]
    pub commit_id: String,
    /// 生产 CORS 来源白名单（生产环境必须非空）
    #[serde(default)]
    pub cors_allow_origins: Vec<String>,
    /// 是否允许跨域携带凭证
    #[serde(default)]
    pub cors_allow_credentials: bool,
    /// 启动时授予超级管理员角色的账号列表（幂等）
    #[serde(default)]
    pub super_admins: Vec<String>,
    /// Prometheus `/metrics` 接口抓取密钥（`Authorization: Bearer <token>`）；生产推荐设置
    #[serde(default)]
    pub metrics_token: Option<String>,
    /// 显式声明的可信反向代理 CIDR/IP 列表（默认空，只认 TCP 对端 IP）
    #[serde(default, deserialize_with = "deserialize_string_list")]
    #[validate(custom(function = "validate_trusted_proxies"))]
    pub trusted_proxies: Vec<String>,
}

impl fmt::Debug for BasicConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BasicConfig")
            .field("listen", &self.listen)
            .field("processing_limit", &self.processing_limit)
            .field("timeout", &self.timeout)
            .field("secret", &redact_secret(&self.secret))
            .field(
                "password_pepper",
                &self.password_pepper.as_deref().map(redact_secret),
            )
            .field("prefix", &self.prefix)
            .field("commit_id", &self.commit_id)
            .field("cors_allow_origins", &self.cors_allow_origins)
            .field("cors_allow_credentials", &self.cors_allow_credentials)
            .field("super_admins", &self.super_admins)
            .field(
                "metrics_token",
                &self.metrics_token.as_deref().map(redact_secret),
            )
            .field("trusted_proxies", &self.trusted_proxies)
            .finish()
    }
}

impl BasicConfig {
    /// 将 `listen` 配置归一化为可直接用于 `TcpListener::bind` 的地址；
    /// 将 `:port` 简写补齐为 `0.0.0.0:port`。
    #[must_use]
    pub fn bind_addr(&self) -> Cow<'_, str> {
        if let Some(port) = self.listen.strip_prefix(':') {
            Cow::Owned(format!("0.0.0.0:{port}"))
        } else {
            Cow::Borrowed(&self.listen)
        }
    }

    /// 将 `trusted_proxies` 解析为归一化后的 `IpNet` 列表。
    pub fn trusted_proxy_nets(&self) -> Result<Vec<IpNet>> {
        self.trusted_proxies
            .iter()
            .map(|item| tibba_util::parse_ip_net(item).map_err(config_error))
            .collect()
    }
}

fn default_user_rate_limit() -> i64 {
    600
}

fn default_app_rate_limit() -> i64 {
    1200
}

fn default_anonymous_rate_limit() -> i64 {
    120
}

/// API 主体维度限流配置（每分钟请求数，0 表示不限制）。
#[derive(Debug, Clone, Copy, Deserialize, Validate)]
pub struct RateLimitConfig {
    #[serde(default = "default_user_rate_limit")]
    #[validate(range(min = 0))]
    pub user: i64,
    #[serde(default = "default_app_rate_limit")]
    #[validate(range(min = 0))]
    pub app: i64,
    #[serde(default = "default_anonymous_rate_limit")]
    #[validate(range(min = 0))]
    pub anonymous: i64,
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            user: default_user_rate_limit(),
            app: default_app_rate_limit(),
            anonymous: default_anonymous_rate_limit(),
        }
    }
}

static RATE_LIMIT_CONFIG: OnceLock<RateLimitConfig> = OnceLock::new();

fn new_rate_limit_config(config: &Config) -> Result<RateLimitConfig> {
    let rate_limit = config.try_deserialize::<RateLimitConfig>()?;
    rate_limit.validate().map_err(config_error)?;
    Ok(rate_limit)
}

/// 返回全局初始化的 `[rate_limit]` 配置；测试或配置加载前未初始化时返回 panic。
pub fn must_get_rate_limit_config() -> RateLimitConfig {
    *RATE_LIMIT_CONFIG
        .get()
        .unwrap_or_else(|| panic!("rate_limit config not initialized"))
}

fn default_job_concurrency() -> usize {
    4
}

/// 异步任务队列 worker 配置。
#[derive(Debug, Clone, Copy, Deserialize, Validate)]
pub struct JobConfig {
    #[serde(default = "default_job_concurrency")]
    #[validate(range(min = 1, max = 256))]
    pub concurrency: usize,
}

impl Default for JobConfig {
    fn default() -> Self {
        Self {
            concurrency: default_job_concurrency(),
        }
    }
}

static JOB_CONFIG: OnceLock<JobConfig> = OnceLock::new();

fn new_job_config(config: &Config) -> Result<JobConfig> {
    let job_config = config.try_deserialize::<JobConfig>()?;
    job_config.validate().map_err(config_error)?;
    Ok(job_config)
}

/// 返回全局初始化的 `[job]` 配置；未初始化时 panic。
pub fn must_get_job_config() -> JobConfig {
    *JOB_CONFIG
        .get()
        .unwrap_or_else(|| panic!("job config not initialized"))
}

static BASIC_CONFIG: OnceLock<BasicConfig> = OnceLock::new();

fn validate_trusted_proxies(proxies: &[String]) -> std::result::Result<(), ValidationError> {
    for item in proxies {
        if tibba_util::parse_ip_net(item).is_err() {
            return Err(ValidationError::new("invalid trusted proxy cidr"));
        }
    }
    Ok(())
}

/// 校验 basic.secret：生产环境禁止使用脚手架自带的开发示例值。
fn validate_basic_secret(secret: &str) -> Result<(), ValidationError> {
    if !is_development() && !is_test() && secret == DEV_PLACEHOLDER_SECRET {
        return Err(ValidationError::new(
            "basic.secret must be overridden in production (set TIBBA_WEB__BASIC__SECRET)",
        ));
    }
    Ok(())
}

fn new_basic_config(config: &Config) -> Result<BasicConfig> {
    let basic_config = config.try_deserialize::<BasicConfig>()?;
    basic_config.validate().map_err(config_error)?;
    Ok(basic_config)
}

fn validate_session_ttl(ttl: &Duration) -> Result<(), ValidationError> {
    if ttl.as_secs() < 60 {
        return Err(ValidationError::new("session ttl is too short"));
    }
    if ttl.as_secs() > 2592000 {
        return Err(ValidationError::new("session ttl is too long"));
    }
    Ok(())
}

fn default_session_renewal() -> u8 {
    52
}

#[derive(Clone, Default, Validate, Deserialize)]
pub struct SessionConfig {
    #[serde(with = "humantime_serde")]
    #[validate(custom(function = "validate_session_ttl"))]
    pub ttl: Duration,
    #[validate(length(min = 64))]
    pub secret: String,
    #[validate(length(min = 1, max = 64))]
    pub cookie: String,
    #[serde(default = "default_session_renewal")]
    #[validate(range(min = 1, max = 52))]
    pub max_renewal: u8,
}

impl fmt::Debug for SessionConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionConfig")
            .field("ttl", &self.ttl)
            .field("secret", &redact_secret(&self.secret))
            .field("cookie", &self.cookie)
            .field("max_renewal", &self.max_renewal)
            .finish()
    }
}

static SESSION_CONFIG: OnceLock<SessionConfig> = OnceLock::new();

fn new_session_config(config: &Config) -> Result<SessionConfig> {
    let session_config = config.try_deserialize::<SessionConfig>()?;
    session_config.validate().map_err(config_error)?;
    Ok(session_config)
}

pub fn get_session_params() -> Result<SessionParams> {
    let session_config = SESSION_CONFIG
        .get()
        .unwrap_or_else(|| panic!("session config not initialized"));
    let key = Key::try_from(session_config.secret.as_bytes()).map_err(config_error)?;
    Ok(SessionParams::new(key)
        .with_cookie(session_config.cookie.clone())
        .with_ttl(session_config.ttl.as_secs() as i64)
        .with_max_renewal(session_config.max_renewal))
}

fn load_config() -> Result<&'static Config> {
    if let Some(config) = CONFIGS.get() {
        return Ok(config);
    }
    // default.toml 打底，{ENV}.toml 覆盖，dev 下加载 .env.local，真实环境变量 TIBBA_WEB__ 优先级最高
    let mut builder = Config::builder().with_env_prefix("TIBBA_WEB");
    if is_development() {
        if std::path::Path::new(".env.local").exists() {
            info!(target: LOG_TARGET, "load dotenv from .env.local");
        }
        builder = builder.add_optional_dotenv_file(".env.local");
    }
    for name in ["default.toml", &format!("{}.toml", tibba_util::get_env())] {
        let data =
            embedded_config(name).ok_or_else(|| config_error(format!("{name} not found")))?;
        info!(target: LOG_TARGET, "load config from {name}");
        builder = builder.add_toml(data);
    }
    let config = builder.build()?;
    let _ = CONFIGS.set(config);
    CONFIGS
        .get()
        .ok_or_else(|| config_error("config not initialized"))
}

pub fn must_get_config() -> &'static Config {
    CONFIGS
        .get()
        .unwrap_or_else(|| panic!("config not initialized"))
}

pub fn must_get_basic_config() -> &'static BasicConfig {
    BASIC_CONFIG
        .get()
        .unwrap_or_else(|| panic!("basic config not initialized"))
}

/// 显式初始化所有应用配置段与全局安全策略；由 `main.rs` 在启动期调用。
pub fn init_config() -> Result<()> {
    let app_config = load_config()?;

    let basic_config = new_basic_config(&app_config.sub_config("basic"))?;
    BASIC_CONFIG
        .set(basic_config)
        .map_err(|_| config_error("basic config init failed"))?;
    if let Some(pepper) = must_get_basic_config()
        .password_pepper
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        let policy = tibba_crypto::PasswordPolicy::default().with_pepper(pepper.as_bytes());
        tibba_crypto::init_global_password_policy(policy).map_err(config_error)?;
    }

    let session_config = new_session_config(&app_config.sub_config("session"))?;
    SESSION_CONFIG
        .set(session_config)
        .map_err(|_| config_error("session config init failed"))?;

    let rate_limit_config = new_rate_limit_config(&app_config.sub_config("rate_limit"))?;
    RATE_LIMIT_CONFIG
        .set(rate_limit_config)
        .map_err(|_| config_error("rate_limit config init failed"))?;

    let job_config = new_job_config(&app_config.sub_config("job"))?;
    JOB_CONFIG
        .set(job_config)
        .map_err(|_| config_error("job config init failed"))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_config_bind_addr_and_listen_validation() {
        let mut cfg = BasicConfig {
            listen: ":5000".to_string(),
            processing_limit: 100,
            timeout: Duration::from_secs(30),
            secret: "01234567890123456789012345678901".to_string(),
            ..Default::default()
        };
        assert_eq!(cfg.bind_addr(), "0.0.0.0:5000");
        assert!(cfg.validate().is_ok());

        cfg.listen = "127.0.0.1:5000".to_string();
        assert_eq!(cfg.bind_addr(), "127.0.0.1:5000");
        assert!(cfg.validate().is_ok());

        cfg.listen = "not-an-addr".to_string();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn configs_redact_secrets_in_debug() {
        let basic = BasicConfig {
            listen: "127.0.0.1:5000".to_string(),
            secret: "super-basic-secret-0123456789012345".to_string(),
            password_pepper: Some("super-pepper-value".to_string()),
            metrics_token: Some("super-metrics-secret".to_string()),
            ..Default::default()
        };
        let basic_dbg = format!("{basic:?}");
        assert!(!basic_dbg.contains("super-basic-secret"), "{basic_dbg}");
        assert!(!basic_dbg.contains("super-pepper-value"), "{basic_dbg}");
        assert!(!basic_dbg.contains("super-metrics-secret"), "{basic_dbg}");
        assert!(basic_dbg.contains("[REDACTED]"), "{basic_dbg}");

        let session = SessionConfig {
            ttl: Duration::from_secs(3600),
            secret: "session-secret-0123456789".to_string(),
            cookie: "sid".to_string(),
            max_renewal: 10,
        };
        let session_dbg = format!("{session:?}");
        assert!(!session_dbg.contains("session-secret"), "{session_dbg}");
        assert!(session_dbg.contains("[REDACTED]"), "{session_dbg}");
    }

    #[test]
    fn trusted_proxies_validation_and_env_parsing() {
        let valid = BasicConfig {
            listen: "127.0.0.1:5000".to_string(),
            secret: "01234567890123456789012345678901".to_string(),
            trusted_proxies: vec!["10.0.0.0/24".to_string(), "192.168.1.10".to_string()],
            ..Default::default()
        };
        assert!(valid.validate().is_ok());
        assert_eq!(valid.trusted_proxy_nets().expect("nets").len(), 2);

        let invalid = BasicConfig {
            listen: "127.0.0.1:5000".to_string(),
            secret: "01234567890123456789012345678901".to_string(),
            trusted_proxies: vec!["not-a-cidr".to_string()],
            ..Default::default()
        };
        assert!(invalid.validate().is_err());

        // 逗号分隔字符串（模拟环境变量覆盖）
        let cfg = Config::builder()
            .add_toml(
                r#"
[basic]
listen = "127.0.0.1:5000"
processing_limit = 100
timeout = "30s"
secret = "01234567890123456789012345678901"
trusted_proxies = "10.0.0.0/24, 172.16.0.1"
"#,
            )
            .build()
            .expect("config");
        let parsed = new_basic_config(&cfg.sub_config("basic")).expect("deserialize");
        assert_eq!(parsed.trusted_proxies, vec!["10.0.0.0/24", "172.16.0.1"]);
    }
}
