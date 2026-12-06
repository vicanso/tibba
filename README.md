# tibba

基于 **Axum + PostgreSQL + Redis** 的轻量级 Rust REST HTTP Server 脚手架。

Workspace 内聚为 **11 个 `tibba-*` crate**（7 个 Core + 4 个 Standard）；依赖关系图见 [modules.md](docs/modules.md)。业务模型与路由放在主应用 `src/` 中，可直接按业务定制。

## 架构速览

```text
HTTP 中间件栈（tibba_middleware::apply_middleware_stack）
  request_id → [otel_trace] → security_headers → cors → compression
  → timeout → body_limit → entry → stats → processing_limit
  → session → validate_csrf → [http_cache]
       ↓
  Router（src/router.rs → src/routers/*）
  /healthz · /readyz · /users/* · /metrics · /csrf/token
       ↓
  AppCtx（src/app_ctx.rs::init 显式初始化：state · pool · cache）
       ↓
  sqlx（PgPool + ./migrations）· RedisCache · tibba-runtime 启停钩子
```

## 快速开始

### 依赖

- Rust toolchain（`rust-version` 见 [Cargo.toml](Cargo.toml)）
- PostgreSQL 14+
- Redis 6+

### 1. 数据库

```bash
docker run -d --restart=always \
  -v $PWD/postgres:/var/lib/postgresql \
  -e POSTGRES_PASSWORD=A123456 \
  -p 5432:5432 \
  --name=tibba-postgres \
  postgres:18-alpine

docker exec -it tibba-postgres psql -U postgres -c "CREATE USER vicanso WITH PASSWORD 'A123456';"
docker exec -it tibba-postgres psql -U postgres -c "CREATE DATABASE cybertect OWNER vicanso;"
```

> Schema 在应用启动时由 `sqlx::migrate!("./migrations")` 自动执行（见 [migrations/](migrations/)）。

### 2. Redis

```bash
docker run -d --name tibba-redis -p 6379:6379 redis:7-alpine
```

### 3. 配置

编译期嵌入 `configs/default.toml` + `configs/{ENV}.toml`（见 [configs/](configs/)），可用环境变量覆盖，前缀 **`TIBBA_WEB__`**（密钥字段均支持同名 `*_FILE` 后缀从挂载文件读取，如 `TIBBA_WEB__BASIC__SECRET_FILE`）：

| 变量 | 说明 |
|------|------|
| `TIBBA_WEB__BASIC__SECRET` | 生产**必须**覆盖（≥32 字符） |
| `TIBBA_WEB__BASIC__PASSWORD_PEPPER` | 可选密码哈希服务端 pepper（经 `tibba-crypto` 全局策略生效） |
| `TIBBA_WEB__BASIC__CORS_ALLOW_ORIGINS` | 生产**必须**配置来源白名单 |
| `TIBBA_WEB__BASIC__SUPER_ADMINS` | 启动时授予 `su` 超管的账号列表（幂等） |
| `TIBBA_WEB__BASIC__METRICS_TOKEN` | 可选 `/api/metrics` Bearer 采集令牌（未设置时生产环境仅允许管理员会话） |
| `TIBBA_WEB__BASIC__LISTEN` | 监听地址，默认 `127.0.0.1:5000` |
| `TIBBA_WEB__DATABASE__URI` | PostgreSQL 连接串 |
| `TIBBA_WEB__REDIS__URI` | Redis 连接串 |
| `TIBBA_THREADS` | Tokio worker 线程数（默认 CPU 核数） |
| `RUST_LOG` | 日志级别，如 `info,tibba:cache=debug` |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | 可选 OTLP 追踪端点（需开启 `otel` feature） |

开发配置见 [dev.toml](configs/dev.toml)。在 `RUST_ENV=dev` 模式下，应用启动时会自动读取仓库根目录被 Git 忽略的 `.env.local`（优先级低于显式导出的进程环境变量，由应用原生解析，URI 含 `&`/`$` 无需担心 shell 截断）：

```bash
cp .env.example .env.local
```

### 4. 运行与检查

```bash
# 使用 Makefile 启动（均使用 RUST_ENV=dev，自动加载 .env.local）
make dev
# 或直接 cargo run：
make run

# 手动运行（未设置 RUST_ENV 时默认按 production 运行，拒绝开发占位 secret、要求 CORS 白名单、不挂 OpenAPI UI）
RUST_ENV=dev cargo run

# 质量检查
make fmt
make lint
cargo test --workspace --all-features
```

服务启动后主要端点（默认 `basic.prefix = "/api"`）：

- 存活探针：`GET /api/healthz`
- 就绪探针：`GET /api/readyz`（探测 DB / Redis）
- 用户会话：`GET /api/users/login/token` · `POST /api/users/login` · `POST /api/users/register` · `GET /api/users/me` · `PATCH /api/users/refresh` · `PATCH /api/users/profile` · `PATCH /api/users/password` · `DELETE /api/users/logout`
- CSRF 令牌：`GET /api/csrf/token`
- 接口文档：dev/test 下 `GET /swagger-ui`（Scalar API Reference）与 `GET /api-docs/openapi.json`
- 指标输出：`GET /api/metrics`（dev/test 默认放行；生产需 `Authorization: Bearer <basic.metrics_token>` 或管理员会话）

## 派生新项目

本仓库主应用（`src/`）即参考实现与脚手架模板，使用说明见 [scaffold.md](docs/scaffold.md)：

```bash
make init name=my-app dest=~/github    # 复制仓库并改名
```

## Cargo Features

根包 [Cargo.toml](Cargo.toml) 默认 `default = []`，保持最小纯净依赖；可选能力通过 feature 开启：

| Feature | 说明 |
|---------|------|
| `otel` | OpenTelemetry 分布式追踪（入站 W3C 上下文传播与 OTLP 导出） |
| `full` | 启用全部可选 feature |

## 分层与发布

Workspace 分为 **Core（7 crates）** 与 **Standard（4 crates）**，详细说明见 [crates.md](docs/crates.md)：

```bash
./scripts/publish.sh core      # 仅核心层
./scripts/publish.sh standard  # 仅标准层（需核心已发布）
./scripts/publish.sh           # core → standard 依次发布
```

## Docker

```bash
docker build --build-arg GIT_COMMIT_ID=$(git rev-parse HEAD) -t tibba .
```

多阶段构建：Rust 编译（`make release`）→ `debian:bookworm-slim` 运行时。

## License

Apache-2.0
