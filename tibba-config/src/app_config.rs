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

use super::{
    BuildSnafu, ConflictingSecretSnafu, DotenvFileSnafu, DotenvFileTooLargeSnafu,
    EmptySecretFileSnafu, Error, InvalidByteSizeSnafu, ParseSizeSnafu, ReadSnafu, SecretFileSnafu,
    SecretFileTooLargeSnafu,
};
use config::{Config as RawConfig, Environment, File, FileFormat, Map, Source, Value, ValueKind};
use parse_size::parse_size;
use serde::Deserialize;
use snafu::{ResultExt, ensure};
use std::borrow::Cow;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type Result<T> = std::result::Result<T, Error>;

/// 环境变量层级分隔符。
///
/// 用 `__` 而非单 `_`：后者会把 `llm_api_key` 这类含下划线的字段名误拆成
/// `llm.api.key`，导致配置读不到。
const ENV_SEPARATOR: &str = "__";

/// 密钥文件环境变量的后缀，见 [`ConfigBuilder::with_env_prefix`]。
const SECRET_FILE_SUFFIX: &str = "_FILE";

/// 单个密钥文件读取字节上限：64 KiB，防止误挂载大文件或特殊设备导致启动期 OOM。
const MAX_SECRET_FILE_BYTES: usize = 64 * 1024;

/// 仅当 `file_key` 按 ASCII 大小写不敏感匹配 `<pattern_prefix><non_empty_key>_FILE`
/// 时，返回去掉 `_FILE` 后缀后的目标配置键名。
fn strip_secret_file_key<'a>(file_key: &'a str, pattern_prefix: &str) -> Option<&'a str> {
    let prefix_len = pattern_prefix.len();
    let suffix_len = SECRET_FILE_SUFFIX.len();
    if file_key.len() <= prefix_len + suffix_len {
        return None;
    }
    let head = file_key.get(..prefix_len)?;
    let tail = file_key.get(file_key.len() - suffix_len..)?;
    if !head.eq_ignore_ascii_case(pattern_prefix) || !tail.eq_ignore_ascii_case(SECRET_FILE_SUFFIX)
    {
        return None;
    }
    let target_key = file_key.get(..file_key.len() - suffix_len)?;
    if target_key.get(prefix_len..).is_none_or(str::is_empty) {
        return None;
    }
    Some(target_key)
}

/// 把 `X_FILE=<路径>` 展开成 `X=<文件内容>`。
///
/// # 为什么需要这个
/// 环境变量是**进程可见**的：`kubectl describe pod`、`docker inspect`、
/// `/proc/<pid>/environ` 都能看到，而且会被所有子进程继承。而 K8s Secret 与
/// Docker secret 的原生投递方式是**挂载成文件**。`*_FILE` 就是在这两者之间搭桥，
/// 也是 postgres / mysql / redis 官方镜像通行的约定。
///
/// # 匹配规则
/// 与 config-rs 的 `Environment` 保持一致：键名按 ASCII 大小写不敏感比较，
/// 不在 `to_lowercase()` 后按原长度做切片，避免非 ASCII 环境变量触发越界。
/// 只处理带本配置前缀且键名非空的变量；展开后清除原 `*_FILE` 键，避免污染
/// `#[serde(deny_unknown_fields)]` 配置结构体。
///
/// # 取值处理
/// 限制单文件最大 [`MAX_SECRET_FILE_BYTES`] 字节并用 `Zeroizing` 托管缓冲区；
/// 去掉**末尾**换行（`\n` / `\r\n`），其余空白原样保留。
fn expand_secret_files(
    raw: Map<String, String>,
    prefix: &str,
    separator: &str,
) -> Result<Map<String, String>> {
    let pattern_prefix = format!("{prefix}{separator}");

    let mut expanded = raw.clone();
    for (file_key, path) in &raw {
        let Some(target_key) = strip_secret_file_key(file_key, &pattern_prefix) else {
            continue;
        };
        // 移除原 `*_FILE` 变量，避免 config-rs 将 `<key>_file` 透传给反序列化结构体
        expanded.remove(file_key);
        // 与 config-rs `ignore_empty(true)` 对齐：空 `*_FILE` 视作未设置
        if path.is_empty() {
            continue;
        }

        // 大小写不敏感地检查同名直接变量或其他 `*_FILE` 冲突；空直接变量不构成冲突
        if let Some((conflict_key, _)) = raw.iter().find(|(k, v)| {
            !v.is_empty()
                && ((k.as_str() != file_key.as_str() && k.eq_ignore_ascii_case(file_key))
                    || k.eq_ignore_ascii_case(target_key))
        }) {
            return ConflictingSecretSnafu {
                key: conflict_key.clone(),
                file_key: file_key.clone(),
            }
            .fail();
        }

        // 若存在大小写不同的空直接变量，从 expanded 清除以免覆盖密钥文件取值
        let empty_direct_keys: Vec<String> = expanded
            .iter()
            .filter(|(k, v)| v.is_empty() && k.eq_ignore_ascii_case(target_key))
            .map(|(k, _)| k.clone())
            .collect();
        for k in empty_direct_keys {
            expanded.remove(&k);
        }

        let mut file = std::fs::File::open(path).context(SecretFileSnafu {
            key: target_key.to_string(),
            path: path.clone(),
        })?;
        let mut buf = zeroize::Zeroizing::new(Vec::new());
        file.by_ref()
            .take(MAX_SECRET_FILE_BYTES as u64 + 1)
            .read_to_end(&mut buf)
            .context(SecretFileSnafu {
                key: target_key.to_string(),
                path: path.clone(),
            })?;
        ensure!(
            buf.len() <= MAX_SECRET_FILE_BYTES,
            SecretFileTooLargeSnafu {
                key: target_key.to_string(),
                path: path.clone(),
                limit: MAX_SECRET_FILE_BYTES,
            }
        );

        let text = match std::str::from_utf8(&buf) {
            Ok(s) => s,
            Err(err) => {
                return Err(Error::SecretFile {
                    key: target_key.to_string(),
                    path: path.clone(),
                    source: std::io::Error::new(std::io::ErrorKind::InvalidData, err),
                });
            }
        };
        let value = text.trim_end_matches(['\n', '\r']).to_string();
        ensure!(
            !value.is_empty(),
            EmptySecretFileSnafu {
                key: target_key.to_string(),
                path: path.clone(),
            }
        );
        expanded.insert(target_key.to_string(), value);
    }
    Ok(expanded)
}

/// 剥离未加引号值中的行尾注释：仅当 `#` 前紧跟空白字符时才视作注释起点，
/// 避免误伤 URL `#fragment` 或密码中紧邻字符的 `#`。
fn strip_unquoted_comment(value: &str) -> &str {
    let bytes = value.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'#' && idx > 0 && bytes[idx - 1].is_ascii_whitespace() {
            return &value[..idx];
        }
    }
    value
}

