# tibba-cache

**Redis 缓存**

> **分层**：核心（Core）— REST 脚手架底座

连接池、KV/结构体缓存、分布式锁、计数器（限流/防爆破）与进程内请求合并（singleflight）。

## URI 参数

```
redis://127.0.0.1:6379?pool_size=20&response_timeout=5s&slow=200ms
```

| 参数 | 默认 | 说明 |
|------|------|------|
| `pool_size` | `10` | 连接池大小 |
| `connection_timeout` | `3s` | 建连超时 |
| `wait_timeout` | `3s` | 从池中等待可用连接的超时 |
| `recycle_timeout` | `300ms` | 归还前健康检测（PING）超时 |
| `idle_timeout` | `10m` | 空闲超过即丢弃，不复用 |
| `max_conn_age` | `24h` | 连接最大存活时间 |
| `response_timeout` | `5s` | **单次命令响应超时；`0` = 不超时** |
| `slow` | `200ms` | 慢命令阈值，交由应用侧 `stat_callback` 判定 |
| `recycle_min_idle` | `1s` | 空闲不足该时长的连接跳过 PING 探活；`0` = 每次都探活 |

时长均为 humantime 格式（`5s` / `200ms` / `10m` / `24h`）。

### `response_timeout` 为什么必须可配

redis-rs 1.x 默认 **500ms**，大 pipeline、慢 Lua 脚本、大范围 `SCAN` 都会被截断。
deadpool-redis 自带 Manager 不暴露该配置，因此单节点与集群都改用自建 Manager，在建连时注入 URI 值，保证**池内**连接也生效。

## 慢命令统计

`stat_callback` 收到 `RedisCmdStat { cmd, elapsed, error, intentional_block }`。

`BRPOP` 等阻塞命令在**成功**时通过 `is_intentional_blocking_command` 跳过慢命令回调；出错仍上报，并带 `intentional_block = true` 供调用方分流。

## 热点路径与扩展原语

- **原子消费（`GETDEL`）**：`RedisCache::get_del` / `get_del_struct` 在单条 Redis 命令内读取并删除键，避免一次性登录挑战等场景的 TOCTOU 竞态
- **分布式锁与限流**：`lock`（仅靠 TTL 释放，适合定时任务去重）、`lock_with_token` + Lua CAS 释放、`rate_limit_sliding`（滑动窗口跨实例共享限流）、`eval`（EVALSHA 自动回退）、`get_or_set`（进程内 singleflight 回源合并）
- **凭证撤销**：`revocation` 模块提供 `revoke_user_credentials` / `revoke_role_credentials` / `is_credential_revoked`
- **配置脱敏**：`RedisConfig` 的 `Debug` 实现自动屏蔽 `password` 与节点 URI 中的 userinfo（`scheme://***@host:port`）

## 依赖

依赖：tibba-config, tibba-error, tibba-util

## 相关文档

- [crate 分层说明](../docs/crates.md)
- [模块依赖图](../docs/modules.md)
