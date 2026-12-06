# tibba-model

**PostgreSQL 连接池、查询辅助与可选任务队列**

> **分层**：标准（Standard）

提供 PostgreSQL 连接池初始化（`sql::new_pg_pool`、`sql::ping_db`）、`sqlx` 错误语义映射、安全分页/排序白名单与 LIKE 转义（`ModelListParams`、`push_order_by`、`escape_like`）、状态枚举 `Status`、以及可选的基于 Postgres `FOR UPDATE SKIP LOCKED` 的异步任务队列（`job` feature → `tibba_model::job`）。

## Features

| Feature | 默认 | 说明 |
|---------|------|------|
| `job` | 关 | 启用 `tibba_model::job`（Postgres `FOR UPDATE SKIP LOCKED` 异步任务队列、指数退避重试、崩溃回收与死信队列；表结构见 `tibba_model::job::JOBS_SCHEMA_SQL`） |

## 依赖

依赖：`tibba-config`、`tibba-error`、`tibba-util`（启用 `job` feature 时额外引入 `dashmap`、`metrics`、`tokio/time`、`tokio/sync`）

## 相关文档

- [crate 分层说明](../docs/crates.md)
- [模块依赖图](../docs/modules.md)
