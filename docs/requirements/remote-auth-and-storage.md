# 远程认证与客户端存储（需求）

> 性质：需求（功能）文档。回答「用户要什么、什么算满足」，用来驱动设计；不在这里定实现方案与取舍。
> 取舍去 [`../decisions/`](../decisions/)，实现进度去 [`../plan/frontend-backend-status.md`](../plan/frontend-backend-status.md)。
> 事实依据：aacode 源码（2026-12-05）+ t3code 源码核对（路径见第 7 节）。
>
> 需求编号稳定：后续设计、ADR、代码注释都引用 `R1`…`R12`。

## 1. 用户场景

| 编号 | 场景 | 关键条件 |
|---|---|---|
| S1 | 本机：桌面端拉起 server，用户直接进入 | 同机、同 OS 用户 |
| S2 | 同网另一台设备：笔记本 / 平板连回家里的主机 | LAN 或 Tailscale 可达 |
| S3 | 手机浏览器打开 Web 客户端，不装 App | 浏览器 + 可达地址 |
| S4 | 一台客户端连多台主机（阶段 B） | 多个 server 地址 |

S1 与 S2/S3 的安全要求不同：前者是"本机自己的进程"，后者是"网络上任何人都可能先到"。认证设计必须承认这个差异，而不是所有场景都套同一套流程。

## 2. 认证需求

### R1 本机路径零人工输入

同机启动桌面端后应直接可用，不要求用户输入配对码，也不要求用户先知道端口。

**验收**：全新 home 下启动桌面端 → 自动连上本机 server，人工输入次数为 0。

### R2 网络可达时强制认证

当 server 监听在非 loopback 地址时，任何客户端在认证前不得收到会话/项目/agent 数据，也不得触发任何命令。

**验收**：裸 WebSocket 不发 `Auth` 即发送 `ThreadList` → 只收到明确的拒绝，且不产生任何副作用。

### R3 配对凭据一次性、不进 URL query

- 配对凭据用一次即失效，且有有效期；不与进程生命周期绑定。
- 经 URL 传递时只能放 fragment（`#token=`），不得放 query；客户端读完立即从 history 剥离。
- 服务端日志、连接目录列表、任何读取接口都不得回显明文凭据。

**验收**：同一配对码二次使用失败；浏览器地址栏与 `document.referrer` 不出现凭据；服务端日志检索不到凭据。

### R4 凭据按客户端发放、可单独撤销

每台设备/每个客户端一份凭据，能列出"谁连过"，能撤销其中一份；撤销后该客户端的现有连接断开、后续重连失败，其它客户端不受影响。

**验收**：两个客户端分别认证，撤销 A 后 A 断开且不能重连，B 仍正常工作。

### R5 凭据可持久化，重启免重新配对

认证成功后的凭据应能落盘/落浏览器存储，客户端重启后自动重连，不需要用户再次输入。

**验收**：认证一次 → 退出客户端 → 重启 → 自动连上（不要求重新输码）。

### R6 认证失败可诊断、不泄密

失败原因要能区分「码错误」「凭据过期/已撤销」「协议版本不兼容」，但错误信息不包含正确凭据或可枚举的提示。

**验收**：错误码/文案可区分上述三类；连续失败没有可用于爆破的信息放大。

## 3. 客户端存储需求

### R7 本地保存连接目录（多 host）

客户端要记住"连过哪些 server"：`environment_id`、地址、名称、设备类型、版本、最近连接时间、凭据。目录是客户端本地缓存，不是 source of truth。

**验收**：连过两台 server 后，目录里有两条记录，按 `environment_id` 区分、互不覆盖。

### R8 展示信息与凭据分开存

目录中"给人看的"（label/machine/version）与"能用于认证的"（token）在结构与读写路径上分开；读取/导出目录不得顺带把凭据带出去。

**验收**：新增"导出连接列表"类功能时，只导出展示字段（见 R3 验收）。

### R9 浏览器端使用异步存储

Web 客户端的目录与凭据应存在异步存储（IndexedDB）中，不用同步 API 阻塞主线程；同步接口只作为 native 实现细节。

**验收**：目录读写返回 Future/Promise；页面加载不因目录读取产生可感知的同步停顿。

### R10 目录损坏不阻断启动

目录文件/记录损坏时退化为空目录并告警，不阻止应用启动；下次连接成功时重新写入。

**验收**：写入非法 JSON 后启动，应用可用，日志有告警，连接后目录恢复有效。

### R11 浏览器可用 HttpOnly 会话 Cookie

浏览器可以用一次性配对码/客户端凭据换一个 HttpOnly 会话 Cookie，之后同源连接（含 WebSocket）只凭 Cookie 认证；页面脚本读不到凭据本身。

