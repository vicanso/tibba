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

//! PostgreSQL 连接池创建、URI 脱敏与探活。
//!
//! ## URI 参数（`postgres://user:pass@host:5432/db?k=v`，时长用 humantime，如 `15s` / `60s` / `6h`）
//! | 参数 | 默认 | 说明 |
//! |------|------|------|
//! | `max_connections` | `10` | 连接池最大连接数（2–1000） |
//! | `min_connections` | `0` | 最小保活连接数（0–1000）；`connect()` 启动期仍会预建 1 条连接 |
//! | `connect_timeout` | `15s` | 建连与取连接等待上限（映射到 `sqlx` 的 `acquire_timeout`） |
//! | `idle_timeout` | `60s` | 空闲连接回收超时 |
//! | `max_lifetime` | `6h` | 连接最大存活时间 |
//! | `test_before_acquire` | `true` | 取出空闲连接前是否执行健康检测 |
//! | `slow` | `1s` | 单条 SQL 慢查询 `WARN` 告警阈值；`0s` 表示关闭（兼容别名 `slow_threshold`） |
//! | `acquire_slow` | `2s` | 取连接（含新建握手）慢告警阈值；`0s` 表示关闭（兼容别名 `acquire_slow_threshold`） |
//!
//! 除上述连接池参数外，其余查询参数（如 `sslmode`、`sslrootcert`、`application_name`、
//! `statement-cache-capacity`、`options` 等）会原样保留并透传给 `sqlx`。

use log::LevelFilter;
use serde::Deserialize;
use snafu::{ResultExt, Snafu};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{ConnectOptions, PgPool};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;
use tibba_config::Config;
use tibba_error::Error as BaseError;
use tibba_util::parse_uri;
use tracing::{debug, info};
use url::Url;
use validator::Validate;

/// 该 crate 所有日志事件的 tracing target。
/// 可通过 `RUST_LOG=tibba:sql=info`（或 `debug`）进行过滤。
const LOG_TARGET: &str = "tibba:sql";

#[derive(Debug, Snafu)]
pub enum Error {
    /// SQLx 数据库操作错误，属于基础设施异常。
    #[snafu(display("sqlx error: {source}"))]
    Sqlx {
        #[snafu(source(from(sqlx::Error, Box::new)))]
        source: Box<sqlx::Error>,
    },
    /// 配置字段校验失败（如连接数范围越界等）。
    #[snafu(display("validate error: {source}"))]
    Validate {
        #[snafu(source(from(validator::ValidationErrors, Box::new)))]
        source: Box<validator::ValidationErrors>,
    },
    /// 读取应用配置失败。
    #[snafu(display("config error: {source}"))]
    Config {
        #[snafu(source(from(tibba_config::Error, Box::new)))]
        source: Box<tibba_config::Error>,
    },
    /// 数据库 URI 解析失败。
    #[snafu(display("parse uri error: {source}"))]
    ParseUri {
        #[snafu(source(from(tibba_util::Error, Box::new)))]
        source: Box<tibba_util::Error>,
    },
    /// 数据库配置语义无效（如多主机、零超时或连接数越界）。
    #[snafu(display("invalid database config: {message}"))]
    InvalidConfig { message: &'static str },
}

impl From<Error> for BaseError {
    fn from(val: Error) -> Self {
        let err = match val {
            Error::Sqlx { source } => {
                let status = match source.as_ref() {
                    sqlx::Error::PoolTimedOut | sqlx::Error::PoolClosed => 503,
                    _ => 500,
                };
                BaseError::new(source)
                    .with_sub_category("sqlx")
                    .with_status(status)
                    .with_exception(true)
            }
            Error::Validate { source } => BaseError::new(source)
                .with_sub_category("validate")
                .with_status(500)
                .with_exception(true),
            Error::Config { source } => BaseError::new(source)
                .with_sub_category("config")
                .with_status(500)
                .with_exception(true),
            Error::ParseUri { source } => BaseError::new(source)
                .with_sub_category("parse_uri")
                .with_status(500)
                .with_exception(true),
            Error::InvalidConfig { message } => BaseError::new(message)
                .with_sub_category("invalid_config")
                .with_status(500)
                .with_exception(true),
        };
        err.with_category("sql")
    }
}

type Result<T> = std::result::Result<T, Error>;

/// 数据库连接池配置，字段均通过 URI 查询参数解析后填充。
///
/// `url` 含明文密码，因此不派生 `Debug`：手写实现用 `redacted_url` 顶替，
/// 避免凭据随 `{:?}` 进入日志或错误信息。
#[derive(Clone, Default, Validate)]
#[validate(schema(function = "validate_pool_bounds"))]
pub struct DatabaseConfig {
    /// 实际用于建连的 URL（含密码，已去除连接池查询参数）
    pub url: String,
    /// 密码已替换为 [`PASSWORD_MASK`] 的 URL，仅用于日志输出
    pub redacted_url: String,
    /// 连接池最大连接数（2–1000）
    #[validate(range(min = 2, max = 1000))]
    pub max_connections: u32,
    /// 连接池最小保活连接数（0–1000）
    #[validate(range(min = 0, max = 1000))]
    pub min_connections: u32,
    /// 取得连接的超时时间（含排队等空闲连接与新建连接），映射到 sqlx 的
    /// `acquire_timeout`。此前解析了却从未应用，实际生效的是 sqlx 默认的 30s。
    pub connect_timeout: Duration,
    /// 连接空闲超时时间，超出后连接将被回收
    pub idle_timeout: Duration,
    /// 连接最大存活时间，超出后强制重建
    pub max_lifetime: Duration,
    /// 取出连接前是否先执行健康检测
    pub test_before_acquire: bool,
    /// 单条 SQL 慢查询告警阈值（默认 1s，0 表示关闭）
    pub slow: Duration,
    /// 从连接池获取连接的慢告警阈值（默认 2s，0 表示关闭）
    pub acquire_slow: Duration,
}

impl fmt::Debug for DatabaseConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DatabaseConfig")
            // 用脱敏 URL 顶替含密码的 `url` 字段
            .field("url", &self.redacted_url)
            .field("max_connections", &self.max_connections)
            .field("min_connections", &self.min_connections)
            .field("connect_timeout", &self.connect_timeout)
            .field("idle_timeout", &self.idle_timeout)
            .field("max_lifetime", &self.max_lifetime)
            .field("test_before_acquire", &self.test_before_acquire)
            .field("slow", &self.slow)
            .field("acquire_slow", &self.acquire_slow)
            .finish()
    }
}

