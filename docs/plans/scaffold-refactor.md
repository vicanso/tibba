# 脚手架重构实施规格

本文件是 grilling 会话的落地规格，供实现 agent 按工作流逐个实施。术语以 [CONTEXT.md](../../CONTEXT.md) 为准，决策理由见 [docs/adr/](../adr/)。

## 通用要求

- 每个工作流（WS）独立提交，按编号顺序实施；WS2 是安全修复，必须先于 WS5。
- 遵守 [CLAUDE.md](../../CLAUDE.md)：snafu 错误模式、链式 `with_xxx` 配置、禁止 `unwrap`。
- 每个 WS 完成后必须通过：
  - `cargo fmt --all -- --check`
  - `cargo clippy --workspace --all-targets --all-features -- --deny=warnings`
  - `cargo clippy --workspace --all-targets --no-default-features -- --deny=warnings`
  - `cargo test --workspace --all-features`（WS3 起需要 `make deps-up` 启动的 PG/Redis）
- 新增 migration 一律新文件，不修改 `migrations/20260101000000_init.sql`。

## 决策摘要

| # | 决策 |
|---|------|
| 1 | 模板仓库，不发布 crates.io（ADR-0001） |
| 2 | 用户会话双通道：Cookie / Bearer 用户令牌，不用 JWT；CSRF 仅 Cookie 通道（ADR-0002） |
| 3 | 应用凭证：query 中 HMAC 签名 + 必填 IP 白名单 + 直接绑定权限码（ADR-0003） |
| 4 | 应用凭证经 `/apps` REST 管理，`app:*` 只能授予用户 |
| 5 | 删除 `tibba-opendal`；保留 `tibba-request` 并内置出站应用签名器 |
| 6 | 启用 `job` 与 `scheduler`，`jobs` 表纳入 migration（ADR-0004） |
| 7 | 删除 `tibba-cache` 两级缓存、失效广播、`TtlFifoStore`、专用阻塞连接 |
| 8 | 幂等中间件作用域改为基于主体 |
| 9 | 新增示例资源 Note |
| 10 | `docker-compose.yml` + CI services + `#[sqlx::test]` |
| 11 | 生产 JSON 日志，`LOG_FORMAT` 可覆盖 |
| 12 | 错误响应保持现有自定义格式（不改 RFC 9457） |
| 13 | 限流按主体计数，未认证按客户端 IP；全局配额 |
| 14 | 保持 10 个 crate，不合并 |
| 15 | 防重放的「登录令牌」改名为登录挑战；`/login` 增加 `transport` |
| 16 | 可信代理显式配置（ADR-0005） |

---

## WS1 精简

1. 删除 `tibba-opendal/` 目录；从根 `Cargo.toml` 的 `[workspace] members` 删除 `"tibba-opendal"`，从 `[workspace.dependencies]` 删除 `opendal`。
2. 删除发布设施：
   - 删除 `scripts/publish.sh` 与 Makefile 的 `publish` 目标。
   - 根 `Cargo.toml` `[workspace.dependencies]` 中所有 `tibba-* = { path = ..., version = "0.3.0" }` 去掉 `version`。
   - `bump_version.sh` 保留，删除「同步 path 依赖 version」逻辑与 crates.io 相关注释。
   - `docs/crates.md` 删除「发布」章节与「按 DAG 分批发布」表述；Core/Standard 分层保留，仅作为依赖方向规则（Core 不依赖 Standard）。
   - `.github/workflows/publish.yml` 是 Docker 镜像发布，保留。
3. `tibba-cache`：
   - 删除 `src/two_level_store.rs`、`src/invalidation.rs`、`src/ttl_fifo_store.rs` 及其 `mod`/`pub use`。
   - 删除 `pool.rs` / `cache.rs` 中的 `dedicated_blocking_conn`、`dedicated_command_conn` 及仅为其服务的代码。
   - `single_flight.rs` 保留（`get_or_set` 使用）。
   - 更新 `src/lib.rs` 顶部「热点路径约定」表：删除 Feature flag、长阻塞、专用短写三行；「API Key 校验」行改为「应用凭证校验 | `get_or_set` + 短 TTL + 负缓存 | 变更时删除缓存键立即生效」。删除池化 vs 专用阻塞连接小节。
   - 删除因此不再使用的依赖（以编译器/`cargo machete` 为准）。
