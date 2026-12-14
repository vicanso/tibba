# tibba

基于 **Axum + PostgreSQL + Redis** 的轻量级 Rust REST HTTP Server 脚手架。

Workspace 内聚为 **10 个 `tibba-*` crate**（7 个 Core + 3 个 Standard）；依赖关系图见 [modules.md](docs/modules.md)。业务模型与路由放在主应用 `src/` 中，可直接按业务定制。

## 架构速览

```text
HTTP 中间件栈（tibba_middleware::apply_middleware_stack + router 层）
  request_id → [otel_trace] → security_headers → cors → compression
  → timeout → body_limit → entry → stats → processing_limit
  → app_auth → session → validate_csrf → [http_cache] → redis_rate_limit
       ↓
  Router（src/router.rs → src/routers/*）
  /healthz · /readyz · /admin/* · /apps/* · /notes/* · /users/* · /metrics · /csrf/token
       ↓
  AppCtx（src/app_ctx.rs::init 显式初始化：state · pool · cache）
       ↓
  sqlx（PgPool + ./migrations）· RedisCache · tibba-model (job) · tibba-runtime (hook + scheduler)
```

## 快速开始

### 依赖

- Rust toolchain（`rust-version` 见 [Cargo.toml](Cargo.toml)）
- PostgreSQL 14+
- Redis 6+

### 1. 启动依赖（PostgreSQL & Redis）

```bash
make deps-up
```

> 使用仓库根目录的 [docker-compose.yml](docker-compose.yml) 启动 `postgres:18-alpine`（5432）与 `redis:7-alpine`（6379），停止请用 `make deps-down`。
> Schema 在应用启动时由 `sqlx::migrate!("./migrations")` 自动执行（见 [migrations/](migrations/)）。

### 2. 配置

编译期嵌入 `configs/default.toml` + `configs/{ENV}.toml`（见 [configs/](configs/)），可用环境变量覆盖，前缀 **`TIBBA_WEB_`**（严格两层配置：第一层段名仅允许小写字母/数字且不可含 `_`，由 `build.rs` 编译期校验，环境变量按前缀后首个 `_` 切分为 `<section>.<field>`；密钥字段均支持同名 `*_FILE` 后缀从挂载文件读取，如 `TIBBA_WEB_BASIC_SECRET_FILE`）：

| 变量 | 说明 |
|------|------|
| `TIBBA_WEB_BASIC_SECRET` | 生产**必须**覆盖（≥32 字符） |
| `TIBBA_WEB_BASIC_PASSWORD_PEPPER` | 可选密码哈希服务端 pepper（经 `tibba-crypto` 全局策略生效） |
| `TIBBA_WEB_BASIC_CORS_ALLOW_ORIGINS` | 生产**必须**配置来源白名单 |
| `TIBBA_WEB_BASIC_SUPER_ADMINS` | 启动时或该账号注册时授予 `su` 超管的账号列表（幂等） |
| `TIBBA_WEB_BASIC_METRICS_TOKEN` | 可选 `/api/metrics` Bearer 采集令牌（未设置时生产环境仅允许管理员会话） |
| `TIBBA_WEB_BASIC_TRUSTED_PROXIES` | 可选可信代理 CIDR 列表（逗号分隔，默认空）；部署在 LB / Ingress 后必须配置 |
| `TIBBA_WEB_BASIC_LISTEN` | 监听地址，默认 `127.0.0.1:5000` |
| `TIBBA_WEB_RATELIMIT_USER` | 已认证用户每分钟请求限额，默认 `600`（`0` 表示不限制） |
| `TIBBA_WEB_RATELIMIT_APP` | 已认证应用每分钟请求限额，默认 `1200`（`0` 表示不限制） |
| `TIBBA_WEB_RATELIMIT_ANONYMOUS` | 匿名请求每分钟请求限额（按客户端 IP），默认 `120`（`0` 表示不限制） |
| `TIBBA_WEB_JOB_CONCURRENCY` | 后台任务队列并发 worker 数，默认 `4` |
| `TIBBA_WEB_DATABASE_URI` | PostgreSQL 连接串 |
| `TIBBA_WEB_REDIS_URI` | Redis 连接串 |
| `TIBBA_THREADS` | Tokio worker 线程数（默认 CPU 核数） |
| `RUST_LOG` | 日志级别，如 `info,tibba:cache=debug` |
| `LOG_FORMAT` | 日志格式覆盖：`json` 或 `pretty`（未设置时生产环境默认 `json`，dev/test 默认 `pretty`） |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | 可选 OTLP 追踪端点（需开启 `otel` feature） |

开发配置见 [dev.toml](configs/dev.toml)。在 `RUST_ENV=dev` 模式下，应用启动时会自动读取仓库根目录被 Git 忽略的 `.env.local`（优先级低于显式导出的进程环境变量，由应用原生解析，URI 含 `&`/`$` 无需担心 shell 截断）：

```bash
cp .env.example .env.local
```

### 3. 运行与检查