fn default_max_connections() -> u32 {
    10
}
fn default_min_connections() -> u32 {
    // `PgPoolOptions::connect` 启动时仍会立即建立 1 条连接（`max(1, min_connections)`）做连通性预检；
    // 设为 `0` 既避免启动期串行建多条跨地域 TLS/SCRAM 连接拖慢冷启动，又允许 Neon 等
    // Serverless Postgres 在空闲超过 `idle_timeout` 后缩容到零（常驻高并发实例可通过 `?min_connections=2` 按需开启）。
    0
}
fn default_connect_timeout() -> Duration {
    // 映射到 `sqlx` 的 `acquire_timeout`，覆盖建池首连的完整握手预算：
    // 跨地域 TCP + TLS 1.3 + 多轮 SCRAM-SHA-256 认证 + Serverless Postgres 冷启动唤醒常需 4–10s，
    // `3s` 会误判为 `PoolTimedOut`。
    Duration::from_secs(15)
}
fn default_idle_timeout() -> Duration {
    Duration::from_secs(60)
}
fn default_max_lifetime() -> Duration {
    Duration::from_secs(6 * 60 * 60)
}
fn default_test_before_acquire() -> bool {
    true
}
fn default_slow() -> Duration {
    Duration::from_secs(1)
}
fn default_acquire_slow() -> Duration {
    Duration::from_secs(2)
}

/// 从 URI 查询字符串反序列化的连接池参数，未设置时使用各自的默认值。
#[derive(Deserialize, Debug, Clone)]
struct DatabaseQuery {
    #[serde(default = "default_max_connections")]
    pub max_connections: u32,
    #[serde(default = "default_min_connections")]
    pub min_connections: u32,
    #[serde(default = "default_connect_timeout")]
    #[serde(with = "humantime_serde")]
    pub connect_timeout: Duration,
    #[serde(default = "default_idle_timeout")]
    #[serde(with = "humantime_serde")]
    pub idle_timeout: Duration,
    #[serde(default = "default_max_lifetime")]
    #[serde(with = "humantime_serde")]
    pub max_lifetime: Duration,
    #[serde(default = "default_test_before_acquire")]
    pub test_before_acquire: bool,
    /// 单条 SQL 慢查询 `WARN` 阈值（省略 → 1s；`0s` → 关闭）。
    #[serde(default = "default_slow")]
    #[serde(with = "humantime_serde")]
    #[serde(alias = "slow_threshold")]
    pub slow: Duration,
    /// 从连接池取连接慢 `WARN` 阈值（省略 → 2s；`0s` → 关闭）。
    #[serde(default = "default_acquire_slow")]
    #[serde(with = "humantime_serde")]
    #[serde(alias = "acquire_slow_threshold")]
    pub acquire_slow: Duration,
}

