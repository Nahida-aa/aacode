# ACP 客户端的「客户端 / 服务端分离」架构

> 性质：事实记录（**初稿，尚未逐一核实源码**）。
> 事实来源：
> - ACP 官方客户端清单 <https://agentclientprotocol.com/overview/clients>，本仓库快照
>   [`acp-client.md`](acp-client.md)（2026-11-28）；
> - ACP 官方 registry `https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json`
>   （2026-12-04 实拉，`version 1.0.0`）。
> 标注「官方简介」的条目来自清单里的一行描述（**二手**），不是读源码得出；列入核实清单前不要当定论。

## 0. 先厘清：ACP registry 里没有客户端，只有 agent（服务端角色）

`registry.json` 的条目（`claude-acp` / `codex-acp` / `cursor` / `gemini` / `goose` …）字段是
`distribution`（npx / uvx / binary）+ `icon`，**全部是 agent**——即 ACP 里的「服务端」角色。
ACP 的 registry 只登记 agent，**不登记 client**。客户端清单位于官网 `overview/clients` 页面。

所以「ACP 注册表里有没有分离架构的客户端」这个问题的准确答案：
- registry：没有客户端，无此概念；
- clients 清单：有，且不少。下面按分离程度分三档。

## 1. A 档：真正的 host / daemon + 瘦客户端（最贴近 aacode 目标）

「一个 host/daemon 拥有 ACP 会话与状态，UI 是瘦客户端，靠 pairing / 自托管 / relay 连过去。」
这是 aacode remote-minimal（host 在桌面端、WebSocket + 配对码）的同构形态。

| 客户端 | 官方简介里的分离证据（原文摘录 / 翻译） |
|---|---|
| **Orca** | "CLI and **daemon (`orcad`)** for orchestrating parallel ACP … agents"；**Orca Mobile** "pairs with a **desktop Orca host**" |
| **AgentDeck** (Android) | "a background **daemon (`agentdeckd`)** pairs by QR code over a self-hostable relay" |
| **Chips** | "Mac app and browser client for a **Chips server on your own computer**"（移动端走 E2E relay） |
| **Sikemux** | 桌面/Linux host，agent "keep running after the window closes"；移动端 "companion to the desktop or Linux host over an end-to-end encrypted **iroh** connection" |
| **Olympus Coder** | "desktop app and **zero-Electron headless Node server**" |
| **Mobaide** | agent 跑在你电脑上，phone/browser 远程 steer，"no public IP, port forwarding, VPN or SSH" |
| **Open Walnut** | "**self-hosted web console**" + iOS companion（QR over Wi-Fi / Tailscale） |
| **Reemoat** | "**self-hosted** remote control…run coding agents on your own machines"；Android 连其 daemon |
| **Raven** | "**host agent** (CLI, terminal UI and web UI)"——一份 host，多 UI |
| **tlbx** | "**self-hosted browser control station** for persistent ACP agent and terminal sessions" |
| **Remote Agent Server** | "**self-hosted ACP agent execution gateway** for external systems" |
| **Skylands** | "One **self-hosted** … world of all your machines (Web)" |
| **Runmote** | "Run any ACP agent on your PC from your phone via QR code or 8-digit pairing" |

## 2. B 档：远程接入层（本地客户端 + relay / SSH，不是重构成分离架构）

在本地客户端能力之上加「从别处接入」的通道，但架构并非 host+瘦客户端。

Bellows（分享 session 链接）、Gerdr（"phone access over a relay"）、acpantenna（一次性链接 + QR，
relay 只转密文）、Superlite（"browser remote"）、Perch（over SSH）、Happier / Happy（跨设备 E2E）、
AgentRQ（Web 任务协作平台）。

## 3. C 档：连接器——把 stdio agent「服务化」（分离的是传输，不是客户端）

**别把这一档误当成「客户端前后端分离」**：它们给 agent 加网络传输，让非网络 agent 能被远程驱动。

`acp_rpc_bridge`（stdio→HTTP）、ACP Remote（远程 WS transport）、AHP-ACP Gateway、
a2acode（→A2A 协议）、Remote ACP Bridge、Open Agent API（→OpenAI 兼容 HTTP）、Octop、Switch。

## 4. 核实结果（源码）

