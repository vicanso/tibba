# tibba

tibba 是 REST HTTP 服务的模板仓库：派生项目整体复制后直接修改。本文件是项目的统一语言表，只定义术语，不描述实现。

## 身份与鉴权

**主体（Principal）**:
发起一次请求的身份，只有两种：用户会话或应用。所有授权判断都针对主体进行。
_Avoid_: 调用者、caller、identity

**用户（User）**:
在本系统注册、凭账号与口令登录的人。
_Avoid_: 账户（account 仅指登录名）

**用户会话（User Session）**:
用户登录后建立的、有有效期且可撤销的登录态；同一个用户会话可经任一会话通道携带。
_Avoid_: 登录态、单独使用的 session

**会话通道（Session Transport）**:
携带用户会话的方式，只有 Cookie 与 Bearer 两种。
_Avoid_: 登录方式、mode

**用户令牌（User Token）**:
经 Bearer 通道携带的用户会话凭证。「令牌」一词只用于此概念。
_Avoid_: access token、JWT、登录令牌

**登录挑战（Login Challenge）**:
登录前领取、短时有效的防重放值，提交登录时必须附带。
_Avoid_: 登录令牌、login token

**撤销（Revocation）**:
使某用户或某角色在某一时刻之前建立的全部用户会话失效。
_Avoid_: 踢下线

**登出（Logout）**:
用户主动结束自己当前的用户会话。
_Avoid_: 注销

**应用（App）**:
以应用凭证而非用户身份调用本服务的内部系统。
_Avoid_: 服务账号、service account、client

**应用凭证（App Credential）**:
发给应用的 `app_id` 与 `app_secret`，附带权限码列表与来源 IP 白名单。
_Avoid_: API Key、access key、服务凭证

**应用签名（App Signature）**:
应用用 `app_secret` 为单次请求计算的签名值，证明请求出自该应用且处于有效时间窗内。
_Avoid_: app_hash、token

**来源 IP 白名单（IP Allowlist）**:
应用凭证允许发起请求的来源地址范围，必须非空。
_Avoid_: ACL、IP 黑名单

**可信代理（Trusted Proxy）**:
部署方显式声明、其转发头可被采信的反向代理地址；未声明的一律不可信。
_Avoid_: 内网代理

**客户端 IP（Client IP）**:
按可信代理规则解析出的请求真实来源地址。
_Avoid_: remote addr、对端 IP（对端 IP 可能是代理）

## 授权

**权限码（Permission Code）**:
授权判断的最小单位，形如 `resource:action`，支持 `resource:*` 与 `*` 通配。
_Avoid_: 权限点、scope

**角色（Role）**:
权限码的具名集合，只授予用户；应用不持有角色。
_Avoid_: 用户组

**超级管理员（Super Admin）**:
持有 `su` 角色、因而获得 `*` 权限码的用户；只能经配置引导授予。
_Avoid_: root

## 后台工作

**任务（Job）**:
需要在请求之外可靠完成的工作单元，至少执行一次，处理方必须幂等。
_Avoid_: 消息、task

**事务性入队（Transactional Enqueue）**:
在业务数据写入的同一个数据库事务中投递任务，二者同时成功或同时失败。

**死信（Dead Letter）**:
重试次数耗尽后被隔离保留、等待排查或重放的任务。

**定时任务（Scheduled Job）**:
按 cron 表达式周期执行的工作；多实例部署时同一时刻只由一个实例执行。
_Avoid_: 计划任务

**启停钩子（Lifecycle Hook）**:
在服务启动完成后或优雅停机前按序执行的应用级初始化与清理工作。
_Avoid_: task

## 请求语义

**幂等键（Idempotency Key）**:
客户端随写请求携带的键；同一主体在同一路由上重复使用时，服务端返回首次响应而不再执行。

## 模板

**派生项目（Derived Project）**:
由本模板仓库整体复制并改名得到的业务项目。
_Avoid_: 下游项目、fork

**示例资源（Example Resource）**:
模板内置、用于演示各项约定的业务资源，当前为笔记（Note）；派生项目可整体删除。