4. `tibba-cache/src/revocation.rs` 文档注释删除 JWT 相关表述（只剩用户会话）。
5. 验收：`grep -rnE "tibba-opendal|tibba_opendal|TwoLevelStore|TtlFifoStore|tibba-feature|dedicated_blocking_conn|JWT" --include='*.rs' --include='*.toml' --include='*.md' --include='*.sh' . | grep -v '^./target' | grep -v '^./docs/adr' | grep -v '^./docs/plans'` 无输出；`make mermaid` 重新生成 `docs/modules.md`。

## WS2 可信代理（安全修复）

1. 根 workspace 新增依赖 `ipnet`（CIDR 解析）。
2. `src/config.rs` 的 `BasicConfig` 新增 `trusted_proxies: Vec<String>`（默认空，env `TIBBA_WEB__BASIC__TRUSTED_PROXIES`）；启动校验时逐项解析为 `IpNet`，非法 CIDR 启动失败。单个 IP 允许写作 `10.0.0.1`（视为 /32 或 /128）。
3. `tibba-middleware` 新增全局可信代理集合：`pub fn set_trusted_proxies(nets: Vec<IpNet>)`（`OnceLock`，`main` 在挂中间件前调用一次；未调用等价于空）。
4. 重写 `tibba-middleware/src/lib.rs` 的 `ClientIp` 提取器，删除 `is_trusted_proxy`（私网即可信）：
   - `peer = ConnectInfo` 对端 IP（`to_canonical()`）。
   - 若 `peer` 不在可信集合 → 客户端 IP = `peer`，忽略所有转发头。
   - 否则解析 `X-Forwarded-For` 全部条目，**从右往左**逐个跳过属于可信集合的地址，取第一个不可信地址；无法解析的条目视为终止并取其右侧最后一个已解析地址；全部可信或无 XFF 时依次回退 `X-Real-Ip`（仅在对端可信时采信）→ `peer`。
5. 全仓库其它自行解析 XFF 的地方统一改用 `ClientIp` 的同一函数（抽出 `pub fn resolve_client_ip(peer, headers) -> IpAddr`）：`idempotency.rs` 的 `client_ip_from_headers`、`stats.rs` 中用于客户端 IP 的字段（原始 XFF 头可继续作为独立日志字段记录）。
6. 单元测试（必须覆盖）：未配置时伪造 XFF 不生效；对端可信时 `XFF: 1.2.3.4, 10.0.0.9`（10.0.0.0/24 可信）得到 `1.2.3.4`；`XFF: <伪造>, 5.6.7.8` 得到 `5.6.7.8`；IPv4-mapped IPv6 对端；全部可信回退。
7. README 环境变量表新增 `TIBBA_WEB__BASIC__TRUSTED_PROXIES`，并注明部署在 LB/Ingress 后必须配置。

## WS3 基础设施

1. 仓库根新增 `docker-compose.yml`：`postgres:18-alpine`（5432，用户/库/口令与 `.env.example` 的 `TIBBA_WEB__DATABASE__URI` 一致，带 healthcheck）、`redis:7-alpine`（6379，带 healthcheck）。同步修改 `.env.example` 使连接串与 compose 一致。
2. Makefile 新增 `deps-up`（`docker compose up -d --wait`）、`deps-down`、`test`（`cargo test --workspace --all-features`）。README「快速开始」的手写 `docker run` 替换为 `make deps-up`。
3. 集成测试：
   - 使用 `#[sqlx::test(migrations = "./migrations")]`，每个测试独立库；连接来自 `DATABASE_URL`。
   - 新增 `tests/common/mod.rs`：给定 `PgPool` 与随机 Redis 键前缀构造完整 `Router`（与生产同一套中间件栈），提供登录、签名请求等辅助函数。
   - Redis 隔离：每个测试使用随机前缀（如 `test:<uuid>:`）；`RedisCache` 若不支持全局前缀，在 WS3 中为其增加 `with_prefix`。
   - 依赖未启动时连接失败的错误信息需提示 `make deps-up`。
4. `.github/workflows/ci.yml`：`check` job 增加 `services: postgres / redis`（版本同 compose，带 health 选项），设置 `DATABASE_URL` 与 Redis URI 环境变量。
5. JSON 日志（`src/main.rs::init_logger`）：
   - workspace 的 `tracing-subscriber` 增加 `json` feature。
   - 环境变量 `LOG_FORMAT=json|pretty`；未设置时 `is_production()` → json，否则 pretty。
   - json 模式关闭 ANSI，保留时间戳、target、span 字段（`request_id` 等必须作为独立 JSON 字段出现）。
   - README 环境变量表新增 `LOG_FORMAT`。

