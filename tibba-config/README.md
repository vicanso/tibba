# tibba-config

**配置加载**

> **分层**：核心（Core）— REST 脚手架底座

多文件 TOML + 环境变量前缀覆盖的配置加载与子配置切片。

## 用法

```rust
let config = Config::builder()
    .add_toml(default_toml)          // 打底
    .add_toml(env_toml)              // 覆盖前者
    .with_env_prefix("TIBBA_WEB")    // 优先级最高
    .build()?;

let db = config.sub_config("database");
let uri = db.get_string("uri")?;
let timeout = db.get_duration("timeout")?;              // "30s" 或纯数字秒
let max_body = config.get_byte_size("basic.max_body")?; // "10MB"
```

## 环境变量覆盖

层级分隔符是 **`__`**（双下划线），单 `_` 保留为字段名的一部分：

| 环境变量 | 配置键 |
|----------|--------|
| `TIBBA_WEB__DATABASE__URI` | `database.uri` |
| `TIBBA_WEB__EMAIL__API_KEY` | `email.api_key` |

规则：

- **不调用 `with_env_prefix` 就完全不挂载环境变量源**。空前缀不会被透传给 config-rs —— 那会让 `prefix_pattern` 退化成 `"__"`，等于要求所有变量以 `__` 开头，覆盖能力静默失效。
- 空值视为未设置（`ignore_empty`）：`export TIBBA_WEB__BASIC__SECRET=` 不会把 TOML 里的值抹成空串。
- **支持 `*_FILE` 密钥文件展开**：`TIBBA_WEB__BASIC__SECRET_FILE=/run/secrets/app_secret` 会读取文件内容并映射为 `basic.secret`（兼容 K8s / Docker Secrets；单文件上限 64 KiB、使用 `Zeroizing` 缓冲、自动剔除末尾 `\n`/`\r\n`）。文件缺失、为空、超限或与直接环境变量冲突时 fail-fast（`SecretFile` / `EmptySecretFile` / `SecretFileTooLarge` / `ConflictingSecret`）。
- **支持可选 `.env` 文件加载**：`ConfigBuilder::add_optional_dotenv_file(".env.local")` 在进程内部直接解析本地开发环境变量（不存在时静默跳过，优先级低于真实进程环境变量），无需经由 shell `source`，即使 URI 中含未加引号的 `&` / `$` / `?` 也能安全保留。
- `get_duration` 与 `get_byte_size` 在解析失败或 `usize` 溢出时携带键名与实际值返回详细错误，便于启动期排错。
- 分隔符可用 `with_env_separator` 覆盖；若配置严格为两层且第一层段名不含 `_`，可再配合 `with_env_max_splits(1)` 实现单 `_` 环境变量映射：

```rust
let config = Config::builder()
    .add_toml(default_toml)
    .with_env_prefix("TIBBA_WEB")
    .with_env_separator("_")
    .with_env_max_splits(1)
    .build()?;
```

此时 `TIBBA_WEB_BASIC_PASSWORD_PEPPER` 会按第一个 `_` 切分为 `basic.password_pepper`（保留字段名中的 `_`），同样支持 `TIBBA_WEB_BASIC_SECRET_FILE` 密钥文件展开。

## 依赖

依赖：tibba-error

## 相关文档

- [crate 分层说明](../docs/crates.md)
- [模块依赖图](../docs/modules.md)
