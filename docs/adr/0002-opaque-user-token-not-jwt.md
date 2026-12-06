# 用户令牌是对 Redis 用户会话的不透明引用，不使用 JWT

脚手架需同时服务浏览器（Cookie 通道）与移动端、脚本等非浏览器客户端（Bearer 通道）。两种会话通道指向同一个存放在 Redis 的用户会话，用户令牌只是对会话 id 的签名引用。

## Considered Options

- JWT：撤销需额外维护黑名单，签名密钥轮换复杂，且会话内的角色/权限快照无法及时收回；而 Cookie 通道本就每个请求读一次 Redis，无状态的收益不成立。

## Consequences

- 撤销、登出、改密吊销对两种通道同时生效。
- CSRF 只在 Cookie 通道校验；Bearer 通道与应用签名请求不受 CSRF 约束。