## WS4 主体、Bearer 通道与登录挑战

1. `tibba-auth` 新增主体类型：
   - `pub enum Principal { User(Session), App(AppPrincipal) }`；`pub struct AppPrincipal { app_id: String, permissions: Vec<String> }`（私有字段 + getter）。
   - `Principal::has_permission(&str)` / `require_permission(&str)`（复用 `permission_grants`）；`Principal::scope_key() -> String` 返回 `user:<user_id>` 或 `app:<app_id>`；未登录访客无 Principal。
   - `Principal` 实现 `FromRequestParts`：扩展中已有 `AppPrincipal`（由 WS5 中间件写入）则为 App，否则加载 `Session`，已登录为 User，否则 401。
   - `rbac::require_permission` 中间件改为基于 `Principal`，用户与应用一视同仁。
   - `UserSession` / `AdminSession` 提取器语义不变（只接受用户）。
2. Bearer 通道（`tibba-auth/src/session/session.rs`）：
   - 用户令牌格式：`<session_id>.<base64url_nopad(HMAC-SHA256(session_key, session_id))>`，`session_key` 与签名 Cookie 使用同一把 `Key`。校验用恒定时间比较。Redis 中的会话存储结构不变。
   - `Session` 记录本次请求的会话通道（`Cookie | Bearer`）。
   - 提取顺序：请求带 `Authorization: Bearer <token>` → Bearer 通道（忽略会话 Cookie）；否则读签名 Cookie。令牌格式非法或签名不符 → 视为访客（与畸形 Cookie 的处理一致），不返回 500。
   - Bearer 通道的响应**不得**下发会话 `Set-Cookie`（`with_session_cookie` 按通道分支）。
3. 登录（`src/routers/user.rs`）：
   - `LoginParams` 新增 `transport: SessionTransport`（`"cookie" | "bearer"`，默认 `cookie`）。
   - `transport=bearer` 时响应体（`UserMeResp`）额外返回 `token` 与 `expires_at`，不下发 Cookie。
   - 会改变会话 id 的接口（`change_password` 轮换、登录）在 Bearer 通道下必须在响应体返回新 `token`；`/refresh` 只续期不换 id，令牌不变（若实现上换 id，同样返回新令牌）。
   - `/logout` 对两种通道都销毁 Redis 会话；Bearer 通道即等于撤销当前令牌。
4. 登录挑战改名（概念、标识符、JSON 字段、OpenAPI、注释全部改）：
   - 路由 `GET /users/login/token` → `GET /users/login/challenge`。
   - `LoginTokenResp` → `LoginChallengeResp`；`login_token` handler → `login_challenge`。
   - `LoginParams.token` → `LoginParams.challenge`（`ts`、`hash` 保持）；注释中「防重放令牌」改为「登录挑战」。
   - 完成后 `grep -rn "login/token\|LoginToken\|login_token" src tests docs README.md` 无输出。
5. CSRF（`tibba-middleware/src/csrf.rs`）：删除 `x-api-key` 豁免；豁免条件改为「请求为 Bearer 通道（带 `Authorization: Bearer`）或为应用签名请求（query 含 `app_id`）」。
6. 集成测试：Cookie 登录 + `/me`；Bearer 登录 + `/me`（无 Set-Cookie）；Bearer 请求写接口无需 CSRF；Cookie 写接口缺 CSRF 被拒；改密后旧令牌失效、新令牌可用；登出后令牌失效；撤销用户后两种通道均失效。

## WS5 应用凭证

1. Migration `migrations/<ts>_apps.sql`：

   | 列 | 类型 | 说明 |
   |----|------|------|
   | id | BIGINT IDENTITY PK | |
   | app_id | VARCHAR(64) NOT NULL | 唯一（`WHERE deleted_at IS NULL` 部分唯一索引） |
   | name | VARCHAR(128) NOT NULL | |
   | secret_ciphertext | TEXT NOT NULL | `app_secret` 密文 |
   | permissions | JSONB NOT NULL DEFAULT '[]' | 权限码列表 |
   | allowed_ips | JSONB NOT NULL DEFAULT '[]' | CIDR 字符串列表 |
   | status | SMALLINT NOT NULL DEFAULT 1 | 1=启用 0=禁用 |
   | remark | VARCHAR(255) NOT NULL DEFAULT '' | |
   | created_by | BIGINT NOT NULL | 创建者用户 id |
   | last_used_at | TIMESTAMP NULL | |
   | created / modified | TIMESTAMP NOT NULL DEFAULT now() | |
   | deleted_at | TIMESTAMP NULL | 软删除 |

