# paseo：混合 provider 架构（不是 ACP-only）+ 项目概况

> 本地源码：`/home/aa/repos/ade_ls/learn_ls/paseo`（GitHub `getpaseo/paseo`，HEAD `9a520f0ad`，2026-12-01）
> 调研日期：2026-12-04
> 性质：事实记录。只写它是什么、架构怎么分、与 aacode / t3code 的关系。不做取舍。

## 1. 项目概况（诞生时间线）

全部取自本地 clone 的 git 事实（作者、首 commit、改名、tag）。

| 时间 | 事件 |
|---|---|
| **2025-10-13** | 首个 commit `fee0f4fd2 Initial monorepo setup with mcp-server and web packages`（作者 Mohamed Boudra）。当天从初始名改叫 **`voice-dev`**；内容是 **tmux MCP server + 语音/实时 Web 端**（`packages/web` 下有 `AUDIO_VISUALIZATION_PLAN.md`、`REALTIME_API_CONFIGURATION.md`、`app/api/session/system-prompt.ts`），还不是编码 agent 客户端。 |
| **2025-11-15** | `b046dae79 refactor: rebrand project from voice-dev to paseo across all packages and configs`——**正式改名 Paseo**，此后才定位成现在这个「一个界面跑多家 coding agent」的开发环境。 |
| **2026-02-11** | 首个正式 release tag `v0.1.1`（CHANGELOG 起点）。 |
| **2026-11-30** | 当前最新 release `0.18.2`。 |

- 首 commit 距今约 13–14 个月；提交总数 **7053**；`0.1.1`(2026-02) → `0.18.2`(2026-11) 约 10 个月从 0.1 到 0.18，迭代极快。
- **仓库历史经过改写**（从 `voice-dev` 单一 monorepo 一路演进），"诞生"看首 commit 2025-10-13，"以 Paseo 之名对外"看 2025-11-15。
- 上述是提交层面的时间点；首发上架（npm / releases 页面）日期需另查 releases。

## 2. provider 不是仅 ACP：四条接入路线并存

旗舰 provider 全部手写专用适配器，ACP 只是其中一条通道。总开关在
[`provider-registry.ts:217-256`](../../../../ade_ls/learn_ls/paseo/packages/server/src/server/agent/provider-registry.ts) 的 `PROVIDER_CLIENT_FACTORIES`。

| provider | 接入路线 | 实现 / 传输 |
|---|---|---|
| `claude` | **直连** | `ClaudeAgentClient`，走 `@anthropic-ai/claude-agent-sdk`（`providers/claude/agent.ts:30`） |
| `codex` | **直连** | `CodexAppServerAgentClient`，codex app-server 的 JSONL-RPC（`codex/app-server-transport.ts` + `jsonl-rpc-process.ts`） |
| `opencode` | **直连** | `OpenCodeRuntimeClient`，opencode 自己的 server + bridge 插件，分 v1(1.14.46)/v2(2.0.10)（`opencode/runtime-client.ts`） |
| `pi` | **直连** | `PiRpcAgentClient`，`pi --mode rpc` |
| `omp` | **直连** | `OmpAgentClient`，`omp --mode rpc-ui` |
| `copilot` | **ACP** | `CopilotACPAgentClient` |
| `cursor` | **ACP** | `CursorACPAgentClient`（`cursor-agent acp`，模型目录走 `cursor/list_available_models`） |
| `kimi` / `kiro` / `traecli` | **ACP** | 各自的 ACP shim |
| 用户自定义 | **ACP** | `extends: "acp"` → `GenericACPAgentClient` |
| plugin provider（如 Antigravity / Muse Code） | **plugin SDK** | Antigravity = ACP over `agy acp`，Muse Code = MSP over `muse serve`（[`docs/providers.md:18-24`](../../../../ade_ls/learn_ls/paseo/docs/providers.md)） |

统一的抽象是 `AgentClient` / `AgentSession` 接口（`agent-sdk-types.ts`）；ACP 基类
[`acp-agent.ts`](../../../../ade_ls/learn_ls/paseo/packages/server/src/server/agent/providers/acp-agent.ts) 基于 `@agentclientprotocol/sdk` 的 `ClientSideConnection` / `PROTOCOL_VERSION`（`acp-agent.ts:23-24,67`）。

