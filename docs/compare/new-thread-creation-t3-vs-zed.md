# New Thread 创建时机：T3 Code vs Zed（对照）

调研目的：核实「T3 Code 的 New Thread 只是客户端 draft，首条消息才 spawn agent / ACP
`session/new`」这个结论，并补上 Zed 的对应行为。结论：**T3 延迟、Zed 立即**，两者不是同一种
架构，不能互相套用。

调研对象：
- Zed：`/home/aa/repos/ide_ls/learn_ls/zed`（官方克隆，本地版本以 2026-12-01 工作树为准）
- T3 Code：`/home/aa/repos/ade_ls/learn_ls/t3code`
- aacode：本仓库（已完成 deferred session，见 `../decisions/0005-t3-style-provider-refactor.md:162,196`）

## 结论速览

| | T3 Code | Zed（外部 ACP agent） | Zed（内置 agent） | aacode 现状 |
|---|---|---|---|---|
| 点 New Thread 时 | 纯客户端 draft，导航 `/draft/$draftId` | 立即发 ACP `session/new`，拿到 `session_id` 后建 thread | 立即在进程内 `Thread::new` + 注册 | `ThreadSlot::Pending`，只登记元信息不 spawn |
| 首条消息时 | 才 `launchThread → openSession → spawn` | 只发 `session/prompt`，session 早已存在 | 只发 prompt，thread 早已存在 | 经 `handle()` 提升为 `Live` 并 spawn |
| 创建时零服务端/Agent 副作用 | 是 | 否（有 `session/new`；可能还有 auth preflight） | 否（进程内建 thread） | 是（对齐 T3） |

## 一、Zed：点 New Thread 就创建 agent 会话

### 1. GUI 动作链（同步、纯视图切换）

- `NewThread` action 注册：`crates/agent_ui/src/agent_panel.rs:475-478`（workspace 级）、
  `agent_panel.rs:6738-6739`（panel 级）。
- `new_thread()` → `new_thread_with_workspace()` → `activate_new_thread()`：
  `crates/agent_ui/src/agent_panel.rs:1862-1880`。
- `activate_new_thread()` 只处理「草稿槽位」：空草稿重置、有内容的草稿 park 到
  `retained_threads`、切 agent 时删除旧草稿元数据，最后调 `activate_draft()`：
  `crates/agent_ui/src/agent_panel.rs:1894-1937`。
  **这段里没有 `new_session` 调用**，但它也不是终点。
- `activate_draft()` → `ensure_draft()` → `create_agent_thread_with_server()` →
  `create_agent_thread_inner()`：`agent_panel.rs:3101-3197`、`4691-4721`、`4758-4805`。
  `create_agent_thread_inner()` 构造 `ConversationView::new(..., resume_session_id: None, ...)`。

### 2. 真正的 session 创建在 `ConversationView::initial_state`

- `ConversationView::new()` 以 `preflight_new_session: true` 调 `initial_state()`：
  `crates/agent_ui/src/conversation_view.rs:1089-1173`。
- `initial_state()` 起一个 async task：等连接建立 →（新会话时）auth preflight →
  **若 `resume_session_id` 为 None，直接 `connection.new_session(...)`**：
  `conversation_view.rs:1393-1404`（等连接）、`1430-1436`（auth preflight）、
  `1445-1482`（有 id 走 `load_session`/`resume_session`，无 id 走 `new_session`）。
- 成功后再拿 `session_id` 构造 `ThreadView`、注册进 `ConnectedServerState`：
  `conversation_view.rs:1509-1574`。

也就是说：**Zed 的 New Thread 不是纯客户端 draft；它立即要求 agent 建 ACP session**，
区别只是这个动作发生在异步 task 里，UI 先显示 loading。
`conversation_view.rs:1619` 的注释甚至写着「A slow agent must not hold up session/new」——
auth 查询不允许阻塞 `session/new`，进一步证明 `session/new` 是建 thread 的必经步骤。

### 3. RPC / 状态（外部 ACP agent）

- trait `AgentConnection::new_session(...) -> Task<Result<Entity<AcpThread>>>`：
  `crates/acp_thread/src/connection.rs:102-126`。
- ACP v2 实现：构造 `acp::NewSessionRequest`（cwd、additional_directories、mcp_servers、
  initial config options）并发出，等 response 后 `create_session_thread`：
  `crates/agent_servers/src/acp/v2.rs:1376-1450`。
- ACP v1 实现同样发 `NewSessionRequest`；若注册失败还会补发 `CloseSessionRequest` 回收：
  `crates/agent_servers/src/acp/v1.rs:1397-1459`。
- `AcpThread::new` 的入参里 `session_id` 是**必填**：`crates/acp_thread/src/acp_thread.rs:4128-4138`。
  Zed 的 UI thread 实体是「已存在 ACP session 的本地投影」，不是先建空壳再补 session id。

