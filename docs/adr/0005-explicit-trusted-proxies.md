# 可信代理必须显式配置

原实现把任何回环/私网对端都当作可信代理，并取 `X-Forwarded-For` 最左项作为客户端 IP。这使任意内网主机都能伪造客户端 IP，绕过应用凭证的 IP 白名单、限流与登录防爆破。决定：只有 `basic.trusted_proxies` 中声明的 CIDR 是可信代理，默认为空（只使用 TCP 对端地址）；对端可信时从 `X-Forwarded-For` 右往左跳过可信代理，取第一个不可信地址。

## Consequences

- 部署在 LB / Ingress 之后时必须配置 `trusted_proxies`，否则所有请求的客户端 IP 都会是代理地址（限流会把所有人算成同一来源）。
