# 内置底座运维台，而非业务管理后台

脚手架在 `admin/` 中内置一个**受限于底座能力**的运维台（Vite + React 19 + TypeScript + Tailwind CSS v4 + 精简 shadcn/ui），通过可选 Cargo feature `embed-admin` 内嵌并挂载于 `/admin` 子路径下。

## 边界

- **只管底座，不管业务**：仅覆盖登录/注册（含首个 `su` 超管冷启动引导）、用户启停与角色分配、应用凭证管理（`app_id` / 一次性 `app_secret` 展示与签名示例）、任务队列与死信排查/重放、以及个人资料与密码修改；**不收编**示例资源 `Note` 或任意业务 CRUD。
- **独立挂载，不占根路径**：运维台仅服务于 `/admin/*`（资源文件缺失返回 `404`），`/` 与未知 `/api/*` 路径保持 `404`，并校验 `basic.prefix` 不与 `/admin` 冲突。
- **OpenAPI 契约锁死**：由 `export-openapi` 导出规格并通过 `openapi-typescript` 生成 `admin/src/api/schema.d.ts`，CI 强制校验 `schema.d.ts` 无未同步变更并执行前端 `lint` 与 `build`，防止跨端漂移腐烂（ADR-0001）。
- **可一键剥离**：`default = []` 保持纯 Rust 默认编译；`Dockerfile` 支持 `--build-arg EMBED_ADMIN=0` 构建纯 API 镜像；`scripts/init-project.sh --no-admin` 可在派生时完全移除 `admin/` 与 `embed-admin`。

## Consequences

- 开发者与运维开箱即可完成 `login/challenge` 登录、首个超管引导、一次性 `app_secret` 拷贝与死信重放，无需手算 SHA-256 或拼 `curl`。
- 派生项目需要纯无头 REST 服务时可在派生阶段一键移除，无需手动清理前端与构建脚本。