官方定位（[`docs/providers.md:104-125`](../../../../ade_ls/learn_ls/paseo/docs/providers.md)）：
- "ACP — **recommended**：继承 `ACPAgentClient`… **today only built-in ACP provider is `copilot`**"
- "Implement the `AgentClient`/`AgentSession` interfaces yourself… **Core direct providers: claude, codex, opencode, pi, omp**"

## 3. 与 t3code / aacode 对照

| 项目 | 旗舰 provider | 长尾 / 第三方 | 统一抽象 |
|---|---|---|---|
| **t3code** | 每个都手写专用 adapter | 无统一 ACP 抽象 | 无统一接口，各自实现 |
| **paseo** | 全部手写直连（Claude SDK / Codex app-server / OpenCode bridge / Pi RPC / OMP RPC） | **一等 ACP 通道**（内置 copilot/cursor/kimi/kiro/trae + 用户 `extends:"acp"` + plugin SDK） | `AgentClient` / `AgentSession` + `ACPAgentClient` 基类 |
| **aacode（现状）** | — | ACP v1 / v2 | `acp_client` 投影 |

一句话：**paseo = 接口统一 + 旗舰手写直连 + 长尾走 ACP**。既不是 t3code 那种「每家从零写、无统一抽象」，也不是省事的 ACP-only。

## 4. 旗舰为什么必须直连（不是偏好，是能力需求）

`docs/providers.md:51-53,180-182` 等文档列出的原生能力，ACP 表达不了，只能各自接原生协议/SDK：

- **原生 steer**（对进行中的 turn 追加输入）：Codex `turn/steer`、Claude 把消息塞进活跃 SDK query、OpenCode `session/prompt_async`、Pi `steer` RPC、OMP 各自的 RPC。
- 模型目录 / `fetchCatalog`、tool-call 映射、会话导入（`~/.omp/agent/sessions`、Pi JSONL）、rewind、原生权限对话框（Pi extension UI、OMP rpc-ui approval）。
- provider 专属元数据（Claude `model-manifest.ts` 的 thinking 选项与能力门等）。

这也是 aacode「从最终需求出发」原则的一个横向佐证：需求里要原生的 steer/目录/历史/rewind，旗舰就必须直连；ACP 只覆盖能力够用的长尾。

## 5. 与 aacode 的关系 / 可借鉴点

- **可借鉴**：若 aacode 将来要自研 agent 或接入非 ACP 的旗舰，`AgentClient`/`AgentSession` 这种「窄接口 + 每 provider 一个直连适配器」的形状，比"所有 provider 套 ACP"更贴近原生能力。
- **可借鉴**：ACP 作为「推荐但不是唯一」的长尾通道 + 用户自定义 `extends:"acp"` 的扩展位，是 ACP-only 客户端没有的纵深。
- **不直接借鉴**：paseo 是「一个 daemon 托管多个 provider 的 ADE」，aacode 当前定位是纯 ACP 客户端（见 [`../plan/acp-client-positioning.md`](../plan/acp-client-positioning.md)），自研 agent 独立在 aa-agent-cli。何时需要直连适配器取决于最终需求里是否出现 ACP 表达不了的能力。

## 6. 与其他文档的分工

| 文档 | 回答的问题 |
|---|---|
| 本文 | paseo 是什么、诞生时间线、混合 provider 架构（直连 + ACP + plugin） |
| [`acp-client.md`](acp-client.md) | ACP 官网收录的客户端清单 |
| [`acp-interop-notes.md`](acp-interop-notes.md) | ACP 互操作踩坑（v1/v2 差异等） |
| [`herdr-app.md`](herdr-app.md) | herdr-app：终端看板而非 ACP host |
| [`t3code-server-capabilities.md`](t3code-server-capabilities.md) | t3code server 能力与 ACP 适配原则 |
| [`../plan/acp-client-positioning.md`](../plan/acp-client-positioning.md) | aacode 定位：纯 ACP 客户端 |
