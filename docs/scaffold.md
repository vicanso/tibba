# 派生新项目

本仓库是模板仓库（不发布独立 crate），以主应用（`src/`）为参考实现。派生项目整体复制整个 workspace 后按业务直接定制。

> **编写原则：只做指针，不做副本。**
> 本文不复制依赖版本、源码片段或配置默认值，所有内容均直接指向仓库内对应文件。

---

## 复制并初始化新项目

```bash
./scripts/init-project.sh my-app ~/github              # 复制仓库并按新项目名替换（含 admin/）
./scripts/init-project.sh my-app ~/github --no-admin   # 派生纯无头 REST 服务（移除 admin/ 与 embed-admin）
./scripts/init-project.sh my-app ~/github --dry-run    # 预览替换内容
```

脚本会复制整个仓库（排除 `target/`、`.git/`、`.env*`、`admin/node_modules/`、`admin/dist/` 产物），替换主应用 crate 名、`AppState` 服务名、tracing target 前缀、`*_WEB_` 配置前缀以及 `Dockerfile` / `entrypoint.sh` 二进制名，同时保持 `tibba-*` crate path 依赖不变。传入 `--no-admin` 时会一并清理 `admin/`、`embed-admin` 与对应构建步骤。

---

## 工程结构与扩展指引

### 1. Crate 分层与拓扑

- 分层职责与 feature 矩阵：[crates.md](crates.md)
- Crate 间依赖拓扑：[modules.md](modules.md)（通过 `make mermaid` 生成）
- 依赖版本号统一在根 [Cargo.toml](../Cargo.toml) 管理。

### 2. 主应用模块骨架

以 [src/main.rs](../src/main.rs) 为权威入口，应用层包含以下核心模块：

| 模块 | 文件 | 职责 |
|------|------|------|
| `logger` | [logger.rs](../src/logger.rs) | 日志与 OTel 初始化（`LOG_FORMAT=json|pretty`，自动识别环境） |
| `config` | [config.rs](../src/config.rs) | 加载内嵌 TOML 与 `*_WEB_` 环境变量，初始化 Basic / Session / RateLimit / Job 配置 |
| `metrics` | [metrics.rs](../src/metrics.rs) | 安装 Prometheus recorder 并提供 `/metrics` 端点 |
| `app_ctx` | [app_ctx.rs](../src/app_ctx.rs) | 显式初始化 `AppCtx`（`AppState`、`PgPool` + 自动迁移、`RedisCache`） |
| `jobs` | [jobs.rs](../src/jobs.rs) | 注册异步任务处理器（如 `note_created`）与集群单例定时任务（软删清理、死信监控） |
| `models` | [models/](../src/models/) | 应用级数据模型（`UserModel`、`AppModel`、`Note` 示例） |
| `routers` | [routers/](../src/routers/) | 业务路由（`/healthz`、`/readyz`、`/admin/*`、`/users/*`、`/apps/*`、`/notes/*`） |
| `openapi` | [openapi.rs](../src/openapi.rs) | 聚合路由 OpenAPI 文档并在 dev/test 下挂载 Scalar API Reference UI（`export-openapi` 同步导出供 `admin/` 生成类型） |
| `admin_web` | [admin_web.rs](../src/admin_web.rs) | 启用 `embed-admin` 时将 `admin/dist/` 挂载到 `/admin` |
| `router` | [router.rs](../src/router.rs) | 构建 readiness 探针、主体限流并组装完整 API 与运维台路由树 |

生命周期与停机顺序：[src/main.rs](../src/main.rs) 在 DB/Redis 初始化与 `run_before_tasks()` 之后启动异步任务 worker 与 cron 调度器；收到停机信号后按「停止接收 HTTP → 排空在途请求 → 停止 scheduler → 停止 job worker 并等待在途任务 → `run_after_tasks()` → 关闭连接池」顺序退出。

中间件栈统一通过 `tibba_middleware::apply_middleware_stack` 挂载，无需手写冗长的 `.layer(...)` 链。

### 3. 配置与数据库

- 默认配置项：[configs/default.toml](../configs/default.toml)
- 环境变量覆盖与 `*_FILE` 密钥文件机制：[tibba-config README](../tibba-config/README.md)
- 数据库迁移脚本：[migrations/](../migrations/)（启动时由 `sqlx::migrate!` 自动执行）

### 4. 自检清单

```bash
cargo clippy --workspace --all-targets --no-default-features -- --deny=warnings
cargo clippy --workspace --all-targets --all-features -- --deny=warnings
cargo test --workspace --all-features
RUST_ENV=dev cargo run
```

---

## 删除示例资源 `Note`

`Note` 仅用于演示完整资源闭环（CRUD、分页/排序/LIKE 转义、validator 校验、幂等、事务性任务入队、`Principal` 双主体授权与 OpenAPI 聚合）。派生新项目开始正式业务开发时，按以下清单移除即可：

1. 删除迁移文件 [migrations/20261206000003_notes.sql](../migrations/20261206000003_notes.sql)（若已运行过迁移则新增一个 `DROP TABLE notes` 迁移）。
2. 删除模型 [src/models/note.rs](../src/models/note.rs) 及 [src/models/mod.rs](../src/models/mod.rs) 中的 `pub mod note;`。
3. 删除路由 [src/routers/note.rs](../src/routers/note.rs) 及 [src/routers/mod.rs](../src/routers/mod.rs) 中的 `pub mod note;`。
4. 在 [src/router.rs](../src/router.rs) 移除 `/notes` 路由挂载；在 [src/openapi.rs](../src/openapi.rs) 移除 `crate::routers::note::openapi()` 合并。
5. 在 [src/jobs.rs](../src/jobs.rs) 移除 `JOB_NOTE_CREATED` / `NoteCreatedHandler` / `register_note_handler` 与 `notes` 表的定期清理分支。
6. 在 [src/routers/user.rs](../src/routers/user.rs) 的 `permissions_for_roles` 中移除 `note:*`、`note:read`、`note:write`。
7. 删除集成测试 [tests/notes.rs](../tests/notes.rs)。
