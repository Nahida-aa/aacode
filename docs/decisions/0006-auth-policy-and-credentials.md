# 0006. 认证按可达性分档，凭据按客户端发放

> 状态：accepted
> 日期：2026-11-30
> 关联：需求 [`../requirements/remote-auth-and-storage.md`](../requirements/remote-auth-and-storage.md)（R1–R6）；
> 重构计划 [`../plan/refactor-layering.md`](../plan/refactor-layering.md)（P4）；
> t3code 对照见 [`../requirements/remote-auth-and-storage.md#7`](../requirements/remote-auth-and-storage.md#7)

## 背景与问题

server 监听 `0.0.0.0:19999`，能 spawn 外部 agent、以当前 OS 用户身份执行命令。
当前认证是：启动时打印 6 位配对码，`Auth` 同时接受「本次配对码」或「持久 `access_token`」，
认证成功把**全局 token 原样回传**（`packages/apps/server/src/main.rs:237-253`）。

这带来四个问题：

1. 所有客户端共用一个 token，无法单独撤销（需求 R4）。
2. 配对码与进程同生命周期，且不一次性（R3）。
3. 认证强度与"是否对外可达"无关：本机桌面端也要走同一套，而可达网络后又不够严（R1/R2）。
4. `AuthResult` 回传全局 token，任何已认证客户端都能把凭据转给别人（R3/R8）。

## 当时的想法（选项）

- **A. 保持现状**：6 位码 + 全局 token。实现最省，但 R3/R4 无法满足；一旦 Web 端上线，
  泄漏面从"本机进程"扩大到"任何能打开页面的人"。
- **B. 认证分档 + 每客户端凭据**（采纳）：认证强度由 server 绑定地址/模式决定，
  本机免配对，远端必须配对；每客户端一份可撤销凭据。
- **C. 直接上 OAuth / DPoP / scopes**：与 t3code 对齐最彻底，但需要客户端密钥管理、
  ticket、授权 UI，收益在当前"LAN/Tailscale 直连"阶段体现不出来。

## 验证

- t3code 按绑定地址分三档：`desktop-managed-local`、`loopback-browser`、`remote-reachable`，
  只有对外可达才要求配对（`/home/aa/repos/ade_ls/learn_ls/t3code/apps/server/src/auth/EnvironmentAuthPolicy.ts`）。
- 配对凭据是一次性的 12 位码（`packages/contracts/src/auth.ts:293-294`），Web 经 URL
  fragment 传递并在读取后剥离（`apps/web/src/hostedPairing.ts`、`packages/shared/src/remote.ts:148-174`）。
- 会话可列举/撤销，读模型不返回可恢复 secret（`docs/internals/04_environment-auth.md`）。
- 我们的需求 R1–R6 逐条对照：分档解决 R1/R2，一次性凭据解决 R3，客户端级凭据解决 R4，
  持久化解决 R5，错误分类解决 R6。

## 决策

1. **认证强度由可达性决定**：`DesktopManagedLocal` / `LoopbackBrowser` 免配对（引导文件或 session），
   `RemoteReachable` 必须凭据；同一 server 对所有端一致，不按客户端类型开分支。
2. **凭据按客户端发放**：`AuthResult` 只返回该客户端的 `client_token` 与 `client_id`；
   server 保存凭据摘要，支持列出与撤销；撤销即断开现有连接。
3. **配对码一次性 + 有 TTL + 失败次数限制**；凭据只走用户可见通道（终端、引导文件、
   URL fragment、二维码），不进 query、日志、列表、读取接口。
4. **`ConnectionTarget` 不带凭据**：握手顺序固定为「拉 descriptor → 校验 `server_id`/协议版本 → 发凭据」，
   路由只是提示，不是信任来源。

## 后果

- 正面：R1–R6 有可测的实现路径；Web/移动接入时不必再补一套认证；凭据泄漏面从全局缩到单客户端。
- 代价：协议破坏性改动（`Auth`/`AuthResult`/`AuthDescriptor` 字段变化），桌面端与 CLI 同步改；
  需要凭据库（0600）与撤销入口（先 CLI，后续设置页）。
- 触发重新评估：需要公网暴露、多用户或第三方 agent 接入时，再评估 DPoP、scopes、
  WebSocket 短票据；本 ADR 只覆盖 LAN/Tailscale 直连阶段。

## 补充（2026-12-05）

- 策略在 wire 上由 `ServerAuthDescriptor` 表达（对齐 t3code）：`policy` +
  `bootstrap_methods` + `session_methods` + `session_cookie_name`（协议 v15）。
  第三档策略改名 `LoopbackBrowser`，并新增 `UnsafeNoAuth`（`--unsafe-no-auth`，
  显式关认证，仅开发/封闭环境）。
- 会话方式多一条 `BrowserSessionCookie`：`POST /auth/browser-session` 用凭据换
  HttpOnly Cookie，浏览器之后的同源 WS 连接只凭 Cookie 认证（需求 R11）。
  上面的「不按客户端类型开分支」仍成立——Cookie 只是同一套凭据的另一种携带方式，
  任何客户端都能用。