- Cookie 只能由 HTTP 响应设置（`Set-Cookie`：`HttpOnly`、`SameSite=Strict`、`Path=/`、有有效期）；不接受「把凭据放 query 换 Cookie」以外的隐式路径。
- Cookie 名按端口区分，同机多台 server 互不覆盖。
- server 的认证描述里声明了 `browser-session-cookie` 才算支持；没实现就不得声明。

**验收**：带凭据 `POST /auth/browser-session` 拿到 Cookie → 不发任何凭据的 WS 连接认证成功；同样的空凭据在没有 Cookie 时被拒；页面 `document.cookie` 里看不到该 Cookie。

### R12 显式无认证模式（不安全，必须显式开启）

为了让开发、测试、完全封闭的环境不必走配对，server 提供显式的「关认证」开关（`--unsafe-no-auth` / `AACODE_UNSAFE_NO_AUTH`）。

- 默认关闭；开启时启动日志必须明确警告「任何能连到该地址的客户端都能直接操作本机 agent」。
- 开启后不再打印配对码、不生成浏览器配对链接；认证描述里的策略是 `unsafe-no-auth`，引导/会话方式为空。
- 该模式不是生产或公网部署的推荐配置。

**验收**：用 `--unsafe-no-auth` 起 server，空凭据 WS 直接可用；不带该开关时空凭据仍被拒。

## 4. 现状与差距（事实）

| 需求 | 现状 | 差距 |
|---|---|---|
| R1 | 桌面端读 `local_server.json` 拿 host+本机凭据，0 输入（[app.rs](../../packages/apps/desktop/src/app.rs)、[auth/mod.rs](../../packages/apps/server/src/auth/mod.rs) 的 `Bootstrap` 入口） | 「本机可信」靠引导文件，不靠绑定地址；浏览器/CLI 走配对码或 Cookie 会话 |
| R2 | 未认证连接只放行 `Auth`，其它方法回 `Unauthenticated`（[ws.rs](../../packages/apps/server/src/ws.rs)）；`/environment` 免认证 | `/environment` 暴露 label/machine/version（只含身份，不含凭据） |
| R3 | 一次性配对码 + 10 分钟 TTL + 尝试次数（[auth/pairing.rs](../../packages/apps/server/src/auth/pairing.rs)）；凭据只在认证应答里出现一次，登记表只存 SHA-256 摘要 | — |
| R4 | 每客户端一份 `client_token`，可列出/撤销，撤销广播断连（[auth/registry.rs](../../packages/apps/server/src/auth/registry.rs)） | 撤销入口先只有 CLI/协议方法，桌面设置页未接 |
| R5 | 桌面端凭据存本机文件（0600）、Web 端存 IndexedDB 或 HttpOnly Cookie；重启自动重连 | 移动端尚未接 UI |
| R6 | `AuthFailure` 四类：`InvalidPairingCode` / `RevokedCredential` / `CredentialRequired` / `UnsupportedProtocol` | — |
| R7 | `ConnectionCatalog` 按 `environment_id` 存多条（`packages/client_runtime/connection/src/catalog.rs`） | 无多 host 的 UI/切换流程 |
| R8 | `ConnectionCatalog` 只存展示字段，凭据单列 `Credentials`（`connection/src/credentials.rs`） | 导出功能的成品 UI 未做 |
| R9 | `Storage` 异步，浏览器实现是 IndexedDB（[web.rs](../../packages/storage/src/web.rs)） | 无（P5 已接 Web 客户端） |
| R10 | 桌面端 `ConnectionCatalog::empty` 兜底 + 单测 | 浏览器端同样的兜底未验证 |
| R11 | `POST /auth/browser-session` 换 HttpOnly Cookie，WS 握手读 Cookie 兜底（[http.rs](../../packages/apps/server/src/http.rs)、[ws.rs](../../packages/apps/server/src/ws.rs)）；Web 传输层优先走 Cookie（`client_runtime/transport`） | Cookie 未加 `Secure`（页面走 https 时依赖反代语义，待定） |
| R12 | `--unsafe-no-auth` / `AACODE_UNSAFE_NO_AUTH` → `ServerAuthPolicy::UnsafeNoAuth`（[auth/policy.rs](../../packages/apps/server/src/auth/policy.rs)），启动打印警告 | 无（开发/封闭环境用） |

## 5. 对设计的约束（由需求推出）

1. **认证强度由可达性决定，不由客户端类型决定**：同一个 server 对桌面、CLI、浏览器、手机是同一套判定（绑定地址 + 凭据），不能"桌面免认证、浏览器另开一套"。显式无认证（R12）是 server 级开关，同样不看客户端类型。
2. **凭据是客户端级的**，不是 server 级单例；否则 R4 无法满足。
3. **配对凭据只走用户可见通道**：终端输出、引导文件、URL fragment、二维码；不进 query、日志、列表、读取接口。
4. **存储接口以异步为默认形状**（R9），native 的同步实现只是实现细节。
5. **未认证的拒绝行为必须一致**：明确错误 + 可断开，不允许"部分放行"（R2）。
6. **会话方式只声明实现了的**：`ServerAuthDescriptor.session_methods` 是能力声明，不支持的（如 DPoP）不得写进去。
7. **Cookie 会话不引入新的凭据**（R11）：Cookie 里放的就是该客户端的 `client_token`，撤销仍然只有一处；Cookie 只是浏览器侧更安全的携带方式。