fn parse_quoted_dotenv_value(
    trimmed: &str,
    quote: char,
    path_str: &str,
    line_no: usize,
) -> Result<String> {
    let rest = &trimmed[quote.len_utf8()..];
    let mut out = String::new();
    let mut chars = rest.char_indices();
    let mut closed_at = None;

    while let Some((idx, ch)) = chars.next() {
        if quote == '"' && ch == '\\' {
            let Some((_, escaped)) = chars.next() else {
                return Err(Error::InvalidDotenvLine {
                    path: path_str.to_string(),
                    line: line_no,
                });
            };
            match escaped {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
            continue;
        }
        if ch == quote {
            closed_at = Some(idx + ch.len_utf8());
            break;
        }
        out.push(ch);
    }

    let Some(end_idx) = closed_at else {
        return Err(Error::InvalidDotenvLine {
            path: path_str.to_string(),
            line: line_no,
        });
    };
    let trailing = rest[end_idx..].trim_start();
    if !trailing.is_empty() && !trailing.starts_with('#') {
        return Err(Error::InvalidDotenvLine {
            path: path_str.to_string(),
            line: line_no,
        });
    }
    Ok(out)
}

fn parse_dotenv_value(raw_val: &str, path_str: &str, line_no: usize) -> Result<String> {
    let trimmed = raw_val.trim();
    if trimmed.starts_with('\'') {
        parse_quoted_dotenv_value(trimmed, '\'', path_str, line_no)
    } else if trimmed.starts_with('"') {
        parse_quoted_dotenv_value(trimmed, '"', path_str, line_no)
    } else {
        Ok(strip_unquoted_comment(trimmed).trim_end().to_string())
    }
}

fn load_single_dotenv_file(path: &Path, vars: &mut Map<String, String>) -> Result<()> {
    let path_str = path.to_string_lossy().into_owned();
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(source) => {
            return Err(Error::DotenvFile {
                path: path_str,
                source,
            });
        }
    };

    let mut buf = zeroize::Zeroizing::new(Vec::new());
    file.by_ref()
        .take(MAX_SECRET_FILE_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .context(DotenvFileSnafu {
            path: path_str.clone(),
        })?;
    ensure!(
        buf.len() <= MAX_SECRET_FILE_BYTES,
        DotenvFileTooLargeSnafu {
            path: path_str,
            limit: MAX_SECRET_FILE_BYTES,
        }
    );

    let text = match std::str::from_utf8(&buf) {
        Ok(s) => s,
        Err(err) => {
            return Err(Error::DotenvFile {
                path: path_str,
                source: std::io::Error::new(std::io::ErrorKind::InvalidData, err),
            });
        }
    };
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);

    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim_end_matches('\r').trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line
            .strip_prefix("export")
            .and_then(|rest| rest.strip_prefix(|c: char| c.is_ascii_whitespace()))
            .map(str::trim_start)
            .unwrap_or(line);

        let Some((raw_key, raw_val)) = line.split_once('=') else {
            return Err(Error::InvalidDotenvLine {
                path: path_str,
                line: line_no,
            });
        };
        let key = raw_key.trim();
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(Error::InvalidDotenvLine {
                path: path_str,
                line: line_no,
            });
        }

        let value = parse_dotenv_value(raw_val, &path_str, line_no)?;
        vars.insert(key.to_string(), value);
    }

    Ok(())
}

/// 按顺序读取可选的 `.env` 文件列表（不存在时静默跳过），后加入的文件覆盖前者。
fn load_optional_dotenv_files(paths: &[PathBuf]) -> Result<Map<String, String>> {
    let mut vars = Map::new();
    for path in paths {
        load_single_dotenv_file(path, &mut vars)?;
    }
    Ok(vars)
}

/// 应用配置，封装底层 `config::Config`，提供命名空间与便捷读取方法。
///
/// 由 [`Config::builder`] 构造；环境变量前缀只在构造期用于装配 `Environment`
/// source，之后烘焙进 `settings`，不在实例上保留——这样可省一次 `String` clone
/// （在 [`Self::sub_config`] 内）并缩小 struct 体积。
#[derive(Clone, Default)]
pub struct Config {
    /// 子配置前缀，用于隔离不同模块的配置命名空间。
    prefix: String,
    /// 已烘焙的配置树，`Arc` 共享。
    ///
    /// 用 `Arc` 而非直接持有：`config::Config` 内部是完整的 `Map<String, Value>`
    /// 配置树，[`Config::sub_config`] 每调一次就要整棵深拷贝一遍。各模块在初始化
    /// 时普遍 `sub_config("redis")` / `sub_config("database")` 这样切命名空间，
    /// 换成引用计数后这些调用只增减一个计数。配置树构建后只读，共享安全。
    settings: Arc<RawConfig>,
}

/// 手写 `Debug` 而非 derive：`settings` 持有完整配置树，内含数据库口令、
/// 第三方 API key 等凭据。derive 出来的 `{:?}` 会把它们原样打进日志或 panic
/// 回溯——而 `Config` 常被塞进各模块的 struct 里，一次上层 derive 就会连带泄漏。
/// 这里只暴露命名空间前缀与条目数，凭据一律不出现。
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Config")
            .field("prefix", &self.prefix)
            .field("settings", &"<redacted>")
            .finish()
    }
}

/// [`Config`] 的构造器：TOML 源可追加多份，环境变量覆盖为可选项。
///
/// ```ignore
/// let config = Config::builder()
///     .add_toml(default_toml)
///     .add_toml(env_toml)
///     .with_env_prefix("TIBBA_WEB")
///     .build()?;
/// ```
#[derive(Default)]
pub struct ConfigBuilder {
    /// TOML 源，按加入顺序生效，后者覆盖前者。
    sources: Vec<String>,
    /// 可选 `.env` 文件路径，按加入顺序加载（后加入覆盖前者，优先级低于真实环境变量）。
    dotenv_files: Vec<PathBuf>,
    /// 环境变量前缀；`None` 表示不挂载环境变量源。
    env_prefix: Option<String>,
    /// 环境变量层级分隔符，`None` 时取 [`ENV_SEPARATOR`]。
    env_separator: Option<String>,
    /// 环境变量切分层级上限，`None` 时按全部分隔符切分。
    env_max_splits: Option<usize>,
}

/// 同 [`Config`] 的 `Debug`，且泄漏面更大：`sources` 存的是**原始 TOML 全文**，
/// derive 会把整份配置（含明文口令）打出来。构造期的错误处理最容易顺手
/// `{builder:?}`，故只输出源的数量与环境变量前缀，正文一律不出现。
impl std::fmt::Debug for ConfigBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConfigBuilder")
            .field(
                "sources",
                &format_args!("<{} redacted>", self.sources.len()),
            )
            .field("dotenv_files", &self.dotenv_files)
            .field("env_prefix", &self.env_prefix)
            .field("env_separator", &self.env_separator)
            .field("env_max_splits", &self.env_max_splits)
            .finish()
    }
}

