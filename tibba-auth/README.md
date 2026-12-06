# tibba-auth

**认证与授权**

> **分层**：标准（Standard）

提供基于签名 Cookie + Redis 的会话认证与轻量权限守卫（不依赖 `sqlx` 或 `tibba-model`）：

- **Session + Cookie**：签名 Cookie + Redis 会话存储、`UserSession` / `AdminSession` 提取器、按用户或角色批量撤销会话
- **RBAC 守卫**：`permission_grants` 通配符权限匹配与 `require_permission` 路由中间件

## 依赖

依赖：`tibba-cache`、`tibba-error`、`tibba-runtime`、`tibba-util`

## 相关文档

- [crate 分层说明](../docs/crates.md)
- [模块依赖图](../docs/modules.md)
