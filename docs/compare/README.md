# 对比记录：**应用层**（aacode 自己的）

> 只记事实，不做取舍。库层（IR / wire / provider 抽象 / agent loop）的对比在
> **另一个仓库**：`lib_ls/aa-ai/docs/compare/`。这里不复制那边的表，只写一行指针。

## 为什么分两处

1. **复制必然漂移。** 曾经在两边各存一份 `tanstack/acp.md`、`zed/provider-mapping.md`：
   内容相同的两份没人知道哪份是新的，分叉后更没法判断。
2. **读者是「做决定的人」。** 决定发生在哪个仓库，事实就该在哪个仓库，否则 ADR 引用的是
   别人的文件。
3. **aa-ai 是要发布的库。** 把 Claude Code / Codex 的应用层细节塞进库里，会让它的文档
   偏离「库为什么长这样」。

## 划分

| 层 | 放哪 | 典型内容 | 对照对象 |
|---|---|---|---|
| ai / agent **库** | `aa-ai:docs/compare/` | IR、wire 形状、provider 抽象、agent loop、tool trait | rig / genai / TanStack AI / Zed `language_model_core` |
| agent **应用** | 本目录 | CLI 交互、设置形状、凭证、工具集、权限/审批、会话持久化、成本统计 | Claude Code / Codex / opencode / Crush |
| **ADE** | 本目录 | ACP v1/v2、MCP、外部 agent 接入、多 agent 编排 | Zed / opencode / Crush |

### 「既是库又是应用」的项目

**一个应用如果几乎不依赖外部 AI 库**（自己实现 provider / agent loop / 工具执行），
它就应该**同时被当成库和应用**看待——例如 Zed：
`crates/language_model_core` + `crates/open_ai` 是库层，`crates/agent` + `zagent` 是应用层，
`crates/agent_servers` 是 ADE 层。

这类项目**两边都要查**：库层事实记到 `aa-ai:docs/compare/`，应用层事实记在这里，
ADE 事实也记在这里。不要因为「Zed 是个 app」就把它的 wire/IR 事实塞进应用侧。

## 索引

| 文件 | 内容 |
|---|---|
| [`agent-tools.md`](agent-tools.md) | coding agent 的工具集横向对比（Pi / opencode / dsh / Zed）+ 性能榜单该看什么 |
| [`plan/agent-cli.md`](../plan/agent-cli.md) | 自研 agent CLI 的实施计划（v0 → v2，ACP 后置） |
| [`plan/acp-client-positioning.md`](../plan/acp-client-positioning.md) | aacode 定位：纯 ACP 客户端，自研 agent 独立为 aa-agent-cli |
| [`plan/acp-cli-usage.md`](../plan/acp-cli-usage.md) | aacode-cli 使用说明：启动、参数、会话恢复、当前限制 |
| [`acp-interop-notes.md`](acp-interop-notes.md) | ACP 互操作踩坑：v1/v2 差异、版本降级、重入死锁、stdin 竞争 |
| [`herdr-app.md`](herdr-app.md) | herdr-app 调研：终端看板而非 ACP host，可借鉴窗口/运行时分离与 agent 状态模型 |
| [`paseo.md`](paseo.md) | paseo 调研：诞生时间线（2025-10 `voice-dev` → 2025-11 改名 Paseo）+ 混合 provider 架构（旗舰手写直连 claude/codex/opencode/pi/omp，长尾走 ACP + plugin SDK），对照 t3code / aacode |
| [`acp-client-server-separation.md`](acp-client-server-separation.md) | ACP 客户端的「客户端 / 服务端分离」架构：先澄清 registry 只登记 agent（服务端）不登记 client；按分离程度分 A（host/daemon + 瘦客户端：Orca/AgentDeck/Chips/Sikemux…）/ B（relay/SSH 接入）/ C（stdio→网络连接器）三档，附待核实清单（初稿，未逐个读源码） |
| [`t3code-server-capabilities.md`](t3code-server-capabilities.md) | t3code server 能力清单与 ACP 适配原则：server 拥有能力，GUI 只是视图 |
| [`t3-thread-history-and-runs.md`](t3-thread-history-and-runs.md) | t3code 的 Thread 历史分页（HTTP + cursor）与 Run/Attempt 运行模型；Zed 的「只存元数据、打开时重放」路线及 aacode 采用该路线的理由 |
| [`acp-connection-state.md`](acp-connection-state.md) | 线程与 ACP 进程的连接状态三方对比：aacode 的 `ThreadSession` / `ThreadHandle`（每 agent 一个连接池 + 每线程一 session，会话首次交互才打开）、t3code 的 provider session 池（idle 回收）、Zed 的 `AgentConnectionStore`（每 agent 一进程 + 每线程一 session，连接状态 UI 可见） |
| [`plan/remote-access-staging.md`](../plan/remote-access-staging.md) | 远程功能分层：先「另一客户端连桌面端」，后「一客户端连多设备」 |
| [`plan/remote-minimal-design.md`](../plan/remote-minimal-design.md) | 远程最小版设计：host 在桌面端、WebSocket + 配对码、复用 acp_client 领域类型 |
| [`t3code-remote-access-and-routing.md`](t3code-remote-access-and-routing.md) | t3code 配对入口（Authorized clients → Create link）、`t3` CLI 独立安装、LAN/T3 Connect 路由优先级（LAN 优先、relay 兜底）与 aacode 最小版对照 |
| [`t3code-draft-thread-lifecycle.md`](t3code-draft-thread-lifecycle.md) | t3code 草稿线程的完整生命周期：Add Project 之后进 `/draft/$draftId`、zustand persist 到 localStorage 的字段与裁剪规则、侧边栏「有内容且已离开该草稿才列出」的冻结快照、发送时的原地 promotion；附 aacode 现状 |

## 待补（还没写的对比）

- CLI 交互形态：流式输出、工具调用的展示、审批流程（Claude Code 的 `/permissions`、
  Codex 的 `approval_policy`、opencode 的 `permission`）
- 设置/凭证：多层设置文件、项目级覆盖、密钥来源
- 会话持久化：历史存哪、怎么压缩、怎么恢复
- ADE：ACP v1/v2 的差异、MCP 的接入点、多 agent 编排

写之前先确认：这件事**是不是库层的**。如果是，去 `aa-ai` 写。