```bash
# 使用 Makefile 启动（均使用 RUST_ENV=dev，自动加载 .env.local）
make dev
# 启用内嵌运维台（需先执行一次 make admin-build，访问 http://127.0.0.1:5000/admin）
RUST_ENV=dev cargo run --features embed-admin
# 或直接 cargo run：
make run

# 手动运行（未设置 RUST_ENV 时默认按 production 运行，拒绝开发占位 secret、要求 CORS 白名单、不挂 OpenAPI UI）
RUST_ENV=dev cargo run

# 同步前端 OpenAPI 类型 & 构建运维台
make openapi-types
make admin-build

# 质量检查
make fmt
make lint
cargo test --workspace --all-features
```

服务启动后主要端点（默认 `basic.prefix = "/api"`）：

- 存活探针：`GET /api/healthz`
- 就绪探针：`GET /api/readyz`（探测 DB / Redis）
- 用户会话：`GET /api/users/login/challenge` · `POST /api/users/login`（支持 `transport: "cookie" | "bearer"`）· `POST /api/users/register` · `GET /api/users/me` · `PATCH /api/users/refresh` · `PATCH /api/users/profile` · `PATCH /api/users/password` · `DELETE /api/users/logout`
- 系统管理（仅用户主体）：`GET /api/admin/users` · `GET /api/admin/users/{id}` · `PATCH /api/admin/users/{id}/status` · `PUT /api/admin/users/{id}/roles` · `DELETE /api/admin/users/{id}/sessions` · `GET /api/admin/jobs/stats` · `GET /api/admin/jobs/dead` · `POST /api/admin/jobs/dead/{id}/retry` · `DELETE /api/admin/jobs/dead/{id}`
- 应用凭证管理（仅用户主体）：`POST /api/apps` · `GET /api/apps` · `GET /api/apps/{app_id}` · `PATCH /api/apps/{app_id}` · `POST /api/apps/{app_id}/secret` · `DELETE /api/apps/{app_id}`
- 示例业务资源 `Note`（支持 User 与 App 主体，演示幂等与事务性入队）：`GET /api/notes` · `GET /api/notes/{id}` · `POST /api/notes` · `PATCH /api/notes/{id}` · `DELETE /api/notes/{id}`
- CSRF 令牌：`GET /api/csrf/token`
- 接口文档：dev/test 下 `GET /swagger-ui`（Scalar API Reference）与 `GET /api-docs/openapi.json`
- 指标输出：`GET /api/metrics`（dev/test 默认放行；生产需 `Authorization: Bearer <basic.metrics_token>` 或管理员会话）
- 底座运维台：启用 `embed-admin` feature 后挂载于 `GET /admin`（管理用户、应用凭证、任务死信与个人设置；不占用 `/`）

### 认证与主体

请求主体（`Principal`）分为 **用户会话（User Session）** 与 **应用（App）** 两类：

- **用户会话**：支持 **Cookie**（`HttpOnly` 签名 Cookie，写请求校验 Double-Submit CSRF）与 **Bearer**（请求头 `Authorization: Bearer <session_id>.<sig>`，不下发 `Set-Cookie`，免 CSRF）两种会话通道。
- **应用签名**：内部系统调用使用 `tibba_request::AppSigner` 在 query 中附带 `app_id`、`app_ts`、`app_sign`（±60s 时间窗 HMAC-SHA256），服务端经 `app_auth` 验证签名与来源 IP 白名单并剥离三个认证参数后注入 `AppPrincipal`。

## 派生新项目

本仓库主应用（`src/`）即参考实现与脚手架模板，使用说明见 [scaffold.md](docs/scaffold.md)：

```bash
make init name=my-app dest=~/github                    # 复制仓库并改名（保留运维台）
make init name=my-app dest=~/github flags=--no-admin   # 派生纯无头 REST 服务（移除 admin/）
```

## Cargo Features

根包 [Cargo.toml](Cargo.toml) 默认 `default = []`，保持最小纯净依赖；可选能力通过 feature 开启：

| Feature | 说明 |
|---------|------|
| `embed-admin` | 将 `admin/dist/` 内嵌进二进制并挂载到 `/admin` |
| `otel` | OpenTelemetry 分布式追踪（入站 W3C 上下文传播与 OTLP 导出） |
| `full` | 启用全部可选 feature |

## 模块分层

Workspace 分为 **Core（7 crates）** 与 **Standard（3 crates）**，作为单向依赖边界（Core 不反向依赖 Standard），详细说明见 [crates.md](docs/crates.md)。

## Docker

```bash
docker build --build-arg GIT_COMMIT_ID=$(git rev-parse HEAD) -t tibba .
# 构建纯 API 镜像（不构建/内嵌 admin 运维台）
docker build --build-arg GIT_COMMIT_ID=$(git rev-parse HEAD) --build-arg EMBED_ADMIN=0 -t tibba .
```

多阶段构建：Node 构建 `admin/`（`EMBED_ADMIN=1` 时）→ Rust 编译（`--features embed-admin`）→ `debian:bookworm-slim` 运行时。

## License

Apache-2.0