### ✅ AgentDeck —— 已核实（本地 clone `ade_ls/learn_ls/AgentDeck`）

**教科书式的 client/server 分离 ACP 客户端**：daemon 是 ACP client，手机/桌面 app 是瘦 UI，中间隔着只转密文的 relay。

| 层 | 实现 | 事实依据 |
|---|---|---|
| **daemon（host）** | `crates/daemon` = `agentdeckd`（Rust） | `agent-client-protocol = "3.6.0"`（features `process` / `unstable_session_fork` / `unstable_subagents`）+ `relay-client`（git）；`src/acp_agent/` 是 ACP 会话运行时（`runtime.rs` / `session.rs` / `login.rs` / `lifecycle_tests.rs`），`acp_agent.rs` 是入口 |
| **app（瘦客户端）** | `crates/agentdeck` = Tauri 2 应用（手机 / 桌面） | `crates/agentdeck/Cargo.toml`；`src/lib.rs`、`src/js_protocol.rs` |
| **daemon↔app 协议** | 自定义 JSON-RPC「peer」协议：请求带 `id`/`method`/`params`，响应 `{id, error, code?, data?}`；支持流式 `emit` 事件与二进制帧（`emit_with_bytes`，可按 `replace_key` 丢旧帧）；握手 `peer_attach` → `peer_attached` | `crates/daemon/src/peer.rs`（`CallCtx`/`RpcError`）、`relay.rs`（`peer_attach`、`Peer::new`、`Endpoint::One`） |
| **relay** | 只转发密文；`agentdeckd` 主动连出去（不需要开端口/VPN）；phone 与电脑用 Pairing ID（QR 里带）派生 E2E 密钥 | `README.md`「Architecture」+ `relay.rs`（多 peer：Phone/…；`HOST_DEVICE_ID`） |
| **职责切分** | daemon 拥有：ACP 会话、agent 进程、文件/Git/prompt 等请求处理器（`agent_rpc.rs`：files/git/prompt）、push、screen_capture、tasks；app 只负责 UI/交互 | `crates/daemon/src/{agent_rpc.rs, push.rs, screen_capture, tasks.rs}` |

要点：**会话状态与 agent 进程全在 daemon（服务端）**，app 断开/重连不影响 agent 运行；app 通过 relay 连回 daemon，daemon 是 ACP client 去驱动 Claude Code / Codex / Cursor 等 ACP agent。与 aacode「host 拥有 `acp_client` 会话运行时 + 瘦 UI + pairing」是同一形状，且用 E2E relay 解决「外网可达」。

## 5. 待核实清单（挑 A 档里分离证据最明确的去 clone 读源码）

优先级（描述里直接出现独立 daemon / server 进程名的）：

1. ~~**AgentDeck** `https://github.com/mantou132/AgentDeck` —— `agentdeckd` 守护进程 + relay~~ ✅ 已核实，见 §4
2. **Orca** `https://github.com/stablyai/orca` —— `orcad` 守护进程 + 桌面/移动客户端（本地 `git ls-remote` 拉不到，仓库可能私有/改名，待确认）
3. **Chips** `https://github.com/arjungupta99/chips` —— Chips server + Mac/browser/iOS 客户端（clone 因网络断连反复失败，待重试）
4. **Sikemux** `https://github.com/nodelike/sikemux` —— desktop/Linux host + iroh 移动 companion（clone 因网络断连反复失败，待重试）

核实点：进程/职责如何切分、client↔host 用什么协议（WS / custom / relay）、会话状态归属谁、
配对/鉴权流程、host 侧是否有类似 aacode 的 `acp_client` 会话运行时。核实后把结论回填本文，去掉「官方简介」。

## 5. 与 aacode 的关系

- aacode remote-minimal 的设计（host 在桌面端、WebSocket + 配对码、复用 `acp_client` 领域类型）
  **不是孤例**：A 档里近一两年冒出来的一批 ACP 客户端几乎都把「host 拥有会话 + 配对/relay 连瘦客户端」
  当默认形态。
- 与 [`paseo.md`](paseo.md) 的区别：paseo 是**单 daemon 托管多 provider 的应用**（provider 直连 + ACP 长尾），
  关注「一个 host 内怎么接多家 agent」；本文关注「host 与 UI 之间怎么分离、怎么连」。
