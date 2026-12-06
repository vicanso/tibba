# tibba-model

**PostgreSQL 连接池、查询辅助与可选任务队列**

> **分层**：标准（Standard）

提供 PostgreSQL 连接池初始化（`sql::new_pg_pool`、`sql::ping_db`）、`sqlx` 错误语义映射、安全分页/排序白名单与 LIKE 转义（`ModelListParams`、`push_order_by`、`escape_like`）、状态枚举 `Status`、以及可选的基于 Postgres `FOR UPDATE SKIP LOCKED` 的异步任务队列（`job` feature → `tibba_model::job`）。

## Features

| Feature | 默认 | 说明 |
|---------|------|------|
| `job` | 关 | 启用 `tibba_model::job`（Postgres `FOR UPDATE SKIP LOCKED` 异步任务队列、指数退避重试、崩溃回收与死信队列；表结构见 `tibba_model::job::JOBS_SCHEMA_SQL`） |

## URI 参数

`database.uri`（或环境变量 `TIBBA_WEB__DATABASE__URI`）支持以下连接池查询参数（时长使用 humantime 格式，如 `15s`、`60s`、`6h`）；建连前会剥离这些参数，其余 Postgres 参数（如 `sslmode`、`application_name` 等）原样透传给 `sqlx`：

| 参数 | 默认值 | 说明 |
|------|--------|------|
| `max_connections` | `10` | 连接池最大连接数（2–1000） |
| `min_connections` | `0` | 最小保活连接数（0–1000）；启动期仍会预建 1 条连接做预检 |
| `connect_timeout` | `15s` | 建连与取连接等待上限（`acquire_timeout`） |
| `idle_timeout` | `60s` | 空闲连接回收超时 |
| `max_lifetime` | `6h` | 连接最大存活时间 |
| `test_before_acquire` | `true` | 取出空闲连接前是否执行健康检测 |
| `slow` | `1s` | 单条 SQL 慢查询 `WARN` 告警阈值；`0s` 表示关闭（兼容 `slow_threshold`） |
| `acquire_slow` | `2s` | 取连接（含新建握手）慢告警阈值；`0s` 表示关闭（兼容 `acquire_slow_threshold`） |

## 依赖

依赖：`tibba-config`、`tibba-error`、`tibba-util`（启用 `job` feature 时额外引入 `dashmap`、`metrics`、`tokio/time`、`tokio/sync`）

## 相关文档

- [crate 分层说明](../docs/crates.md)
- [模块依赖图](../docs/modules.md)
