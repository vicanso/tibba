# 后台任务使用 Postgres 队列，不引入外部消息队列

任务队列基于 Postgres `FOR UPDATE SKIP LOCKED`（`tibba-model` 的 `job`），定时任务使用进程内 cron 调度并以 Redis 锁保证多实例单例。选择 Postgres 的关键是事务性入队：业务数据与任务在同一个事务中提交，消除双写不一致；同时不新增基础设施依赖。

## Consequences

- 任务吞吐受 Postgres 限制；高吞吐场景的派生项目需自行替换为专用消息队列。
- 任务语义为至少一次，处理方必须幂等。