2. 凭证生成与存储：
   - `app_id = "app_" + 24 位小写字母数字随机串`；`app_secret = base64url_nopad(32 字节 getrandom)`。
   - 加密：`SecretCipher::from_app_secret(basic.secret, "app_credential")` + `encrypt_with_aad(app_secret, app_id)`；解密同 AAD。
   - `app_secret` 明文只在「创建」与「轮换」响应中返回一次，任何查询接口不返回。
3. 管理路由 `/apps`（只允许 `Principal::User`；应用主体访问一律 403）：
   - `POST /apps`（`app:write`）创建，返回 `app_id` 与 `app_secret`。
   - `GET /apps`（`app:read`）分页列表；`GET /apps/{app_id}`（`app:read`）详情。
   - `PATCH /apps/{app_id}`（`app:write`）可改 `name`、`permissions`、`allowed_ips`、`status`、`remark`。
   - `POST /apps/{app_id}/secret`（`app:write`）轮换密钥，返回新 `app_secret`，旧密钥立即失效。
   - `DELETE /apps/{app_id}`（`app:write`）软删除。
   - 校验：`permissions` 非空；不得包含 `*`；不得包含以 `app:` 开头的权限码；每项须为合法权限码格式。`allowed_ips` 非空且每项为合法 CIDR/IP。
   - 任何修改、轮换、删除后立即删除该应用的 Redis 缓存键。
4. 应用签名认证中间件（`tibba-middleware` 新增 `app_auth`，挂在 `apply_middleware_stack` 中 session/CSRF 之前、`entry`/`stats` 之后）：
   - 触发：query 含 `app_id` 即为应用签名请求（此时不再按用户会话认证）；否则直通。
   - `app_id`、`app_ts`、`app_sign` 任一缺失 → 401。
   - `|now - app_ts| > 60` 秒 → 401。
   - 读取凭证：`RedisCache::get_or_set`，键 `app:cred:<app_id>`，TTL 60s，不存在的 `app_id` 做负缓存；凭证需 `status=1` 且未删除，否则 401。
   - 客户端 IP（WS2 的 `ClientIp`）不在 `allowed_ips` 任一 CIDR 内 → 403。
   - 计算 `hex_lower(HMAC-SHA256(app_secret, "{app_id}\n{app_ts}\n{METHOD}\n{PATH}"))`：`METHOD` 为大写方法名；`PATH` 为服务端收到的原始 URI path（含配置的 `basic.prefix`，保持 percent-encoding 原样，不含 query）。与 `app_sign` 恒定时间比较，不等 → 401。
   - 校验通过：从请求 URI 的 query 中移除 `app_id`、`app_ts`、`app_sign`（保留其余参数与顺序），把 `AppPrincipal` 放入 extensions，并在 `tibba_runtime::CTX` 中记录 `app_id` 供日志使用。服务端访问日志记录剥离前的原始 URI。
   - `last_used_at`：通过 Redis `SET app:used:<app_id> 1 NX EX 60` 节流，命中时 `tokio::spawn` 异步 `UPDATE`，失败只记日志。
   - 401/403 错误使用 `tibba_error` 现有格式，category `app_auth`，不在响应中区分「app 不存在」与「签名错误」。
5. `tibba-request` 出站签名器：新增 `AppSigner::new(app_id, app_secret)`，作为客户端拦截器在发送前按同一规则追加三个 query 参数（`app_ts` 取当前时间，`METHOD`/`PATH` 取自最终请求 URL）。提供与服务端互通的单元测试（同一输入，签名一致）。
6. 权限：`permissions_for_roles`（`src/routers/user.rs`）中 `admin` 角色获得 `app:*`；`su` 仍为 `*`。
7. 集成测试：创建应用并用 `AppSigner` 调用成功；签名错误 401；过期 `app_ts` 401；IP 不在白名单 403；权限不足 403；禁用/删除/轮换后旧凭证立即失效；应用主体调用 `/apps` 403；创建时含 `*` 或 `app:*` 被拒；`allowed_ips` 为空被拒；业务 handler 收到的 query 不含三个认证参数。

## WS6 限流与幂等改为基于主体

