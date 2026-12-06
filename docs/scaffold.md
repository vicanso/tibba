# 派生新项目

本仓库的主应用（`src/`）即参考实现与脚手架模板。

> **编写原则：只做指针，不做副本。**
> 本文不复制依赖版本、源码片段或配置默认值，所有内容均直接指向仓库内对应文件。

两种起步方式：

| 场景 | 方式 | 特点 |
|------|------|------|
| 希望保留完整 workspace 并能修改 `tibba-*` 源码 | [路径一：派生仓库](#路径一派生仓库) | 零版本漂移，可直接运行与二次定制 |
| 只依赖已发布 crate 的独立服务 | [路径二：自行组装](#路径二自行组装) | 仓库轻量，按需挑选 Core / Standard 模块 |

---

## 路径一：派生仓库

```bash
./scripts/init-project.sh my-app ~/github            # 复制仓库并按新项目名替换
./scripts/init-project.sh my-app ~/github --dry-run  # 预览替换内容
```

脚本会复制整个仓库（排除 `target/`、`.git/`），替换主应用 crate 名、`AppState` 服务名、tracing target 前缀、`*_WEB__` 配置前缀以及 `Dockerfile` / `entrypoint.sh` 二进制名，同时保持 `tibba-*` crate path 依赖不变。

---

## 路径二：自行组装

### 1. 选择需要的 crate 与 feature

- 分层职责与 feature 矩阵：[crates.md](crates.md)
- Crate 间依赖拓扑：[modules.md](modules.md)（通过 `make mermaid` 生成）

### 2. 对齐依赖版本

- 第三方 crate 版本与 `tibba-*` 版本号均以根 [Cargo.toml](../Cargo.toml) 为唯一真相。
- 独立项目中展开 `workspace = true` 并去掉 `[workspace]` 相关段落。

### 3. 主应用模块骨架

以 [src/main.rs](../src/main.rs) 为权威入口，当前应用层包含 7 个模块目录/文件：

| 模块 | 文件 | 职责 |
|------|------|------|
| `config` | [config.rs](../src/config.rs) | 同步加载内嵌 TOML 与 `*_WEB__` 环境变量，初始化密码 pepper 与 Session 配置 |
| `metrics` | [metrics.rs](../src/metrics.rs) | 安装 Prometheus recorder 并提供 `/metrics` 端点 |
| `app_ctx` | [app_ctx.rs](../src/app_ctx.rs) | 显式初始化 `AppCtx`（`AppState`、`PgPool` + 自动迁移、`RedisCache`） |
| `models` | [models/](../src/models/) | 应用级业务模型（精简版 `UserModel`，与 `users` 表对应，可自由扩展） |
| `routers` | [routers/](../src/routers/) | 应用级业务路由（`/healthz`、`/readyz` 与 `/users/*` 登录防爆破/会话路由） |
| `openapi` | [openapi.rs](../src/openapi.rs) | 聚合路由 OpenAPI 文档并在 dev/test 下挂载 Scalar API Reference UI |
| `router` | [router.rs](../src/router.rs) | 构建 readiness 探针并挂载应用完整路由树 |

生命周期钩子：业务模块可通过 `tibba_runtime::register_task` 注册启停钩子，[src/main.rs](../src/main.rs) 会在 DB/Redis 初始化后按序执行 `run_before_tasks()`，并在 HTTP 优雅排空后、连接池关闭前执行 `run_after_tasks()`。

中间件栈统一通过 `tibba_middleware::apply_middleware_stack` 挂载，无需手写冗长的 `.layer(...)` 链。

### 4. 配置与数据库

- 默认配置项：[configs/default.toml](../configs/default.toml)
- 环境变量覆盖与 `*_FILE` 密钥文件机制：[tibba-config README](../tibba-config/README.md)
- 数据库初始 Schema：[migrations/20260101000000_init.sql](../migrations/20260101000000_init.sql)（启动时由 `sqlx::migrate!` 自动应用）

### 5. 自检清单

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
