# 远程访问：分阶段与优先级

> 决定日期：2026-11-29
> 性质：产品判断。事实部分见 [`../compare/herdr-app.md`](../compare/herdr-app.md)
> 与 [`../compare/acp-client.md`](../compare/acp-client.md)。

## 1. 两种远程能力，不是一回事

| | 阶段 A：另一个客户端连桌面端 | 阶段 B：一个客户端连多个设备 |
|---|---|---|
| 解决的问题 | 人不可能一直坐在电脑旁：离开工位后继续用电脑上的 agent | 一个客户端集中操作多台机器上的 agent |
| 典型设备 | 手机 / 另一台电脑 / 浏览器 连回家里那台主机 | 一个界面里切换家里 / 公司 / VPS |
| 紧迫度 | **高** | 低，后续需求 |
| 前提 | 桌面端要能把会话/agent 开放给外部客户端 | 先要有阶段 A 的连接与认证机制 |

**判断：先做 A，B 是更后续的事。** A 解决的是「人离开电脑」——这是高频刚需；
B 解决的是「多机集中管理」——有价值但不急，而且依赖 A 已经跑通的连接与认证。

## 2. t3code 的做法（事实）

t3code 两种都做，并且确实把同类能力放在一个体系里：

- `t3 up` / T3 Connect：让本机环境对其他设备可达，可走 T3 Connect（账号 + 隧道）、
  局域网/Tailscale，或两者
- 设备配对：`t3 pair` 出二维码/配对 URL；支持新设备审批（6 位码）、撤销、过期
- 同一账号下多台机器：`Link another environment`、`T3 Chat` 管理
- 远程环境里也能 `Connect an outside agent`
- 桌面 app 可作为 `Remote Only` 客户端运行

关键事实：它的「另一个设备连回来」（remote-access）和「多环境管理」是**同一套
连接/认证机制的两种用法**，所以 B 的实现成本在 A 之上很低——但 A 仍然是前提。

## 3. aacode 的路径

阶段 A（先做）：

```text
手机/另一个客户端  ── 认证/配对 ──>  aacode 桌面端（host）
                                      ↓ ACP
                                    外部 agent
```

- 桌面端作为 host，把会话/agent 状态开放给远端客户端
- 连接与认证先做最小版本（配对码 + 本地网络/Tailscale 之类）
- 远端客户端复用 `acp_client` 的协议层
- 移动端骨架已建：[`packages/apps/mobile/`](../../packages/apps/mobile/README.md)
  （Rust + iced，复用 `aacode_transport` 的握手与 `aacode_contracts` 的消息类型），
  当前只有占位界面，配对流程与 Android/iOS 构建工程未接

阶段 B（后续）：

- 一个客户端管理多台 host
- 环境列表、切换、统一认证
- 复用阶段 A 的连接机制，不重做


## 6. 三种连接方式与服务器成本（2026-11-29 补充）

t3code 的连接诊断（`packages/client-runtime/src/connection/diagnosis.ts:362`）给出两条路径：

```text
direct: device → server(host)              # LAN / Tailscale
relay:  device → relay → tunnel → server   # T3 Connect
```

### relay 不是「只做配对信令 + P2P」

t3code 的 T3 Connect 里 relay **一直在数据路径上**，host 侧通过 Cloudflare Tunnel
（`providerKind: "cloudflare_tunnel"`）把本机 server 暴露出去。配对成功后 relay/tunnel
不能下线——它不是 WebSocket 信令服务器 + 打洞，而是持续中转。

「relay 只做 websocket 配对，P2P 成功后不需要服务器」是**第三种方案**（WebRTC 式
STUN/打洞 + TURN 兜底），不是 t3code 的做法。打洞失败仍要 TURN 中继，所以它不能
完全去掉服务器，只是降低中转比例。属于更后面的阶段。

### LAN 与 Tailscale 的关系

两者都是 direct 模式（不经过 t3code 的 relay），区别在网络范围：

| | LAN | Tailscale |
|---|---|---|
| 范围 | 同一物理网络 / Wi-Fi | 虚拟私有网络，可跨地域、跨 NAT |
| 地址 | 局域网 IP（192.168.x.x） | Tailscale 分配的 100.x.y.z |
| 离家后 | 不可用 | 仍可用（两端在线即可） |
| t3code | `t3 up --lan` 监听 LAN/Tailscale 地址 | `t3 pair --tailscale` 配 HTTPS 映射 |

LAN ⊂ Tailscale 的能力范围：Tailscale 就是「走到哪儿都像在同一局域网」。

### Cloudflare Tunnel 的成本

Cloudflare Tunnel 本身：每个账号 **前 1,000 条 tunnel 免费**，超出 $4.50/条/月
（`docs/tunnel/features/tunnels-for-platforms`）。个人场景远达不到，等于免费。
注意这是 tunnel 数量，不是流量费；公开 hostname 走 Cloudflare 反代，免费计划对
大文件/视频有服务条款限制，但我们的 JSON/少量文本流量不受影响。