/// 连接池运行时统计，所有计数器在每次调用 `stat()` 时原子性地读取并重置为 0。
#[derive(Debug, Default)]
pub struct PoolStat {
    /// 自上次读取以来新建的连接数
    connected: AtomicU32,
    /// 自上次读取以来连接被取出（acquire）的次数
    executions: AtomicUsize,
    /// 自上次读取以来所有连接取出前累计的空闲时间（秒）
    idle_for: AtomicU64,
}

impl PoolStat {
    /// 原子性地读取并重置所有计数器，返回 `(新建连接数, 取出次数, 累计空闲秒数)`。
    #[must_use]
    pub fn stat(&self) -> (u32, usize, u64) {
        let connected = self.connected.swap(0, Ordering::Relaxed);
        let executions = self.executions.swap(0, Ordering::Relaxed);
        let idle_for = self.idle_for.swap(0, Ordering::Relaxed);
        (connected, executions, idle_for)
    }
}

/// 本 crate 自己消费的连接池参数名；建连前只剥离这些，其余原样交给 sqlx。
const POOL_PARAMS: &[&str] = &[
    "max_connections",
    "min_connections",
    "connect_timeout",
    "idle_timeout",
    "max_lifetime",
    "test_before_acquire",
    "slow",
    "slow_threshold",
    "acquire_slow",
    "acquire_slow_threshold",
];

/// 从 URL 查询串里**只**剥离连接池参数，保留 Postgres 自身的连接参数。
///
/// 此前是 `url.set_query(None)`——整个查询串一起丢掉，`sslmode=require`、
/// `sslrootcert`、`application_name`、`options` 全部被静默删除。配置了
/// `sslmode=require` 的部署实际以 sqlx 默认的 `prefer` 建连：不校验证书，服务端
/// 不支持 TLS 时直接退回明文，而且没有任何报错或告警。与此前 Redis 的
/// `rediss://` 被硬编码成 `redis://` 是同一类静默降级。
fn strip_pool_params(url: &mut Url) {
    let kept: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| !POOL_PARAMS.contains(&k.as_ref()))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if kept.is_empty() {
        url.set_query(None);
    } else {
        url.query_pairs_mut().clear().extend_pairs(kept);
    }
}

/// 校验数据库连接池与超时配置，错误消息绝不回显原始 URL（防口令泄漏）。
fn validate_pool_bounds(
    config: &DatabaseConfig,
) -> std::result::Result<(), validator::ValidationError> {
    if config.url.trim().len() < 10 {
        return Err(validator::ValidationError::new("database url is too short"));
    }
    if config.min_connections > config.max_connections {
        return Err(validator::ValidationError::new(
            "min_connections must not exceed max_connections",
        ));
    }
    if config.connect_timeout.is_zero() {
        return Err(validator::ValidationError::new(
            "connect_timeout must be greater than zero",
        ));
    }
    if config.idle_timeout.is_zero() {
        return Err(validator::ValidationError::new(
            "idle_timeout must be greater than zero",
        ));
    }
    if config.max_lifetime.is_zero() {
        return Err(validator::ValidationError::new(
            "max_lifetime must be greater than zero",
        ));
    }
    Ok(())
}

/// 脱敏 URL 中替换真实密码的占位符。
const PASSWORD_MASK: &str = "***";

fn is_sensitive_query_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    lower == "password"
        || lower == "sslpassword"
        || lower == "passfile"
        || lower.contains("secret")
        || lower.contains("token")
}