### 4. Zed 也有「draft thread」，但语义完全不同

- `AcpThread::is_draft_thread()` 定义为 `entries().is_empty()`（没有消息条目）：
  `acp_thread.rs:4319-4321`；`draft_prompt` 是附带保存的未发送输入：`acp_thread.rs:4323-4339`。
- Panel 的 `draft_thread` / `ensure_draft` 是「当前草稿槽位」的 UI 概念：
  `agent_panel.rs:3101-3197`；`observe_draft_editor` 在 thread 不再 draft 时清空槽位：
  `agent_panel.rs:3199-3219`。相关测试：`agent_panel.rs:15157,15178,15223`。
- 所以 Zed 的 draft = **已经有 ACP session、只是还没发过 prompt 的 thread**；
  T3/aacode 的 draft = **还没有 agent、没有 session 的客户端占位**。名字相同，副作用不同。

### 5. 内置 agent 特例（Rust 进程内，无跨进程 RPC）

- `NativeAgentServer::new_session` 直接 `agent.new_session(project, cx)`：
  `crates/agent/src/agent.rs:3305-3315`。
- `Agent::new_session` 在进程内建 `Thread::new(...)` 并 `register_session`：
  `crates/agent/src/agent.rs:835-863`、`865-894`。
- 时机同样是「点 New Thread 立即创建」，只是没有 ACP wire 流量。

## 二、T3 Code：点 New Thread 纯粹是客户端 draft

- New Thread：`newDraftId()` 生成 id，写客户端 draft store，导航 `/draft/$draftId`；
  **不发 launch/session RPC**（唯一异步是后台读 `t3.json`，不等待）：
  `apps/web/src/hooks/useHandleNewThread.ts:399-430`（见本仓库总结
  `docs/compare/t3-model-latest-findings.md:58-62`）。
- 首条消息：`useComposerSend.ts` → `commands.ts:812-862` 的 `launchThread` →
  `ThreadLaunchService.ts` 的 `defer_start` → `ProviderSessionManager` 真正 `openSession`/spawn：
  `docs/compare/t3-model-latest-findings.md:63-67`。
- 决策记录：`docs/decisions/0005-t3-style-provider-refactor.md:162-164,196`。

## 三、aacode 现状（与 T3 对齐）

- `ThreadStore::create()` 只插入 `ThreadSlot::Pending(PendingThread { spec, cwd, model, ... })`
  和元信息，注释明确「不 spawn agent」，首次交互经 `handle()` 提升为 `Live`：
  `packages/apps/server/src/thread_store.rs:103-129`（enum 见 `:39-42`）。
- `ThreadSlot::Live(ThreadHandle)` 才持有真实 agent 句柄：`thread_store.rs:39-40,139`。

## 四、为什么不同

1. **架构边界不同。** Zed 是 Rust 原生客户端 + 内置 agent（也在同一进程）；外部 ACP agent
   虽然跨进程，连接由 `AgentConnectionStore` 常驻管理，`new_session` 是一次廉价 RPC。
   因此「先建 session 再等输入」成本可接受，还能提前拿到 `session_id`、能力/config options、
   提前做 auth preflight。T3/aacode 是跨进程 ACP 客户端，spawn agent + `session/new` 成本高，
   且要在首条消息时才知道 model 等输入，所以用 deferred session 把副作用推迟。
2. **模型/配置输入时机不同。** T3 把 model 作为 `ThreadNew` 输入，session 起来后再应用；
   aacode 的 `PendingThread.model` 同理（`thread_store.rs:35-36,116`）。
   Zed 在 `new_session` 请求里就带上 initial config options（`acp/v2.rs:1391-1398`），
   所以无需等待首条消息。
3. **概念命名易混淆。** 两边都有 "draft"，但 Zed 的 draft 是「无消息的 live thread」，
   T3/aacode 的 draft 是「无 agent 的客户端占位」。做代码搜索/移植时不能按名字推断行为。

## 五、对 aacode 的启示

- 不要因为 Zed 在 New Thread 就 `session/new` 而回退 deferred session：
  Zed 的前提是原生集成 + 连接常驻 + 请求里就能带 config options，aacode 不具备。
- 如果未来要做「预热」（提前连 agent），可借鉴 Zed 的 auth preflight 与
  `session/new` 失败后的 `CloseSessionRequest` 回收（`acp/v1.rs:1437-1456`），
  但必须保持 `Pending` → `Live` 的显式状态机，避免空会话泄漏。
- 术语上建议文档统一：aacode 的 draft 称「pending/deferred session」，
  避免和 Zed 的 `is_draft_thread()` 混为一谈。