## 6. 非目标（本期）

- 多用户账号、组织、RBAC。
- 公网中继 / 隧道（T3 Connect 式）；仍以 LAN / Tailscale 直连为前提。
- DPoP、细粒度 scopes、WebSocket 短票据——等"暴露到不可信网络"成为现实需求再评估。
- 设备审批对照码（人眼比对"批准的是手上这台设备"）——记入后续增强，不进本期验收。
- 无认证模式（R12）作为任何生产/公网部署的推荐配置：它只是开发/封闭环境的显式开关。

## 7. 证据：t3code 的做法

- **认证分档**：按绑定地址/模式分 `desktop-managed-local` / `loopback-browser` / `remote-reachable`，只有对外可达才要求配对（[EnvironmentAuthPolicy.ts](/home/aa/repos/ade_ls/learn_ls/t3code/apps/server/src/auth/EnvironmentAuthPolicy.ts)）；wire 上的认证描述是 `ServerAuthDescriptor { policy, bootstrapMethods, sessionMethods, sessionCookieName, serverUpdateScope? }`（[auth.ts#L186-L194](/home/aa/repos/ade_ls/learn_ls/t3code/packages/contracts/src/auth.ts#L186-L194)），策略另有一档 `unsafe-no-auth`（[auth.ts#L13-L19](/home/aa/repos/ade_ls/learn_ls/t3code/packages/contracts/src/auth.ts#L13-L19)）。
- **浏览器会话**：`POST /api/auth/browser-session` 用凭据换会话 Cookie，Cookie 属性 `httpOnly`、按端口/实例区分名字（[http.ts](/home/aa/repos/ade_ls/learn_ls/t3code/apps/server/src/auth/http.ts)、[utils.ts#L18-L44](/home/aa/repos/ade_ls/learn_ls/t3code/apps/server/src/auth/utils.ts#L18-L44)）。
- **配对凭据**：12 位一次性码，字母表去掉易混字符（[auth.ts#L293-L294](/home/aa/repos/ade_ls/learn_ls/t3code/packages/contracts/src/auth.ts#L293-L294)）；hosted web 的配对链接把凭据放 fragment（[hostedPairing.ts](/home/aa/repos/ade_ls/learn_ls/t3code/apps/web/src/hostedPairing.ts)），读后剥离（[remote.ts#L148-L174](/home/aa/repos/ade_ls/learn_ls/t3code/packages/shared/src/remote.ts#L148-L174)）。
- **会话与授权**：scopes 只收窄、DPoP 绑定 proof key、WS 用短票据、会话可撤销、读模型不返回可恢复 secret（[04_environment-auth.md](/home/aa/repos/ade_ls/learn_ls/t3code/docs/internals/04_environment-auth.md)）。
- **存储**：Web 的目录/凭证/DPoP token 在 IndexedDB `t3code:connection-runtime`（[storage.ts#L49](/home/aa/repos/ade_ls/learn_ls/t3code/apps/web/src/connection/storage.ts#L49)）；移动端目录走 secure storage（[catalog-store.ts#L12-L16](/home/aa/repos/ade_ls/learn_ls/t3code/apps/mobile/src/connection/catalog-store.ts#L12-L16)）。
- **hosted web 是客户端**：页面与 environment 不同源，目录存浏览器，直连每台环境，不经过宿主站点转发（[05_remote.md](/home/aa/repos/ade_ls/learn_ls/t3code/docs/internals/05_remote.md)）。

## 8. 开放问题

1. 本机可信的判定：只认「绑定在 loopback」，还是要叠加引导文件权限（0600）+ OS 用户？（影响 R1 能否复用到 CLI/浏览器）
2. 配对码的 TTL 与失败次数限制取值；失败后是否要冷却。
3. 撤销/设备列表的最小载体：CLI 子命令，还是客户端设置页。
4. `/environment` 保持免认证是否可接受（它只暴露身份、不含凭据）——t3code 用它做"验证对端是不是期望的 environment"。
5. 多 host 目录是否进 Web 第一版（R7 只要求数据模型；UI 可以后置）。

## 9. 关联文档

- [`../plan/remote-access-staging.md`](../plan/remote-access-staging.md)：阶段 A/B 的产品优先级。
- [`../plan/remote-minimal-design.md`](../plan/remote-minimal-design.md)：当前远程最小版的整体设计。
- [`../decisions/0006-auth-policy-and-credentials.md`](../decisions/0006-auth-policy-and-credentials.md)：认证分档（R1/R2）与凭据模型（R4）的取舍。