impl ConfigBuilder {
    /// 追加一份 TOML 配置源；后加入的覆盖先加入的，空串忽略。
    #[must_use]
    pub fn add_toml(mut self, data: impl Into<String>) -> Self {
        let data = data.into();
        if !data.is_empty() {
            self.sources.push(data);
        }
        self
    }

    /// 追加一个可选的 `.env` 文件源（文件不存在时静默跳过，需配合 [`Self::with_env_prefix`] 生效）。
    ///
    /// 由应用内直接解析而非交给 shell `source`，即使 URL 中含未加引号的 `&` / `?` / `$`
    /// 也不会被 shell 拆成后台子命令；优先级低于真实进程环境变量，高于 TOML 源。
    #[must_use]
    pub fn add_optional_dotenv_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.dotenv_files.push(path.into());
        self
    }

    /// 设置环境变量前缀，优先级高于所有 TOML 源。
    ///
    /// 例如前缀 `TIBBA_WEB` 时，`TIBBA_WEB__DATABASE__HOST` 覆盖 `database.host`，
    /// `TIBBA_WEB__EMAIL__API_KEY` 覆盖 `email.api_key`（单 `_` 是字段名的一部分）。
    ///
    /// 不调用本方法则**完全不挂载**环境变量源。空串等同于不设置。
    ///
    /// # 密钥从文件读取：`*_FILE`
    /// 任意配置项都可以改用 `<变量名>_FILE=<路径>` 的形式，值取自该文件的内容：
    ///
    /// ```text
    /// TIBBA_WEB__DATABASE__URI_FILE=/run/secrets/db_uri
    /// TIBBA_WEB__SESSION__SECRET_FILE=/run/secrets/session_secret
    /// ```
    ///
    /// 这不是可有可无的便利。环境变量是**进程可见**的——`kubectl describe pod`、
    /// `docker inspect`、`/proc/<pid>/environ` 都能读到，并且会被每一个子进程
    /// 继承；而 K8s Secret 与 Docker secret 的原生投递方式恰恰是挂载成文件。
    /// 同一套约定在 postgres / mysql / redis 官方镜像里已经用了很多年。
    ///
    /// 三条 fail-fast 规则（都属于部署失误，宁可起不来也不要带病运行）：
    /// - 文件读不出来 → [`Error::SecretFile`]（否则会静默回落到 TOML 里的占位口令）
    /// - 文件内容为空 → [`Error::EmptySecretFile`]
    /// - 同时设了 `X` 与 `X_FILE` → [`Error::ConflictingSecret`]
    ///
    /// 文件内容会去掉**末尾**换行（`echo "x" > f` 会带一个），其余字节原样保留。
    #[must_use]
    pub fn with_env_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.env_prefix = Some(prefix.into());
        self
    }

    /// 自定义环境变量层级分隔符，默认 [`ENV_SEPARATOR`]（`__`）。
    #[must_use]
    pub fn with_env_separator(mut self, separator: impl Into<String>) -> Self {
        self.env_separator = Some(separator.into());
        self
    }

    /// 限制环境变量剥离前缀后按分隔符切分的次数上限。
    ///
    /// 适用于严格两层配置（第一层段名不含分隔符、第二层字段允许保留分隔符）：
    /// 例如配合 `with_env_prefix("TIBBA_WEB").with_env_separator("_").with_env_max_splits(1)`，
    /// `TIBBA_WEB_BASIC_PASSWORD_PEPPER` 会映射为 `basic.password_pepper`。
    #[must_use]
    pub fn with_env_max_splits(mut self, max_splits: usize) -> Self {
        self.env_max_splits = Some(max_splits);
        self
    }

    /// 构建配置。
    pub fn build(self) -> Result<Config> {
        self.build_with_env(None)
    }

    /// 内部构建入口。`env_source` 为 `Some` 时以给定映射替代进程环境变量，
    /// 供单测使用——`std::env::set_var` 在多线程 test binary 中与其它线程读环境变量
    /// 存在竞态（Rust 2024 已将其标记为 `unsafe`），这里绕开。
    fn build_with_env(self, env_source: Option<Map<String, String>>) -> Result<Config> {
        let mut builder = RawConfig::builder();
        for data in &self.sources {
            builder = builder.add_source(File::from_str(data, FileFormat::Toml));
        }

        // 空前缀不能直接透传：config-rs 会把 prefix_pattern 算成分隔符本身（`__`），
        // 等于要求所有环境变量以 `__` 开头，覆盖能力静默失效。故空前缀直接不挂该源。
        if let Some(prefix) = self.env_prefix.filter(|p| !p.is_empty()) {
            let separator = self.env_separator.as_deref().unwrap_or(ENV_SEPARATOR);
            // 自行物化环境映射，而不是让 config-rs 去读：`*_FILE` 的展开必须发生在
            // config-rs 看到这批变量**之前**。
            //
            // 用 vars_os 而非 vars：后者遇到非 UTF-8 的环境变量会 panic，而那与本
            // 进程的配置毫不相干——跳过即可，不该让别人的脏环境变量掀翻启动。
            let mut raw = load_optional_dotenv_files(&self.dotenv_files)?;
            let process_env: Map<String, String> = env_source.unwrap_or_else(|| {
                std::env::vars_os()
                    .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
                    .collect()
            });
            // 真实进程环境变量优先级高于 dotenv 文件；空串视作未设置，避免抹掉 dotenv 配置
            for (k, v) in process_env {
                if !v.is_empty() || !raw.contains_key(&k) {
                    raw.insert(k, v);
                }
            }
            let source = expand_secret_files(raw, &prefix, separator)?;

            if let Some(max_splits) = self.env_max_splits {
                let split_source = SplitEnvSource {
                    prefix_pattern: format!("{prefix}{separator}"),
                    separator: separator.to_string(),
                    max_splits,
                    source,
                };
                builder = builder.add_source(split_source);
            } else {
                let env = Environment::with_prefix(&prefix)
                    .prefix_separator(separator)
                    .separator(separator)
                    // 空值视为未设置：`export XXX=` 不应把 TOML 里的值抹成空串
                    .ignore_empty(true)
                    .source(Some(source));
                builder = builder.add_source(env);
            }
        }

        Ok(Config {
            prefix: String::new(),
            settings: Arc::new(builder.build().context(BuildSnafu)?),
        })
    }
}

/// 限制切分次数的环境变量配置源：仅切分前 `max_splits` 个分隔符，其余保留在键名中。
#[derive(Clone)]
struct SplitEnvSource {
    prefix_pattern: String,
    separator: String,
    max_splits: usize,
    source: Map<String, String>,
}

