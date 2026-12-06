# tibba crate 分层

Workspace 内共 **10 个** `tibba-*` crate，分为 **核心（Core, 7）** 与 **标准（Standard, 3）** 两层；业务模型与业务路由由主应用 `src/` 直接承载：

1. 明确依赖边界，Core 不反向依赖 Standard；
2. 无重依赖隐式拖累，可选重能力通过 feature flag 隔离；
3. 作为模板仓库的一部分随派生项目整体复制，可直接按需修改。

版本号与 Rust 版本要求统一见根 [Cargo.toml](../Cargo.toml) 的 `[workspace.package]`，依赖拓扑图见 [modules.md](modules.md)（执行 `make mermaid` 自动刷新）。派生新项目见 [scaffold.md](scaffold.md)。

## 核心 Core（7 crates）

最小服务底座，覆盖错误模型、工具与校验、配置、密码原语、运行态、缓存与出站 HTTP。

| Crate | 职责 | 可选 feature |
|-------|------|--------------|
| `tibba-error` | HTTP 错误类型（分类、状态码、敏感信息脱敏、上游重建） | |
| `tibba-util` | 通用工具、日期时间、`validator` 校验器（`x_*`）、签名辅助与 HTTP 提取器 | `http`（默认开启） |
| `tibba-config` | 多层配置加载与校验（支持 `*_FILE` 密钥文件展开） | |
| `tibba-crypto` | Argon2id 密码哈希（支持全局 pepper）、HMAC 签名与 AES-256-GCM 对称加密 | |
| `tibba-runtime` | `AppState`、请求上下文、启停钩子（`hook`）、优雅停机信号与 cron 定时调度 | `scheduler`（主应用默认启用） |
| `tibba-cache` | Redis 连接池、单层缓存（`RedisCache` / `get_or_set`）、分布式锁、滑动窗口限流与 singleflight | |
| `tibba-request` | 出站 HTTP 客户端（并发限制、熔断、重试、SSRF 防护、OTel 传播、`AppSigner` 应用签名器）与流式 SSE | `stream`、`otel` |

## 标准 Standard（3 crates）

面向 Web/REST 应用的标准基础设施构件，仅依赖 Core 与下层 Standard crate；可在派生项目按需定制。

| Crate | 职责 | 可选 feature |
|-------|------|--------------|
| `tibba-model` | Postgres 连接池（`sql`）、`sqlx` 错误语义映射、安全分页/排序/LIKE 辅助、状态枚举与异步任务队列（`job`） | `job`（主应用默认启用） |
| `tibba-auth` | `Principal`（User / App 双主体）、Cookie + Bearer 用户会话、角色/通配符权限守卫与批量撤销 | |
| `tibba-middleware` | 中间件栈装配、`request_id`、`ClientIp`（显式 `trusted_proxies`）、`app_auth`、CORS、CSRF、ETag、主体限流与幂等 | `otel` |

## 主应用 Feature 映射

根包 [Cargo.toml](../Cargo.toml) 默认已为应用启用 `tibba-model/job` 与 `tibba-runtime/scheduler`；`default = []` 仅把分布式追踪留作可选 feature：

| 根 Feature | 启用链路 |
|------------|----------|
| `otel` | `opentelemetry` + `opentelemetry-otlp` + `opentelemetry_sdk` + `tracing-opentelemetry` + `tibba-middleware/otel` |
| `full` | 启用全部可选 feature |
