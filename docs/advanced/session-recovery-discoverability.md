# 恢复入口的可发现性：会话丢失时，用户找不到"从 agent 找回"

> 日期：2026-11-29
>
> 问题来源：在 Zed / T3 Code 中确认了 `session/list` + `session/load` 的完整能力后，
> 发现它们把这个能力放在**管理/导入入口**，而非用户遇到会话丢失时会去找的地方。
>
> 与 [session-recovery.md](session-recovery.md) 的关系：
> 那篇回答"**能不能**恢复"（协议与代码支持），这篇回答"**出事时找不找得到**恢复入口"（UX）。

## 1. 问题陈述

ACP 客户端可能因为 bug、误操作或跨实例使用而**丢失本地会话视图**，但会话在 agent 侧
仍然存在。协议上完全 recoverable（`session/list` + `session/load`），但两家头部实现的
UI 入口都藏得很深：

| 产品 | 恢复入口位置 | 用户心智 |
|---|---|---|
| Zed | Threads Sidebar → Thread History → 下载图标 "Import Threads" | "导入外部 agent 的会话"（主动管理） |
| T3 Code | Settings → Providers → 实例卡片 → Native sessions → List sessions → Import | "配置 provider 的原生会话"（管理设置） |

（证据见 [session-recovery.md §7](session-recovery.md#7-用户视角在-zed--t3-code-里到底怎么操作)。）

**为什么这是一个真问题，而不是吹毛求疵**：

1. **需求发生的时刻与入口的位置错配**。用户最需要这个功能的时候，正是"我的会话不见了、
   我慌了"的时候。此时用户会去聊天气泡、新建会话菜单、最近会话列表里找——
   而不会去 Thread History 的下载图标，更不会去 Settings → Providers。
2. **用户可能根本不知道 agent 还留着会话**。很多客户端把会话只当本地状态，用户的心智是
   "删了就没了"。即使 agent 侧有恢复能力，用户也不知道去哪找，等于能力没有。
3. **"导入"这个心智模型把恢复包装成了另一个操作**。用户要恢复自己的会话，
   却要先理解"agent 拥有原生会话 → 我可以导入成 thread"这套概念模型，
   这对普通用户是额外负担。
4. **两家都采用了同一模式，说明这是行业共性盲点**，不是某家的偶然疏忽——
   更说明这是一个值得我们差异化解决的设计问题。

### 1.1 更严重的实例：T3 Code 的 OpenCode 专用 provider 根本没有这个入口

实测发现（2026-11-29，用户反馈"在 T3 Code 里看不到 Native sessions 区块"后查证）：

- T3 Code 把 OpenCode 列为**专用 provider**（`docs/user/providers-acp.md:8`：
  "Agents that T3 Code supports as their own providers, such as Codex, Claude, Cursor,
  Grok, **OpenCode**, Pi ... don't appear in the Registry list"）。
- 专用 provider 的 `driver === "opencode"`（`packages/provider-opencode/src/client.ts:7`），
  而非 `acpRegistry`。而 "Native sessions" 区块只在 `driver === "acpRegistry"` 时渲染
  （`ProviderInstanceCard.tsx:1477`）——**所以 OpenCode 用户根本看不到这个区块**。
- 更关键：专用 provider 走的是 OpenCode 自己的 SDK / HTTP API
  （`@opencode-ai/sdk`、`@opencode/client`，见 `provider-opencode/package.json:52-55`），
  **不是 ACP 协议**。在 `packages/provider-opencode/src` 里搜索
  `session/list` / `listSessions` / `session/load` / `resumeSession` **无任何结果**。
  也就是说这个集成根本不暴露 ACP 的会话发现/恢复能力。
- 服务端也有显式拒绝：`AcpRegistrySessions.ts:138-143` 对没有 `acpSessionManagement`
  的实例返回 `session_list_unsupported`；`:153-161` 要求 `nativeSessions.canLoad || canResume`
  否则 `session_resume_unsupported`。OpenCode 实例（快照里根本没有 `nativeSessions` 字段）
  调这些 RPC 必然失败。
- 结果：用户用 OpenCode 专用 provider 时，**没有任何 UI 路径**能从 OpenCode 侧把会话找回来
  （这里的"本地 thread 丢了"指客户端本地的会话引用/元信息丢了，消息正文本就不在本地；
  详见 [session-storage-model.md](session-storage-model.md)）。
  唯一的"续接"方式是：**还在原来的 T3 线程里、且还是同一个 provider 实例**——
  T3 线程里保存了 `nativeThreadRef`，发消息时用 `session.get(nativeThreadId)` 续接
  （`packages/provider-opencode/src/server/adapter.ts:3692,3689-3707`；v2 `:4974`）。
  官方文档 `docs/user/providers-opencode.md:58-61` 也只说"断线后再发一条 prompt 续接同一个
  OpenCode session"，前提就是同一个线程/实例。
- **换 provider 实例或删掉实例后，旧会话在 T3 里彻底无法找回**：新实例只会 `session.create`
  开新会话（`adapter.ts:3649` / v2 `:4915`），不会枚举旧实例的会话。磁盘上其实有 OpenCode
  会话数据（`~/.opencode/storage/message/session-1`），但 T3 只把它用于**用量统计**
  （`packages/provider-opencode/src/server/usage.ts`），没做成可恢复会话的 UI。
- 官方文档 `docs/user/providers-opencode.md`（全文 93 行）里**没有任何**
  "Native sessions / List sessions / Import / resume existing sessions" 章节；
  `docs/user/welcome-page.md:85-91` 的首次导入也只覆盖 Claude / Codex / Pi，不含 OpenCode。

这把问题从"入口藏得深"升级为"**入口对 OpenCode 根本不存在**"：
用户甚至没有"导入"这个选项，连理解概念模型的机会都没有。

**但要准确表述**：不是"专用 provider 都不能导入会话"——事实恰恰相反：

- T3 Code 的**欢迎页导入**覆盖 Claude / Codex / **Pi**（都是专用 provider），
  从它们的本地会话目录扫描导入（`docs/user/welcome-page.md:85-91`，
  Pi 用 `PI_CODING_AGENT_SESSION_DIR`）。这在 schema 层就限制死了：
  `AgentSessionSource = Schema.Literals(["claudeAgent", "codex", "pi"])`
  （`contracts/src/agentSessions.ts:5`），扫描器也只扫这三种
  (`AgentSessionScanner.ts:1925` 的 `for (const source of ["claudeAgent","codex","pi"])`)；
  导入逻辑在服务端 scanner 里，不在 provider driver 里——所以这是"欢迎页特殊路径"，
  不是"专用 provider 通用导入能力"；
- Settings 里的 **Native sessions** 只覆盖 acpRegistry provider；
- **OpenCode 两条路径都不覆盖**——既不在欢迎页导入列表里，也不是 acpRegistry，
  所以它成了被两个导入机制同时漏掉的主流 agent。

而且能力确实在 agent 侧，有两层直接证据：

1. **SDK 类型定义**：OpenCode SDK v1 有 `Session.list()`（`~/.config/opencode/node_modules/
   @opencode-ai/sdk/dist/gen/sdk.gen.d.ts:108-110`："List all sessions"）；
   v2 有 `client.session.list({ directory, cursor, search, limit, archived, ... })`
   （`.../sdk/dist/v2/gen/sdk.gen.d.ts:379-395`："List sessions across projects, sorted by
   most recently updated"）。T3 已锁定的版本（`@opencode-ai/sdk@1.15.13`、
   `@opencode/client@2.0.28`，`pnpm-lock.yaml:5439,5442,16078-16084`）就带这个 API。
2. **OpenCode CLI 自己在用**：`session list` 命令直接调 `client.session.list(...)`
   （`opencode/packages/cli/src/commands/handlers/session/list.ts:10-31`）；
   作为 ACP agent 也完整支持 `session/list` + `session/load`（见 session-recovery.md §6.0）。

T3 的 OpenCode 集成用了 SDK 大量 session 方法（create/get/messages/children/status/abort/fork/
summarize/update...），**唯独没调 `session.list`**（`packages/provider-opencode/src/server/adapter.ts`，
全目录搜 `session/list`/`listSessions` 无匹配）；会话管理接口 `acpSessionManagement`
（`provider-core/src/server/driver.ts:69-91`）也只由 acpRegistry driver 实现
（`provider-acp-registry/src/server/driver.ts:1259`）。

所以准确说法是 **T3 Code 的产品限制 / 未接入，不是 agent 技术能力缺失**。
而且这倾向于**有意的产品分层**而非纯遗漏：`AcpRegistrySearchStep.tsx:165` 主动把
OpenCode 的 `acpRegistryAgentIds: ["opencode","opencode-v2"]`
（`provider-opencode/src/client.ts:9`）从注册表搜索结果里过滤掉——
即产品有意识地把 OpenCode 保持在"专用 provider"轨道，不走 ACP 通用会话管理路径。

这恰好说明：如果客户端把"会话管理"绑定在特定集成路径（ACP registry 或欢迎页磁盘扫描）上，
就会有 agent 被漏掉；而 aacode 只用 ACP 单一路径 + 能力探测，就不会出现这种不对称
（见 ADR 0001）。

（注意：`client.ts:9` 的 `acpRegistryAgentIds: ["opencode", "opencode-v2"]` 表示同一 agent
也可以通过 Registry 方式接入，此时才有 Native sessions 区块。但用户默认的专用 provider
路径没有。）

## 2. 为什么头部实现会这样（不是简单批评）

要公平地看，两家这么放有它们的逻辑：

- Zed / T3 Code 都是**多 agent 客户端**，会话可能来自任意外部 agent；
  把"列出远程会话 + 导入"放在统一的管理入口，比散落在每个聊天视图里更一致。
- 它们的核心场景是"我想把 Claude/Codex 的会话带进来看"，这是**主动、低频、管理性**的操作；
  "我的会话丢了"是**被动、异常、紧急**的操作。它们优先优化了前者。
- 导入后会变成归档 thread（Zed）或需要手动去侧栏找（T3 Code），
  也说明这套流程本来就不是为"无缝恢复"设计的。

所以问题不是"它们做错了"，而是：**它们没为"异常恢复"这个场景做专门设计**。
这正是我们的机会。

## 3. 我们的设计方向

### 3.1 核心原则：把恢复做成"异常恢复流程"，而不是"管理功能"

同一个 `session/list` + `session/load` 能力，提供**两条入口**：

1. **管理入口**（对齐头部实现）：设置页 / 侧栏的"从 agent 打开会话…"，
   供主动导入使用；
2. **恢复入口**（我们的差异化）：当检测到本地会话视图缺失时，主动把恢复路径
   推到用户面前。

### 3.2 恢复入口的具体形态

按触发强度从弱到强：

1. **空状态引导**：当本地 thread 列表为空、或用户刚删掉一个 thread 后，
   在该位置显示："本地看不到会话了？你的 agent 可能还保存着它 →
   [从 agent 找回会话]"（直接调 `session/list`）。
2. **命令面板一等公民**：注册 `aacode: recover session from agent`，
   名字要用用户会搜的词（"recover" / "找回" / "lost session"），
   而不是内部术语 "native sessions" / "import"。
3. **删除时的预告**：本地"移除会话"按钮的确认框里明说：
   "这只是从本地移除；如果 agent 保留会话，你可以随时从 agent 找回。"
   并给出入口链接。消除"删了就没了"的恐惧。
4. **异常检测后的主动提示**：如果客户端发现 sessionId 在本地缺失但 agent 仍能列出
   （例如启动时对比本地缓存与 `session/list`），提示："发现 N 个 agent 侧会话
   在本地没有对应 thread → [恢复]"。
   注意：这要做成**按需触发**（用户点才列全量），别在启动时无脑拉全部。

### 3.3 与 [session-recovery.md](session-recovery.md) 的设计约束衔接

恢复入口拉到会话后，必须遵守那篇文档里的约束：

- `SessionInfo.cwd` 原样传给 `session/load`（OpenCode 会校验目录一致性）；
- 回放走与实时相同的 append-only 投影，不写专用路径；
- 不要死等 `session/load` 响应（回放静默即完成）；
- 真正的 `session/delete` 是硬删除（OpenCode），UI 不承诺可恢复。

## 4. 验收判据

- [ ] 删掉本地 thread 后，删除确认框明确告知"可从 agent 找回"并给出入口；
- [ ] 本地 thread 列表为空时，空状态里有"从 agent 找回会话"入口；
- [ ] 命令面板搜 "recover" / "找回" / "lost session" 能命中恢复命令；
- [ ] 点击恢复入口 → `session/list` → 用户选择 → `session/load` → 历史回放 → 继续对话；
- [ ] 恢复入口不要求用户理解"native session / import"等内部概念；
- [ ] 恢复是按需触发，不在启动时无脑拉全量会话列表。

## 5. 结论

这是一个**真实的设计问题**：能力存在、协议支持、头部实现也做了，
但它们把入口放在用户出事时不会去的地方，且用"导入/管理"的心智模型包装了"恢复"；
更严重的是，主流 provider 的专用集成（T3 Code 的 OpenCode）连 ACP 会话能力都不暴露，
入口根本不存在。

我们的差异化不在于"实现 `session/list`"——那已经是基线；
而在于**为"会话丢失"这个异常场景设计一条用户找得到、看得懂的恢复路径**。

### 对 aacode 定位的印证

按 [`../plan/acp-client-positioning.md`](../plan/acp-client-positioning.md)，aacode 是纯 ACP
客户端、**不特判任何 agent**。这意味着：

- 用户用 aacode 连 `opencode acp`（ACP 方式）时，OpenCode 声明的完整会话能力
  （list/load/resume/close/delete）对 aacode 全部可用；
- 不会出现 T3 Code 专用 provider 那种"因为走了私有 SDK 集成，所以 ACP 能力消失"的问题；
- 我们只要把本文件 §3.2 的恢复入口做对，就能覆盖 OpenCode / Codex / Claude 等所有 agent，
  不需要为每个 provider 单独补一套会话管理。

这正是"纯 ACP 客户端 + 协议边界只用 ACP schema"原则带来的直接好处。