/// 生成日志用的脱敏 URL：遮蔽 userinfo 密码及敏感查询参数（`password`/`sslpassword`/`*secret*`/`*token*`），
/// 并剥离 `#fragment`；无敏感字段则保留连接语义参数（如 `sslmode`）。
fn redact_url(mut url: Url) -> String {
    if url.password().is_some() && url.set_password(Some(PASSWORD_MASK)).is_err() {
        // 带密码的 URL 必然有 host，理论上不会失败；兜底也绝不回退到明文
        return String::from("<unprintable database url>");
    }
    url.set_fragment(None);
    if url.query().is_some() {
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| {
                let val = if is_sensitive_query_key(&k) {
                    PASSWORD_MASK.to_string()
                } else {
                    v.into_owned()
                };
                (k.into_owned(), val)
            })
            .collect();
        url.query_pairs_mut().clear().extend_pairs(pairs);
    }
    url.to_string()
}

/// 从应用配置中解析并校验 `DatabaseConfig`。
/// URL 去除连接池查询参数后用于建连，同时生成一份脱敏副本供日志使用。
fn new_database_config(config: &Config) -> Result<DatabaseConfig> {
    let origin_url = config.get_string("uri").context(ConfigSnafu)?;
    let parsed = parse_uri::<DatabaseQuery>(&origin_url).context(ParseUriSnafu)?;
    if parsed.hosts.len() != 1 {
        return Err(Error::InvalidConfig {
            message: "database uri must specify exactly one host",
        });
    }

    let mut url = parsed.url().context(ParseUriSnafu)?;
    // 只剥离连接池参数；sslmode 等 Postgres 连接参数必须保留，见 strip_pool_params
    strip_pool_params(&mut url);

    let query = &parsed.query;
    let database_config = DatabaseConfig {
        url: url.to_string(),
        redacted_url: redact_url(url),
        max_connections: query.max_connections,
        min_connections: query.min_connections,
        connect_timeout: query.connect_timeout,
        idle_timeout: query.idle_timeout,
        max_lifetime: query.max_lifetime,
        test_before_acquire: query.test_before_acquire,
        slow: query.slow,
        acquire_slow: query.acquire_slow,
    };
    database_config.validate().context(ValidateSnafu)?;
    Ok(database_config)
}

/// 从 `DatabaseConfig` 构造 `PgConnectOptions`，应用单条 SQL 慢查询阈值；`slow = 0` 时关闭。
fn build_connect_options(database_config: &DatabaseConfig) -> Result<PgConnectOptions> {
    let connect_options: PgConnectOptions = database_config.url.parse().context(SqlxSnafu)?;
    Ok(if database_config.slow.is_zero() {
        connect_options.log_slow_statements(LevelFilter::Off, Duration::ZERO)
    } else {
        connect_options.log_slow_statements(LevelFilter::Warn, database_config.slow)
    })
}

/// 根据配置创建并连接 PostgreSQL 连接池。
/// 若提供了 `pool_stat`，则通过 `after_connect` 和 `before_acquire` 钩子
/// 原子性地记录新建连接数、取出次数和连接空闲时间。
pub async fn new_pg_pool(config: &Config, pool_stat: Option<Arc<PoolStat>>) -> Result<PgPool> {
    let database_config = new_database_config(config)?;
    info!(
        target: LOG_TARGET,
        url = database_config.redacted_url,
        slow_ms = database_config.slow.as_millis(),
        acquire_slow_ms = database_config.acquire_slow.as_millis(),
        "connect to database"
    );

    let mut options = PgPoolOptions::new()
        .max_connections(database_config.max_connections)
        .min_connections(database_config.min_connections)
        .acquire_timeout(database_config.connect_timeout)
        .idle_timeout(database_config.idle_timeout)
        .max_lifetime(database_config.max_lifetime)
        .test_before_acquire(database_config.test_before_acquire);
    options = if database_config.acquire_slow.is_zero() {
        options.acquire_slow_level(LevelFilter::Off)
    } else {
        options
            .acquire_slow_level(LevelFilter::Warn)
            .acquire_slow_threshold(database_config.acquire_slow)
    };

    if let Some(pool_stat) = pool_stat {
        let after_connect_pool_stat = pool_stat.clone();
        let before_acquire_pool_stat = pool_stat.clone();
        options = options
            .after_connect(move |_conn, _meta| {
                let stat = after_connect_pool_stat.clone();
                Box::pin(async move {
                    // 新建连接后累加计数并打印日志
                    let connected = stat.connected.fetch_add(1, Ordering::Relaxed) + 1;
                    info!(
                        target: LOG_TARGET,
                        connected,
                        "after connect"
                    );
                    Ok(())
                })
            })
            .before_acquire(move |_conn, meta| {
                let stat = before_acquire_pool_stat.clone();
                Box::pin(async move {
                    // 取出连接前记录空闲时间和连接年龄，便于监控连接复用情况。
                    // 每次取连接（≈ 每条查询）都会触发，用 debug 级别避免生产环境刷屏
                    let idle = meta.idle_for.as_secs();
                    debug!(
                        target: LOG_TARGET,
                        age = meta.age.as_secs(),
                        idle,
                        "before acquire"
                    );
                    stat.executions.fetch_add(1, Ordering::Relaxed);
                    stat.idle_for.fetch_add(idle, Ordering::Relaxed);
                    Ok(true)
                })
            });
    }

    let connect_options = build_connect_options(&database_config)?;
    options
        .connect_with(connect_options)
        .await
        .context(SqlxSnafu)
}