/// 脱敏 `Debug`：绝不打印 `source` 中的环境变量值（可能含密钥或连接串）。
impl std::fmt::Debug for SplitEnvSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SplitEnvSource")
            .field("prefix_pattern", &self.prefix_pattern)
            .field("separator", &self.separator)
            .field("max_splits", &self.max_splits)
            .field("source", &format_args!("<{} redacted>", self.source.len()))
            .finish()
    }
}

impl Source for SplitEnvSource {
    fn clone_into_box(&self) -> Box<dyn Source + Send + Sync> {
        Box::new(self.clone())
    }

    fn collect(&self) -> std::result::Result<Map<String, Value>, config::ConfigError> {
        let mut m = Map::new();
        let uri: String = "the environment".into();
        let prefix_len = self.prefix_pattern.len();
        let separator_lower = self.separator.to_lowercase();

        for (raw_key, value) in &self.source {
            if value.is_empty() {
                continue;
            }
            let Some(head) = raw_key.get(..prefix_len) else {
                continue;
            };
            if !head.eq_ignore_ascii_case(&self.prefix_pattern) {
                continue;
            }
            let Some(rest) = raw_key.get(prefix_len..) else {
                continue;
            };
            if rest.is_empty() {
                continue;
            }
            let rest_lower = rest.to_lowercase();
            let key = if self.max_splits == 0 || separator_lower.is_empty() {
                rest_lower
            } else {
                let parts: Vec<&str> = rest_lower
                    .splitn(self.max_splits + 1, &separator_lower)
                    .collect();
                if parts.iter().any(|part| part.is_empty()) {
                    continue;
                }
                parts.join(".")
            };

            m.insert(
                key,
                Value::new(Some(&uri), ValueKind::String(value.clone())),
            );
        }

        Ok(m)
    }
}

impl Config {
    /// 创建配置构造器，见 [`ConfigBuilder`]。
    #[must_use]
    pub fn builder() -> ConfigBuilder {
        ConfigBuilder::default()
    }

    /// 将前缀与键名拼接为完整的配置键路径。
    /// 仅在两者都非空时分配新 `String`，否则借用现有切片。
    fn get_key<'a>(&'a self, key: &'a str) -> Cow<'a, str> {
        match (self.prefix.is_empty(), key.is_empty()) {
            (true, _) => Cow::Borrowed(key),
            (false, true) => Cow::Borrowed(&self.prefix),
            (false, false) => Cow::Owned(format!("{}.{}", self.prefix, key)),
        }
    }

    /// 将当前命名空间下的配置整体反序列化为指定类型。
    pub fn try_deserialize<'de, T: Deserialize<'de>>(&self) -> Result<T> {
        if self.prefix.is_empty() {
            self.settings
                .as_ref()
                .clone()
                .try_deserialize()
                .context(ReadSnafu)
        } else {
            self.settings.get(&self.prefix).context(ReadSnafu)
        }
    }

    /// 读取任意可反序列化类型的配置值。
    pub fn get<'de, T: Deserialize<'de>>(&self, key: &str) -> Result<T> {
        self.settings.get(&self.get_key(key)).context(ReadSnafu)
    }

    /// 读取字符串类型的配置值。
    pub fn get_string(&self, key: &str) -> Result<String> {
        self.settings
            .get_string(&self.get_key(key))
            .context(ReadSnafu)
    }

    /// 读取 i64 类型的整数配置值。
    pub fn get_int(&self, key: &str) -> Result<i64> {
        self.settings.get_int(&self.get_key(key)).context(ReadSnafu)
    }

    /// 读取 f64 类型的浮点数配置值。
    pub fn get_float(&self, key: &str) -> Result<f64> {
        self.settings
            .get_float(&self.get_key(key))
            .context(ReadSnafu)
    }

    /// 读取布尔类型的配置值。
    pub fn get_bool(&self, key: &str) -> Result<bool> {
        self.settings
            .get_bool(&self.get_key(key))
            .context(ReadSnafu)
    }

    /// 读取时间长度配置值。
    /// 优先解析人类可读格式（如 "10s"、"1h"），失败则回退为纯数字（秒）。
    ///
    /// 两种格式都解析不了时，报的错会带上**键名与实际取值**。此前的实现是
    /// 「humantime 失败就去试 `get_int`」，于是 `timeout = "abc"` 报出来的是
    /// 一句「期望整数」——把排查方向引向类型问题，而真正的原因是时长格式写错了。
    pub fn get_duration(&self, key: &str) -> Result<Duration> {
        let full_key = self.get_key(key);
        // 统一按字符串取：config-rs 会把整数值也转成字符串，故一次读取即可覆盖
        // `timeout = "60s"` 与 `timeout = 120` 两种写法，无需读两遍。
        // 键不存在 / 类型无法转字符串时，这里的 ReadSnafu 就是准确的错误。
        let raw = self.settings.get_string(&full_key).context(ReadSnafu)?;
        let trimmed = raw.trim();

        if let Ok(duration) = humantime::parse_duration(trimmed) {
            return Ok(duration);
        }
        // 回退：纯**非负**整数视为秒数。
        //
        // 负数不再悄悄钳成 0：对超时类配置，0 往往意味着「不超时」或「立即过期」，
        // 两种都和写 `-1` 的人想要的东西毫无关系。解析成 u64 让负数自然落到下面
        // 的 InvalidDuration，报错里带着键名与原值，比一个静默的 0 好排查得多。
        if let Ok(seconds) = trimmed.parse::<u64>() {
            return Ok(Duration::from_secs(seconds));
        }

        Err(Error::InvalidDuration {
            key: full_key.into_owned(),
            value: raw,
        })
    }

    /// 读取字节大小配置值，支持 "10MB"、"1KB" 等人类可读格式，返回字节数。
    pub fn get_byte_size(&self, key: &str) -> Result<usize> {
        let full_key = self.get_key(key);
        let value = self.settings.get_string(&full_key).context(ReadSnafu)?;
        let size = parse_size(&value).context(ParseSizeSnafu {
            key: full_key.as_ref(),
            value: &value,
        })?;
        // parse_size 返回 u64；32 位目标上 `as usize` 会静默截断成一个小得多的值
        // （`8GB` → 0），这里宁可报错
        let Ok(bytes) = usize::try_from(size) else {
            return InvalidByteSizeSnafu {
                key: full_key.into_owned(),
                value: size,
            }
            .fail();
        };
        Ok(bytes)
    }

