# 应用凭证：query 参数中的 HMAC 签名 + 必填来源 IP 白名单

内部系统之间的调用需要一个不依附任何用户的机器身份。决定：应用在 query 中携带 `app_id`、`app_ts`、`app_sign`，其中 `app_sign = hex(HMAC-SHA256(app_secret, "{app_id}\n{app_ts}\n{METHOD}\n{PATH}"))`，时间窗 ±60 秒；每个应用凭证必须配置非空的来源 IP 白名单；权限直接绑定权限码列表（不绑定角色，不可授予 `*`，不可授予 `app:` 管理权限）。

## Considered Options

- Bearer API Key：每个请求都传输明文密钥，一旦落入网关或代理日志即长期可用，且服务端只能存哈希、无法做签名。
- 带 nonce 与 body 哈希的完整请求签名：可防重放与防篡改，但调用方仅限内网，复杂度（body 缓冲、query 规范化、nonce 存储）不值。
- 参数放在 header：代理默认不记录 header，内网排障困难。放在 query 是为了让沿途代理日志可追踪调用方。
- 权限绑定角色：给角色加权限会让所有绑定该角色的应用隐式扩权。

## Consequences

- 签名会进入沿途代理日志，60 秒窗口内可对同一 method + path 重放。接受此风险，因为仅限内网且有 IP 白名单兜底。
- 不签业务 query 参数与 body：请求内容不受签名保护。
- `app_secret` 必须可解密，因此以 `basic.secret` 派生的密钥加密存储；轮换 `basic.secret` 时必须重新加密全部应用凭证。
- IP 白名单依赖可信的客户端 IP，见 ADR-0005。