### 对 aacode 的结论（修正）

- **阶段 A 的最小版**：LAN/Tailscale direct + 配对码，**不需要任何额外服务器**。
  覆盖「人在同一网络 / 装了 Tailscale」的场景。
- **公网可达**：Cloudflare Tunnel 可以做到「额外服务器成本≈0」（免费额度 + 你只需在
  host 上跑 `cloudflared`），但依赖 Cloudflare 账号，不是完全自建。
- 自建 relay+tunnel 或 WebRTC 打洞是更后面的阶段。

### relay / SSH 落地前的两处索引（2026-12-01 补充）

`ConnectionTarget` 现在属于连接层（`packages/client_runtime/connection/src/target.rs`），
变体是 `Primary { host }` / `Bearer { connection_id }` / `Relay { environment_id }` /
`Ssh { connection_id }`；`aacode_connection::resolve` 把它解析成传输层要的
`Endpoint { host }`，relay / SSH 目前返回 `Unsupported`（入口保留）。接入配置的类型与
存储已按 t3code 落下：`ConnectionId` / `ConnectionProfile` / `ProfileKind`
与 `ConnectionProfiles`（`packages/client_runtime/connection/src/profile.rs`，存储 key
`connection_profiles`），另有 `ConnectionRegistration` 描述「一条已登记路由需要 target /
profile / 凭据里的哪几样」。`Primary` 的语义按 t3code 定义为**主环境**（地址与凭据由宿主
或页面提供，不承诺 loopback），今天唯一的来源是同机 `local_server.json`。

**目录已按环境 + 路由组织**：`ConnectionCatalog` 存的是 `Environment`（`server_id` +
展示字段 + `routes: Vec<EnvironmentRoute>`），一条路由 = `ConnectionTarget` + 最近解析出的
地址 + `RouteKind` + 最近成功时间；同一台 server 的主环境 / 存档直连 / SSH / relay 落在
同一条环境下的不同路由，互不覆盖（`packages/client_runtime/connection/src/environment.rs`）。
`RouteKind` 按 t3code 的顺序分类：`Loopback < Lan < Tailnet < Public < Ssh < Relay`，
`classify_host` 负责从地址/域名判断（`.ts.net` → tailnet，私有网段 → lan）。

剩 TODO 是 relay / SSH 的解析与建连：

1. **凭据索引**：`Credentials` 按 `connection_id` 存（Bearer / Ssh 各一份）。relay 与 SSH
   可能用不同凭据（直连用 server 下发的客户端令牌，SSH 用主机密钥/profile，relay 用中转侧
   DPoP 授权）。
2. **选路**：目录已能容纳多条路由，但自动连接仍只取「第一条带地址的路由」；按 `RouteKind`
   顺序探测（loopback → lan → tailnet → public → ssh → relay）与健康探测尚未实现
   （`TODO(routes)`）。

原因（为什么 t3code 用 `connectionId`，而不是只用身份做键）：

| | t3code `connectionId` | 我们的 `server_id` |
|---|---|---|
| 标识什么 | 一次**接入配置**：profile + 凭据 + 该到达方式需要的数据 | server **实例身份**（自签，随 `/environment` 下发） |
| 基数 | 一台 environment 可以有多个（直连 / SSH / relay / 另一台设备配对） | 一个 server 一个 |
| 何时用到 | **连接前**：先取 profile 才知道怎么连（SSH 的地址就在 profile 里） | **探测后**：先校验身份，再取凭据 |
| 为什么可信 | 由客户端创建，可删除重建（重建=重新配对） | server 签发，重装即变，旧凭据随之失效 |

只有直连一种到达方式时用身份做键本来够用；但 relay / SSH 一旦出现，「同一 server、多种
到达方式、各自凭据」就无法用身份区分，所以目录与凭据现在按 t3code 的 `connectionId` 组织，
`server_id` 降为校验用的身份（ADR 0006 的顺序不变：拉 descriptor → 校验 `server_id` →
才发送凭据）。

另：`ConnectionTarget::reference()` 只用于展示，**不是地址**（`Primary` 是 host，其余是接入
配置 / 对端引用）；真实地址由 `resolve` 产出，不在 target 里。

## 4. 与 GUI 的关系

GUI 当前在 fork 会话中研究 iced，还没开始接 ACP。本文件只固定**远程功能的优先级判断**，
不涉及实现。等 GUI 稳定后再决定 A 的形态。

## 5. 与其他文档的分工

| 文档 | 回答的问题 |
|---|---|
| 本文 | 远程功能的分阶段与优先级判断 |
| [`acp-client-positioning.md`](acp-client-positioning.md) | aacode 是纯 ACP 客户端的定位 |
| [`../compare/herdr-app.md`](../compare/herdr-app.md) | herdr-app 的远程/多机形态（参考） |
| `t3code:docs/user/remote-access.md` | t3code 远程访问的完整事实 |
