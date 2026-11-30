# 远程认证与客户端存储（需求）

> 性质：需求（功能）文档。回答「用户要什么、什么算满足」，用来驱动设计；不在这里定实现方案与取舍。
> 取舍去 [`../decisions/`](../decisions/)，实现进度去 [`../plan/frontend-backend-status.md`](../plan/frontend-backend-status.md)。
> 事实依据：aacode 源码（2026-11-30）+ t3code 源码核对（路径见第 7 节）。
>
> 需求编号稳定：后续设计、ADR、代码注释都引用 `R1`…`R10`。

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

**验收**：裸 WebSocket 不发 `Auth` 即发送 `SessionList` → 只收到明确的拒绝，且不产生任何副作用。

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

客户端要记住"连过哪些 server"：`server_id`、地址、名称、设备类型、版本、最近连接时间、凭据。目录是客户端本地缓存，不是 source of truth。

**验收**：连过两台 server 后，目录里有两条记录，按 `server_id` 区分、互不覆盖。

### R8 展示信息与凭据分开存

目录中"给人看的"（label/machine/version）与"能用于认证的"（token）在结构与读写路径上分开；读取/导出目录不得顺带把凭据带出去。

**验收**：新增"导出连接列表"类功能时，只导出展示字段（见 R3 验收）。

### R9 浏览器端使用异步存储

Web 客户端的目录与凭据应存在异步存储（IndexedDB）中，不用同步 API 阻塞主线程；同步接口只作为 native 实现细节。

**验收**：目录读写返回 Future/Promise；页面加载不因目录读取产生可感知的同步停顿。

### R10 目录损坏不阻断启动

目录文件/记录损坏时退化为空目录并告警，不阻止应用启动；下次连接成功时重新写入。

**验收**：写入非法 JSON 后启动，应用可用，日志有告警，连接后目录恢复有效。

## 4. 现状与差距（事实）

| 需求 | 现状 | 差距 |
|---|---|---|
| R1 | 桌面端读 `local_server.json` 拿 host+token，0 输入（[app.rs](../../packages/apps/desktop/src/app.rs)） | 「本机可信」靠引导文件，不靠绑定地址；换客户端（浏览器/CLI）没有等价路径 |
| R2 | 未认证只回 `Error{未认证}`（[server main.rs](../../packages/apps/server/src/main.rs)）；`/environment` 不需要认证 | server 绑 `0.0.0.0`；`/environment` 暴露 label/machine/version 是否需要收紧未定 |
| R3 | 6 位配对码只在进程内有效，认证成功**直接回传**持久 token（`main.rs` `AuthResult`） | 配对码非一次性、无独立 TTL；凭据会出现在 WS 响应里 |
| R4 | 所有客户端共用一个 `access_token`（`main.rs:239,252`） | 无法单客户端撤销；`client_id` 目前只用于广播归属 |
| R5 | 桌面端/示例把 token 存进连接目录（`FileStorage`，0600）；Web 端凭据存 IndexedDB | 移动端尚未接 UI（桌面端、Web 可用） |
| R6 | 只有「配对码错误」一种原因 | 缺过期/撤销/版本不兼容的区分；无失败次数限制 |
| R7 | `ConnectionCatalog` 已按 `server_id` 存多条（`packages/client_runtime/connection/src/catalog.rs`） | 无多 host 的 UI/切换流程 |
| R8 | `ConnectionEntry` 把 token 与展示字段放在同一结构 | 没有"导出/展示不带凭据"的边界 |
| R9 | `Storage` 异步，浏览器实现是 IndexedDB（[web.rs](../../packages/storage/src/web.rs)） | 无（P5 已接 Web 客户端） |
| R10 | 桌面端 `ConnectionCatalog::empty` 兜底 + 单测 | 浏览器端同样的兜底未验证 |

## 5. 对设计的约束（由需求推出）

1. **认证强度由可达性决定，不由客户端类型决定**：同一个 server 对桌面、CLI、浏览器、手机是同一套判定（绑定地址 + 凭据），不能"桌面免认证、浏览器另开一套"。
2. **凭据是客户端级的**，不是 server 级单例；否则 R4 无法满足。
3. **配对凭据只走用户可见通道**：终端输出、引导文件、URL fragment、二维码；不进 query、日志、列表、读取接口。
4. **存储接口以异步为默认形状**（R9），native 的同步实现只是实现细节。
5. **未认证的拒绝行为必须一致**：明确错误 + 可断开，不允许"部分放行"（R2）。

## 6. 非目标（本期）

- 多用户账号、组织、RBAC。
- 公网中继 / 隧道（T3 Connect 式）；仍以 LAN / Tailscale 直连为前提。
- DPoP、细粒度 scopes、WebSocket 短票据——等"暴露到不可信网络"成为现实需求再评估。
- 设备审批对照码（人眼比对"批准的是手上这台设备"）——记入后续增强，不进本期验收。

## 7. 证据：t3code 的做法

- **认证分档**：按绑定地址/模式分 `desktop-managed-local` / `loopback-browser` / `remote-reachable`，只有对外可达才要求配对（[EnvironmentAuthPolicy.ts](/home/aa/repos/ade_ls/learn_ls/t3code/apps/server/src/auth/EnvironmentAuthPolicy.ts)）。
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
- [`../decisions/`](../decisions/)：认证分档（R1/R2）与凭据模型（R4）各值得一条 ADR，待写。