1. 限流：`RedisIpRateLimit` 泛化为 `RedisRateLimit`，计数键 = 有主体时 `Principal::scope_key()`，否则 `ip:<ClientIp>`。
   - 新增配置段 `[rate_limit]`（`configs/default.toml`）：`user`（默认 600）、`app`（默认 1200）、`anonymous`（默认 120），单位为每分钟请求数；`0` 表示不限制。挂在整个 API 路由上。
   - 登录、注册现有的按 IP 限流保持不变。
2. 幂等（`tibba-middleware/src/idempotency.rs`）：作用域改为 `Principal::scope_key()`，无主体时回退 `ip:<ClientIp>`；删除 `x-api-key`、Authorization/Cookie 指纹分支。其余协议不变。
3. 测试：同一 IP 下两个不同应用互不挤占配额；同一幂等键在不同主体下不串响应。

## WS7 任务队列与定时任务

1. 主应用 `Cargo.toml` 启用 `tibba-model` 的 `job` 与 `tibba-runtime` 的 `scheduler`（默认开启，不再是可选 feature）。
2. Migration `migrations/<ts>_jobs.sql`：内容为 `tibba_model::job::JOBS_SCHEMA_SQL` 的 DDL。
3. 配置段 `[job]`：`concurrency`（默认 4）。
4. 生命周期（`src/main.rs`）：DB/Redis 初始化与 `run_before_tasks()` 之后启动 job worker 与 scheduler；停机顺序为「停止接收请求 → HTTP 排空 → 停止 scheduler → 停止 job worker 并等待在途任务（受停机超时约束）→ `run_after_tasks()` → 关闭连接池」。
5. 定时任务（以 Redis `lock` 保证多实例单例）：
   - 每日清理：硬删除 `deleted_at` 早于 30 天的 `apps` 与 `notes` 行。
   - 每小时：死信数量写入 metrics gauge（如 job 模块尚未提供则新增）。
6. 示例任务见 WS8（`note_created`）。

## WS8 示例资源 Note

1. Migration `migrations/<ts>_notes.sql`：`id BIGINT IDENTITY PK`、`title VARCHAR(200) NOT NULL`、`content TEXT NOT NULL DEFAULT ''`、`created_by VARCHAR(80) NOT NULL`（主体 `scope_key`）、`status SMALLINT NOT NULL DEFAULT 1`、`created`/`modified TIMESTAMP NOT NULL DEFAULT now()`、`deleted_at TIMESTAMP NULL`。
2. `src/models/note.rs` + `src/routers/note.rs`，路由 `/notes`，用户与应用均可调用：
   - `GET /notes`（`note:read`）：分页、排序、标题 keyword 搜索，使用 `tibba-model` 的安全分页/排序/LIKE 辅助。
   - `GET /notes/{id}`（`note:read`）。
   - `POST /notes`（`note:write`）：挂幂等中间件；在同一事务中插入 note 并 `enqueue_tx` 一个 `note_created` 任务（payload 含 note id）。
   - `PATCH /notes/{id}`、`DELETE /notes/{id}`（`note:write`，软删除）。
   - 请求体使用 `validator` 校验；全部带 OpenAPI 注解并合并进 `src/openapi.rs`。
3. `note_created` 任务处理器：记录日志（演示幂等处理：按 note id 判断已处理则跳过）。
4. 权限：`permissions_for_roles` 中任何已登录用户获得 `note:read`、`note:write`；`admin` 额外 `note:*`、`app:*`。
5. 集成测试：Cookie、Bearer、应用签名三种主体均可 CRUD；无权限 403；同一 `Idempotency-Key` 重复 POST 返回 `x-idempotency-replay` 且只插入一行；创建后 `jobs` 表存在对应 `note_created` 行；事务回滚时 note 与 job 都不存在。
6. `docs/scaffold.md` 增加「删除示例资源」说明：删 `notes` migration、`models/note.rs`、`routers/note.rs` 及路由注册。

## WS9 文档收尾

- 更新 `README.md`（架构速览中间件栈加入 `app_auth`；路由列表加入 `/apps`、`/notes`、`/users/login/challenge`；环境变量表；`make deps-up`）。
- 更新 `docs/crates.md`（10 个 crate、`tibba-cache` 职责去掉两级缓存、`tibba-request` 增加应用签名器、`tibba-auth` 增加主体与 Bearer 通道）、`docs/scaffold.md`、`docs/modules.md`（`make mermaid`）。
- 若实现中出现新的领域术语，先更新 `CONTEXT.md`；若推翻某项 ADR 决策，新增 ADR 并将旧 ADR 标记 superseded。