/// readiness 探针用：`SELECT 1` 验证连接池能取到连接且数据库后端可达。
pub async fn ping_db(pool: &PgPool) -> std::result::Result<(), BaseError> {
    sqlx::query("SELECT 1").execute(pool).await.map_err(|e| {
        BaseError::new(e)
            .with_category("sql")
            .with_sub_category("ping")
            .with_status(503)
            .with_exception(true)
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_url_replaces_only_the_password_component() {
        // 密码与端口同为 5432：子串替换会连端口一起改掉，按结构替换不会
        let url = Url::parse("postgres://app:5432@db.internal:5432/tibba").expect("valid url");
        assert_eq!(redact_url(url), "postgres://app:***@db.internal:5432/tibba");
    }

    #[test]
    fn redact_url_keeps_password_free_url_unchanged() {
        let raw = "postgres://app@db.internal:5432/tibba";
        let url = Url::parse(raw).expect("valid url");
        assert_eq!(redact_url(url), raw);
    }

    fn config(uri: &str) -> Config {
        Config::builder()
            .add_toml(format!("uri = \"{uri}\""))
            .build()
            .expect("构造测试配置")
    }

    /// **回归守卫**：Postgres 自身的连接参数（尤其 sslmode）必须保留到建连 URL。
    ///
    /// 此前 `set_query(None)` 把它们和连接池参数一起丢掉，`sslmode=require`
    /// 被静默降级成 sqlx 默认的 `prefer`。
    #[test]
    fn postgres_connection_params_survive_pool_param_stripping() {
        let cfg = new_database_config(&config(
            "postgres://app:pw@db:5432/tibba?sslmode=require&max_connections=20&application_name=tibba&idle_timeout=30s",
        ))
        .expect("解析配置");
        let url = Url::parse(&cfg.url).expect("合法 URL");
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert!(
            pairs.contains(&("sslmode".into(), "require".into())),
            "{pairs:?}"
        );
        assert!(
            pairs.contains(&("application_name".into(), "tibba".into())),
            "{pairs:?}"
        );
        // 连接池参数不得混进建连 URL
        assert!(
            pairs
                .iter()
                .all(|(k, _)| !POOL_PARAMS.contains(&k.as_str())),
            "{pairs:?}"
        );
        // 但仍被正确解析
        assert_eq!(cfg.max_connections, 20);
        assert_eq!(cfg.idle_timeout, Duration::from_secs(30));
    }

    #[test]
    fn url_without_extra_params_has_no_query() {
        let cfg = new_database_config(&config("postgres://app:pw@db:5432/tibba?max_connections=5"))
            .expect("解析配置");
        assert_eq!(cfg.url, "postgres://app:pw@db:5432/tibba");
    }

    #[test]
    fn min_connections_above_max_is_rejected() {
        let err = new_database_config(&config(
            "postgres://app:pw@db:5432/tibba?max_connections=2&min_connections=5",
        ))
        .expect_err("min > max 应当被拒绝");
        assert!(matches!(err, Error::Validate { .. }), "{err}");
    }

    #[test]
    fn debug_output_never_contains_the_password() {
        let config = DatabaseConfig {
            url: "postgres://app:s3cret@db.internal:5432/tibba".into(),
            redacted_url: "postgres://app:***@db.internal:5432/tibba".into(),
            ..Default::default()
        };
        let debug = format!("{config:?}");
        assert!(
            !debug.contains("s3cret"),
            "密码不得出现在 Debug 输出中: {debug}"
        );
        assert!(debug.contains("***"), "应输出脱敏 URL: {debug}");
    }

    #[test]
    fn redact_url_masks_sensitive_query_params_and_fragment() {
        let url = Url::parse(
            "postgres://app@db.internal:5432/tibba?sslmode=require&sslpassword=s3cr3t&token=my_secret_tok#frag",
        )
        .expect("valid url");
        let redacted = redact_url(url);
        assert!(!redacted.contains("s3cr3t"), "{redacted}");
        assert!(!redacted.contains("my_secret_tok"), "{redacted}");
        assert!(!redacted.contains("frag"), "{redacted}");
        assert!(redacted.contains("sslmode=require"), "{redacted}");
        assert!(redacted.contains("sslpassword=***"), "{redacted}");
        assert!(redacted.contains("token=***"), "{redacted}");
    }

    #[test]
    fn zero_timeouts_and_multi_host_are_rejected_without_leaking_url() {
        let err = new_database_config(&config(
            "postgres://app:mysecret@h1:5432,h2:5432/tibba?sslmode=require",
        ))
        .expect_err("多主机应当被拒绝");
        assert!(matches!(err, Error::InvalidConfig { .. }), "{err}");
        assert!(!err.to_string().contains("mysecret"));

        let err = new_database_config(&config(
            "postgres://app:mysecret@db:5432/tibba?connect_timeout=0s",
        ))
        .expect_err("零超时应当被拒绝");
        assert!(matches!(err, Error::Validate { .. }), "{err}");
        assert!(!err.to_string().contains("mysecret"));
    }

    #[test]
    fn sqlx_pool_timeout_maps_to_503() {
        let err = BaseError::from(Error::Sqlx {
            source: Box::new(sqlx::Error::PoolTimedOut),
        });
        assert_eq!(err.status(), 503);
        assert!(err.is_exception());

        let closed = BaseError::from(Error::Sqlx {
            source: Box::new(sqlx::Error::PoolClosed),
        });
        assert_eq!(closed.status(), 503);
        assert!(closed.is_exception());

        let invalid = BaseError::from(Error::InvalidConfig { message: "bad" });
        assert_eq!(invalid.status(), 500);
        assert!(invalid.is_exception());
    }

    #[test]
    fn default_pool_params_and_overrides_are_applied() {
        let defaults =
            new_database_config(&config("postgres://app:pw@db:5432/tibba")).expect("解析默认配置");
        assert_eq!(defaults.max_connections, 10);
        assert_eq!(defaults.min_connections, 0);
        assert_eq!(defaults.connect_timeout, Duration::from_secs(15));
        assert_eq!(defaults.idle_timeout, Duration::from_secs(60));
        assert_eq!(defaults.max_lifetime, Duration::from_secs(6 * 3600));
        assert!(defaults.test_before_acquire);
        assert_eq!(defaults.slow, Duration::from_secs(1));
        assert_eq!(defaults.acquire_slow, Duration::from_secs(2));
        assert!(build_connect_options(&defaults).is_ok());

        let overridden = new_database_config(&config(
            "postgres://app:pw@db:5432/tibba?min_connections=2&connect_timeout=5s&slow=2s&acquire_slow=5s&sslmode=require",
        ))
        .expect("解析覆盖配置");
        assert_eq!(overridden.min_connections, 2);
        assert_eq!(overridden.connect_timeout, Duration::from_secs(5));
        assert_eq!(overridden.slow, Duration::from_secs(2));
        assert_eq!(overridden.acquire_slow, Duration::from_secs(5));
        assert_eq!(
            overridden.url,
            "postgres://app:pw@db:5432/tibba?sslmode=require"
        );
        assert!(build_connect_options(&overridden).is_ok());

        let aliased = new_database_config(&config(
            "postgres://app:pw@db:5432/tibba?slow_threshold=3s&acquire_slow_threshold=6s",
        ))
        .expect("解析别名配置");
        assert_eq!(aliased.slow, Duration::from_secs(3));
        assert_eq!(aliased.acquire_slow, Duration::from_secs(6));
        assert_eq!(aliased.url, "postgres://app:pw@db:5432/tibba");

        let disabled = new_database_config(&config(
            "postgres://app:pw@db:5432/tibba?slow=0s&acquire_slow=0s",
        ))
        .expect("解析零值关闭配置");
        assert!(disabled.slow.is_zero());
        assert!(disabled.acquire_slow.is_zero());
        assert!(build_connect_options(&disabled).is_ok());
    }
}