    /// 创建具有指定前缀的子配置视图，用于隔离不同模块的配置命名空间。
    /// `prefix` 为空时返回当前配置的克隆。
    #[must_use]
    pub fn sub_config(&self, prefix: &str) -> Self {
        if prefix.is_empty() {
            return self.clone();
        }
        let new_prefix = if self.prefix.is_empty() {
            prefix.to_string()
        } else {
            format!("{}.{}", self.prefix, prefix)
        };

        Config {
            prefix: new_prefix,
            // 引用计数 +1，不复制配置树
            settings: Arc::clone(&self.settings),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde::Deserialize;
    use std::time::Duration;

    fn create_test_config() -> Config {
        let toml_data = r#"
            # String values
            app_name = "test_app"
            empty_string = ""

            # Integer values
            port = 8080
            negative_number = -42

            # Boolean values
            debug = true
            production = false

            # Duration values - human readable
            timeout = "60s"
            cache_ttl = "5m"
            session_duration = "2h"
            cleanup_interval = "1d"

            # Duration values - numeric (seconds)
            numeric_timeout = 120

            # Byte size values
            max_file_size = "10MB"
            buffer_size = "1KB"

            # Nested configuration
            [database]
            host = "localhost"
            port = 5432
            timeout = "30s"

            [cache]
            enabled = true
            ttl = "10m"
            max_size = "100MB"
        "#;

        Config::builder()
            .add_toml(toml_data)
            .with_env_prefix("TEST")
            .build()
            .unwrap()
    }

    #[test]
    fn test_config_creation() {
        let config = create_test_config();
        // env_prefix 已烘焙进 settings，不再保留字段，仅断言 prefix 默认空
        assert_eq!(config.prefix, "");
    }

    #[test]
    fn test_get_str() {
        let config = create_test_config();
        assert_eq!(config.get_string("app_name").unwrap(), "test_app");
    }

    #[test]
    fn test_get_int() {
        let config = create_test_config();
        assert_eq!(config.get_int("port").unwrap(), 8080);
        assert_eq!(config.get_int("negative_number").unwrap(), -42);
    }

    #[test]
    fn test_get_bool() {
        let config = create_test_config();
        assert_eq!(config.get_bool("debug").unwrap(), true);
        assert_eq!(config.get_bool("production").unwrap(), false);
    }

    #[test]
    fn test_get_duration_human_readable() {
        let config = create_test_config();
        assert_eq!(
            config.get_duration("timeout").unwrap(),
            Duration::from_secs(60)
        );
        assert_eq!(
            config.get_duration("cache_ttl").unwrap(),
            Duration::from_secs(300)
        ); // 5 minutes
        assert_eq!(
            config.get_duration("session_duration").unwrap(),
            Duration::from_secs(7200)
        ); // 2 hours
        assert_eq!(
            config.get_duration("cleanup_interval").unwrap(),
            Duration::from_secs(86400)
        ); // 1 day
    }

    #[test]
    fn test_get_duration_numeric() {
        let config = create_test_config();
        assert_eq!(
            config.get_duration("numeric_timeout").unwrap(),
            Duration::from_secs(120)
        );
    }

    /// 时长格式写错时，错误必须指向「时长格式」并带上键名与实际取值，
    /// 而不是像此前那样回退去试整数、最终报一句误导性的类型错误。
    #[test]
    fn invalid_duration_error_names_key_and_value() {
        let config = Config::builder()
            .add_toml(r#"timeout = "abc""#)
            .build()
            .unwrap();
        let err = config.get_duration("timeout").unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("invalid duration"),
            "错误应指向时长格式: {msg}"
        );
        assert!(msg.contains("timeout"), "错误应带上键名: {msg}");
        assert!(msg.contains("abc"), "错误应带上实际取值: {msg}");

        // 子配置下键名应是完整路径，便于直接定位到配置文件里的位置
        let err = config
            .sub_config("svc")
            .get_duration("nope")
            .unwrap_err()
            .to_string();
        assert!(err.contains("svc.nope"), "子配置应报完整键路径: {err}");
    }

    #[test]
    fn test_get_byte_size() {
        let config = create_test_config();
        assert_eq!(config.get_byte_size("max_file_size").unwrap(), 10_000_000); // 10MB
        assert_eq!(config.get_byte_size("buffer_size").unwrap(), 1_000); // 1KB
    }

    #[test]
    fn test_sub_config() {
        let config = create_test_config();

        #[derive(Deserialize)]
        struct DatabaseConfig {
            host: String,
            port: i64,
            #[serde(with = "humantime_serde")]
            timeout: Duration,
        }
        let database_config = config.get::<DatabaseConfig>("database").unwrap();
        assert_eq!(database_config.host, "localhost");
        assert_eq!(database_config.port, 5432);
        assert_eq!(database_config.timeout, Duration::from_secs(30));

        let db_config = config.sub_config("database");
        assert_eq!(db_config.prefix, "database");
        assert_eq!(db_config.get_string("host").unwrap(), "localhost");
        assert_eq!(db_config.get_int("port").unwrap(), 5432);
        assert_eq!(
            db_config.get_duration("timeout").unwrap(),
            Duration::from_secs(30)
        );

        let cache_config = config.sub_config("cache");
        assert_eq!(cache_config.prefix, "cache");
        assert_eq!(cache_config.get_bool("enabled").unwrap(), true);
        assert_eq!(
            cache_config.get_duration("ttl").unwrap(),
            Duration::from_secs(600)
        );
        assert_eq!(cache_config.get_byte_size("max_size").unwrap(), 100_000_000);
    }

    #[test]
    fn test_nested_sub_config() {
        let config = create_test_config();
        let db_config = config.sub_config("database");
        let nested_config = db_config.sub_config("connection");
        assert_eq!(nested_config.prefix, "database.connection");
    }

    /// `sub_config` / `clone` 必须共享同一棵配置树，而不是深拷贝。
    ///
    /// 退回 `settings: RawConfig` 时每次 sub_config 都会整棵复制一遍——各模块
    /// 初始化时普遍要切命名空间，这条路径值得钉死。
    #[test]
    fn sub_config_shares_tree_instead_of_deep_copying() {
        let config = create_test_config();
        let before = Arc::strong_count(&config.settings);

        let db = config.sub_config("database");
        let cache = config.sub_config("cache");
        let nested = db.sub_config("connection");
        let cloned = config.clone();

        // 四个派生实例都指向同一份 Arc
        assert!(Arc::ptr_eq(&config.settings, &db.settings));
        assert!(Arc::ptr_eq(&config.settings, &cache.settings));
        assert!(Arc::ptr_eq(&config.settings, &nested.settings));
        assert!(Arc::ptr_eq(&config.settings, &cloned.settings));
        assert_eq!(Arc::strong_count(&config.settings), before + 4);

        // 共享不影响各自的命名空间隔离
        assert_eq!(db.get_string("host").unwrap(), "localhost");
        assert_eq!(cache.get_bool("enabled").unwrap(), true);
    }

    #[test]
    fn test_get_generic() {
        let config = create_test_config();
        assert_eq!(config.get::<String>("app_name").unwrap(), "test_app");
        assert_eq!(config.get::<i64>("port").unwrap(), 8080);
        assert_eq!(config.get::<bool>("debug").unwrap(), true);
        assert!(config.get::<String>("non_existent").is_err());
    }

    #[test]
    fn test_empty_config() {
        // 空串源被忽略，等价于没有任何配置源
        let config = Config::builder().add_toml("").build().unwrap();
        assert!(config.get_int("any_key").is_err());
        assert!(config.get_bool("any_key").is_err());
        assert!(config.get_duration("any_key").is_err());
        assert!(config.get_byte_size("any_key").is_err());
    }

    /// 构造假环境变量映射，避免 `std::env::set_var` 的多线程竞态。
    fn env_map(pairs: &[(&str, &str)]) -> Map<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn test_environment_variable_override() {
        let toml = r#"
            [database]
            host = "localhost"
            port = 5432

            [email]
            api_key = "from-toml"
        "#;
        let config = Config::builder()
            .add_toml(toml)
            .with_env_prefix("MYAPP")
            .build_with_env(Some(env_map(&[
                ("MYAPP__DATABASE__HOST", "from-env"),
                // 单 `_` 是字段名的一部分，不会被拆成 email.api.key
                ("MYAPP__EMAIL__API_KEY", "k-123456"),
                // 空值视为未设置，不得把 TOML 里的 5432 抹掉
                ("MYAPP__DATABASE__PORT", ""),
                // 前缀不匹配的变量必须被忽略
                ("OTHER__DATABASE__HOST", "should-be-ignored"),
            ])))
            .unwrap();
        assert_eq!(config.get_string("database.host").unwrap(), "from-env");
        assert_eq!(config.get_string("email.api_key").unwrap(), "k-123456");
        assert_eq!(config.get_int("database.port").unwrap(), 5432);
    }

    #[test]
    fn test_no_env_prefix_mounts_no_env_source() {
        // 不调 with_env_prefix 则完全不挂环境变量源。
        // 旧实现把 None 透传成 with_prefix("")，prefix_pattern 会变成 "__"，
        // 于是 `__NOPREFIX` 反而能覆盖配置——本例正是那个回归的守卫。
        let config = Config::builder()
            .add_toml(r#"noprefix = "from-toml""#)
            .build_with_env(Some(env_map(&[("__NOPREFIX", "leaked")])))
            .unwrap();
        assert_eq!(config.get_string("noprefix").unwrap(), "from-toml");
    }

    #[test]
    fn test_custom_env_separator() {
        let config = Config::builder()
            .add_toml(
                r#"[database]
                host = "localhost""#,
            )
            .with_env_prefix("MYAPP")
            .with_env_separator("_")
            .build_with_env(Some(env_map(&[("MYAPP_DATABASE_HOST", "from-env")])))
            .unwrap();
        assert_eq!(config.get_string("database.host").unwrap(), "from-env");
    }

    /// 在临时目录里写一个密钥文件，返回其路径。
    fn write_secret(dir: &std::path::Path, name: &str, content: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, content).expect("写密钥文件");
        path.to_string_lossy().into_owned()
    }

    /// RAII 临时目录守卫：结合进程号与原子序号避免并发冲突，退出作用域时自动清理。
    struct TempDir(std::path::PathBuf);

    impl std::ops::Deref for TempDir {
        type Target = std::path::Path;

        fn deref(&self) -> &Self::Target {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// 每个用例一个独立目录，避免并行测试互相踩。
    fn temp_dir(tag: &str) -> TempDir {
        static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("tibba-config-{tag}-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("创建临时目录");
        TempDir(dir)
    }

    /// `*_FILE` 把文件内容取成配置值，并去掉尾部换行。
    ///
    /// 这条是给 K8s / Docker secret 用的：它们把密钥挂成文件，而环境变量
    /// 在 `kubectl describe pod` / `/proc/<pid>/environ` 里是明文可见的。
    #[test]
    fn secret_file_supplies_value_and_trims_trailing_newline() {
        let dir = temp_dir("basic");
        // `echo "x" > f` 会带一个尾换行，这是最常见的失误
        let path = write_secret(
            &dir,
            "session_secret",
            "s3cr3t
",
        );
        let uri_path = write_secret(
            &dir,
            "db_uri",
            "postgres://u:p@h/db
",
        );

        let config = Config::builder()
            .add_toml(
                r#"
                [session]
                secret = "from-toml"
                [database]
                uri = "from-toml"
                "#,
            )
            .with_env_prefix("MYAPP")
            .build_with_env(Some(env_map(&[
                ("MYAPP__SESSION__SECRET_FILE", &path),
                ("MYAPP__DATABASE__URI_FILE", &uri_path),
            ])))
            .expect("构建配置");

        assert_eq!(config.get_string("session.secret").unwrap(), "s3cr3t");
        assert_eq!(
            config.get_string("database.uri").unwrap(),
            "postgres://u:p@h/db"
        );
    }

    /// 只去尾部换行，密钥中间与开头的空白是有效内容，不得 trim 掉。
    #[test]
    fn secret_file_preserves_inner_and_leading_whitespace() {
        let dir = temp_dir("whitespace");
        let path = write_secret(
            &dir,
            "pw",
            "  a b	c  
",
        );
        let config = Config::builder()
            .with_env_prefix("MYAPP")
            .build_with_env(Some(env_map(&[("MYAPP__PW_FILE", &path)])))
            .expect("构建配置");
        assert_eq!(config.get_string("pw").unwrap(), "  a b	c  ");
    }

    /// **fail fast**：文件读不出来必须报错。
    ///
    /// 若放行，`ignore_empty` 会把它当作未设置，于是静默回落到 TOML 里的
    /// 占位口令——带着一个人畜无害的默认密钥跑起来，比起不来危险得多。
    #[test]
    fn missing_secret_file_fails_startup() {
        let err = Config::builder()
            .add_toml(r#"secret = "from-toml""#)
            .with_env_prefix("MYAPP")
            .build_with_env(Some(env_map(&[(
                "MYAPP__SECRET_FILE",
                "/nonexistent/tibba/secret",
            )])))
            .expect_err("读不到密钥文件应当失败");
        assert!(matches!(err, Error::SecretFile { .. }), "{err}");
        // 错误信息里只能有键名与路径，不能有内容
        assert!(err.to_string().contains("MYAPP__SECRET"));
    }

    /// 空密钥文件同样是部署失误（secret 没挂上 / 挂错路径）。
    #[test]
    fn empty_secret_file_fails_startup() {
        let dir = temp_dir("empty");
        let path = write_secret(
            &dir, "empty", "
",
        );
        let err = Config::builder()
            .with_env_prefix("MYAPP")
            .build_with_env(Some(env_map(&[("MYAPP__SECRET_FILE", &path)])))
            .expect_err("空密钥文件应当失败");
        assert!(matches!(err, Error::EmptySecretFile { .. }), "{err}");
    }

    /// 同时给 `X` 与 `X_FILE` 无法判断该用哪个，直接拒绝——
    /// 静默挑一个就可能用错密钥，而这种错极难排查。
    #[test]
    fn conflicting_secret_sources_are_rejected() {
        let dir = temp_dir("conflict");
        let path = write_secret(&dir, "s", "from-file");
        let err = Config::builder()
            .with_env_prefix("MYAPP")
            .build_with_env(Some(env_map(&[
                ("MYAPP__SECRET", "from-env"),
                ("MYAPP__SECRET_FILE", &path),
            ])))
            .expect_err("同时设置两者应当被拒绝");
        assert!(matches!(err, Error::ConflictingSecret { .. }), "{err}");
    }

    /// **关键**：不带本配置前缀的 `*_FILE` 必须被无视。
    ///
    /// `SSL_CERT_FILE`、`GIT_CONFIG_FILE` 这类系统环境变量到处都是，
    /// 若不按前缀过滤，它们会被当成密钥去读，把进程直接拦在启动前。
    #[test]
    fn unrelated_file_env_vars_are_ignored() {
        let config = Config::builder()
            .add_toml(r#"ok = "yes""#)
            .with_env_prefix("MYAPP")
            .build_with_env(Some(env_map(&[
                ("SSL_CERT_FILE", "/nonexistent/ca.pem"),
                ("OTHER__SECRET_FILE", "/nonexistent/other"),
            ])))
            .expect("无关的 *_FILE 不应影响启动");
        assert_eq!(config.get_string("ok").unwrap(), "yes");
    }

    /// 键名匹配大小写不敏感，与 config-rs 的 Environment 规则一致。
    #[test]
    fn secret_file_matching_is_case_insensitive() {
        let dir = temp_dir("case");
        let path = write_secret(&dir, "lower", "v");
        let config = Config::builder()
            .with_env_prefix("MYAPP")
            .build_with_env(Some(env_map(&[("myapp__secret_file", &path)])))
            .expect("构建配置");
        assert_eq!(config.get_string("secret").unwrap(), "v");
    }

    /// 负数时长必须报错，而不是静默变成 0（「不超时」或「立即过期」）。
    #[test]
    fn negative_duration_is_rejected_not_clamped() {
        let config = Config::builder()
            .add_toml("timeout = -1\nok = 30")
            .build()
            .expect("构建配置");
        let err = config
            .get_duration("timeout")
            .expect_err("负数时长应当报错");
        assert!(matches!(err, Error::InvalidDuration { .. }), "{err}");
        assert_eq!(config.get_duration("ok").unwrap(), Duration::from_secs(30));
    }

    #[test]
    fn debug_does_not_leak_secrets() {
        // Config / ConfigBuilder 的 `{:?}` 绝不能吐出配置正文——这是防止口令
        // 随日志或 panic 回溯外泄的守卫，回归到 derive(Debug) 时本例会失败。
        let toml = r#"
            [database]
            password = "super-secret-pw"

            [email]
            api_key = "k-should-never-be-logged"
        "#;
        let builder = Config::builder().add_toml(toml).with_env_prefix("MYAPP");
        let builder_debug = format!("{builder:?}");
        assert!(!builder_debug.contains("super-secret-pw"));
        assert!(!builder_debug.contains("k-should-never-be-logged"));
        // 非敏感的结构信息仍应可见，便于排查
        assert!(builder_debug.contains("MYAPP"));

        let config = builder.build().unwrap();
        let config_debug = format!("{:?}", config.sub_config("database"));
        assert!(!config_debug.contains("super-secret-pw"));
        assert!(!config_debug.contains("k-should-never-be-logged"));
        assert!(config_debug.contains("database"));

        // 脱敏只针对 Debug，正常读取路径不受影响
        assert_eq!(
            config.get_string("database.password").unwrap(),
            "super-secret-pw"
        );
    }

    #[test]
    fn test_multiple_config_sources() {
        let config1 = r#"
            app_name = "config1"
            port = 8080
        "#;
        let config2 = r#"
            app_name = "config2"
            debug = true
        "#;
        let config = Config::builder()
            .add_toml(config1)
            .add_toml(config2)
            .build()
            .unwrap();
        assert_eq!(config.get_string("app_name").unwrap(), "config2");
        assert_eq!(config.get_int("port").unwrap(), 8080);
        assert_eq!(config.get_bool("debug").unwrap(), true);
    }

    #[test]
    fn root_try_deserialize_works_and_drops_secret_file_keys() {
        #[derive(Debug, Deserialize, PartialEq)]
        #[serde(deny_unknown_fields)]
        struct RootCfg {
            app: String,
            secret: String,
        }

        let dir = temp_dir("root-deser");
        let path = write_secret(&dir, "sec", "top-secret\n");
        let config = Config::builder()
            .add_toml("app = \"tibba\"\nsecret = \"placeholder\"\n")
            .with_env_prefix("MYAPP")
            .build_with_env(Some(env_map(&[("MYAPP__SECRET_FILE", &path)])))
            .unwrap();
        let parsed: RootCfg = config.try_deserialize().expect("根配置整棵反序列化应成功");
        assert_eq!(
            parsed,
            RootCfg {
                app: "tibba".to_string(),
                secret: "top-secret".to_string(),
            }
        );
    }

    #[test]
    fn secret_file_edge_cases_empty_case_insensitive_conflict_and_size_limit() {
        let dir = temp_dir("edges");
        let path = write_secret(&dir, "sec", "from-file");

        // 空 *_FILE 变量视作未设置；空直接变量不与 *_FILE 冲突
        let cfg = Config::builder()
            .add_toml("a = \"keep\"\nb = \"keep\"")
            .with_env_prefix("MYAPP")
            .build_with_env(Some(env_map(&[
                ("MYAPP__A_FILE", ""),
                ("MYAPP__B", ""),
                ("MYAPP__B_FILE", &path),
            ])))
            .unwrap();
        assert_eq!(cfg.get_string("a").unwrap(), "keep");
        assert_eq!(cfg.get_string("b").unwrap(), "from-file");

        // 大小写不同的直接变量与 *_FILE 也属于互斥冲突
        let err = Config::builder()
            .with_env_prefix("MYAPP")
            .build_with_env(Some(env_map(&[
                ("myapp__b", "inline"),
                ("MYAPP__B_FILE", &path),
            ])))
            .unwrap_err();
        assert!(matches!(err, Error::ConflictingSecret { .. }), "{err}");

        // 超过 64 KiB 上限的密钥文件必须被拒绝
        let huge_path = write_secret(&dir, "huge", &"x".repeat(MAX_SECRET_FILE_BYTES + 1));
        let err = Config::builder()
            .with_env_prefix("MYAPP")
            .build_with_env(Some(env_map(&[("MYAPP__SECRET_FILE", &huge_path)])))
            .unwrap_err();
        assert!(matches!(err, Error::SecretFileTooLarge { .. }), "{err}");
    }

    #[test]
    fn duration_trims_whitespace_and_parse_size_includes_context() {
        let cfg = Config::builder()
            .add_toml("wait = \" 60s \"\nnum = \" 15 \"\nbad_size = \"not-size\"")
            .build()
            .unwrap();
        assert_eq!(cfg.get_duration("wait").unwrap(), Duration::from_secs(60));
        assert_eq!(cfg.get_duration("num").unwrap(), Duration::from_secs(15));

        let err = cfg.get_byte_size("bad_size").unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("bad_size"), "{msg}");
        assert!(msg.contains("not-size"), "{msg}");
    }

    #[test]
    fn config_error_size_stays_compact() {
        assert!(std::mem::size_of::<Error>() <= 64);
    }

    #[test]
    fn dotenv_preserves_unquoted_ampersands_and_special_chars() {
        let dir = temp_dir("dotenv-uri");
        let dotenv_path = dir.join(".env.local");
        let uri = "postgres://user:p$ss#1@ep-example.neon.tech/neondb?sslmode=require&channel_binding=require";
        let content = format!(
            "# comment\n\nMYAPP__DATABASE__URI={uri}\nexport MYAPP__REDIS__URI='rediss://:r$s#2@redis.example.com:6379' # inline note\nMYAPP__BASIC__SECRET=\"quoted\\nsecret\\\\x\"\n"
        );
        std::fs::write(&dotenv_path, content).expect("write .env.local");

        let config = Config::builder()
            .add_toml(
                r#"
                [database]
                uri = "postgres://fallback"
                [redis]
                uri = "redis://fallback"
                [basic]
                secret = "fallback"
                "#,
            )
            .add_optional_dotenv_file(&dotenv_path)
            .with_env_prefix("MYAPP")
            .build_with_env(Some(Map::new()))
            .expect("build config with dotenv");

        assert_eq!(config.get_string("database.uri").unwrap(), uri);
        assert_eq!(
            config.get_string("redis.uri").unwrap(),
            "rediss://:r$s#2@redis.example.com:6379"
        );
        assert_eq!(
            config.get_string("basic.secret").unwrap(),
            "quoted\nsecret\\x"
        );
    }

    #[test]
    fn process_env_overrides_dotenv_and_missing_dotenv_is_ignored() {
        let dir = temp_dir("dotenv-precedence");
        let dotenv_path = dir.join(".env.local");
        std::fs::write(&dotenv_path, "MYAPP__A=from-dotenv\nMYAPP__B=from-dotenv\n")
            .expect("write dotenv");

        let config = Config::builder()
            .add_toml("a = \"from-toml\"\nb = \"from-toml\"\nc = \"from-toml\"\n")
            .add_optional_dotenv_file(dir.join("missing.env"))
            .add_optional_dotenv_file(&dotenv_path)
            .with_env_prefix("MYAPP")
            .build_with_env(Some(env_map(&[
                ("MYAPP__A", "from-process"),
                ("MYAPP__B", ""),
            ])))
            .expect("build config");

        assert_eq!(config.get_string("a").unwrap(), "from-process");
        assert_eq!(config.get_string("b").unwrap(), "from-dotenv");
        assert_eq!(config.get_string("c").unwrap(), "from-toml");
    }

    #[test]
    fn invalid_dotenv_syntax_reports_line_without_leaking_value() {
        let dir = temp_dir("dotenv-invalid");
        let dotenv_path = dir.join(".env.local");
        std::fs::write(&dotenv_path, "OK=1\nBAD_LINE_SECRET_TOKEN_XYZ\n").expect("write dotenv");

        let err = Config::builder()
            .add_optional_dotenv_file(&dotenv_path)
            .with_env_prefix("MYAPP")
            .build_with_env(Some(Map::new()))
            .expect_err("invalid line must fail");
        assert!(matches!(err, Error::InvalidDotenvLine { line: 2, .. }));
        assert!(!err.to_string().contains("SECRET_TOKEN_XYZ"));
    }

    #[test]
    fn single_underscore_two_level_env_and_secret_file_override() {
        let dir = temp_dir("single-underscore");
        let secret_path = write_secret(&dir, "secret", "from-secret-file\n");
        let pepper_path = write_secret(&dir, "pepper", "pepper-from-file\n");

        let toml = r#"
            [basic]
            secret = "from-toml"
            password_pepper = "from-toml"
            metrics_token = "from-toml"

            [ratelimit]
            user = 600
        "#;

        let builder = Config::builder()
            .add_toml(toml)
            .with_env_prefix("MYAPP")
            .with_env_separator("_")
            .with_env_max_splits(1);
        let builder_dbg = format!("{builder:?}");
        assert!(
            builder_dbg.contains("env_max_splits: Some(1)"),
            "{builder_dbg}"
        );

        let split_source = SplitEnvSource {
            prefix_pattern: "MYAPP_".to_string(),
            separator: "_".to_string(),
            max_splits: 1,
            source: env_map(&[("MYAPP_BASIC_SECRET", "super-secret-value")]),
        };
        let source_dbg = format!("{split_source:?}");
        assert!(!source_dbg.contains("super-secret-value"), "{source_dbg}");

        let config = builder
            .build_with_env(Some(env_map(&[
                ("MYAPP_BASIC_PASSWORD_PEPPER", "pepper-from-env"),
                ("MYAPP_RATELIMIT_USER", "999"),
                ("MYAPP_BASIC_SECRET_FILE", &secret_path),
                ("myapp_basic_metrics_token", "token-lower"),
                ("MYAPP_RATELIMIT_EMPTY", ""),
                ("OTHER_BASIC_SECRET", "ignored"),
                // 误写双下划线：剥离 MYAPP_ 后首段为空，必须被忽略而不覆盖 basic.secret
                ("MYAPP__BASIC__SECRET", "should-be-ignored"),
            ])))
            .expect("build config with max_splits=1");

        assert_eq!(
            config.get_string("basic.secret").unwrap(),
            "from-secret-file"
        );
        assert_eq!(
            config.get_string("basic.password_pepper").unwrap(),
            "pepper-from-env"
        );
        assert_eq!(
            config.get_string("basic.metrics_token").unwrap(),
            "token-lower"
        );
        assert_eq!(config.get_int("ratelimit.user").unwrap(), 999);
        assert!(config.get_string("ratelimit.empty").is_err());

        // 字段名含下划线时也支持 *_FILE 展开
        let config2 = Config::builder()
            .add_toml(toml)
            .with_env_prefix("MYAPP")
            .with_env_separator("_")
            .with_env_max_splits(1)
            .build_with_env(Some(env_map(&[(
                "MYAPP_BASIC_PASSWORD_PEPPER_FILE",
                &pepper_path,
            )])))
            .expect("build config with snake_case *_FILE");
        assert_eq!(
            config2.get_string("basic.password_pepper").unwrap(),
            "pepper-from-file"
        );
    }
}
