# New Thread 创建时机：T3 Code vs Zed（对照）

调研目的：核实「T3 Code 的 New Thread 只是客户端 draft，首条消息才 spawn agent / ACP
`session/new`」这个结论，并补上 Zed 的对应行为。结论：**T3 延迟、Zed 立即**，两者不是同一种
架构，不能互相套用。

调研对象：
- Zed：`/home/aa/repos/ide_ls/learn_ls/zed`（官方克隆，本地版本以 2026-12-01 工作树为准）
- T3 Code：`/home/aa/repos/ade_ls/learn_ls/t3code`
- aacode：本仓库（已完成 deferred session，见 `../decisions/0005-t3-style-provider-refactor.md:162,196`）

> 订正（2026-12-02）：aacode 的 `ThreadSlot` / `PendingThread` / `Live` 状态机已在
> agent-connection-refactor P3 删除（`agent-connection-refactor.md:55,324`）。现在
> `ThreadStore::create()` 只写 `ThreadMetadata`，是否 spawn 由首次交互（`handle()` →
> `open()`）决定。文中 §三、§四、§五里以 `ThreadSlot` 描述 aacode 现状的句子已按当前代码更新；
> 其余小节只描述 T3 / Zed 事实，不受影响。

## 结论速览

| | T3 Code | Zed（外部 ACP agent） | Zed（内置 agent） | aacode 现状 |
|---|---|---|---|---|
| 点 New Thread 时 | 纯客户端 draft，导航 `/draft/$draftId` | 立即发 ACP `session/new`，拿到 `session_id` 后建 thread | 立即在进程内 `Thread::new` + 注册 | `ThreadNew` 只写 `ThreadMetadata`，不 spawn、不建 ACP session |
| 首条消息时 | 才 `launchThread → openSession → spawn` | 只发 `session/prompt`，session 早已存在 | 只发 prompt，thread 早已存在 | 首次交互（`handle()` → `open()`）时才连 agent、建 session |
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
- 首条消息：`apps/web/src/components/chat/useComposerSend.ts` → `commands.ts:812-862`
  的 `launchThread` →
  `ThreadLaunchService.ts` 的 `defer_start` → `ProviderSessionManager` 真正 `openSession`/spawn：
  `docs/compare/t3-model-latest-findings.md:63-67`。
- 草稿本身的持久化、侧边栏可见性与 promotion 细节见
  [`t3code-draft-thread-lifecycle.md`](t3code-draft-thread-lifecycle.md)。
- 决策记录：`docs/decisions/0005-t3-style-provider-refactor.md:162-164,196`。

## 三、aacode 现状（与 T3 对齐）

- `ThreadStore::create()` 只写 `ThreadMetadata`（`packages/apps/server/src/thread_store.rs:388-411`），
  **不 spawn agent、不建 ACP session**；`ThreadNew` 收到的 model 也先记进 `models` 表。
- 真正连 agent 发生在首次交互：`SubscribeThread` → `handle()`（`thread_store.rs:544-566`，
  每线程一把打开锁）→ `open()`（`:568` 起）从连接池取该 agent 的连接、建 session；
  句柄是 `ThreadSession` / `ThreadHandle`。没打开过的线程只有元数据。
- 也就是说：aacode 的 deferred 是「元数据先登记、会话懒打开」，没有 Pending → Live 状态机。

## 四、为什么不同

1. **架构边界不同。** Zed 是 Rust 原生客户端 + 内置 agent（也在同一进程）；外部 ACP agent
   虽然跨进程，连接由 `AgentConnectionStore` 常驻管理，`new_session` 是一次廉价 RPC。
   因此「先建 session 再等输入」成本可接受，还能提前拿到 `session_id`、能力/config options、
   提前做 auth preflight。T3/aacode 是跨进程 ACP 客户端，spawn agent + `session/new` 成本高，
   且要在首条消息时才知道 model 等输入，所以用 deferred session 把副作用推迟。
2. **模型/配置输入时机不同。** T3 把 model 作为 `ThreadNew` 输入，session 起来后再应用；
   aacode 的 `ThreadStore.models` 同理（`thread_store.rs:118-119,406-408`）。
   Zed 在 `new_session` 请求里就带上 initial config options（`acp/v2.rs:1391-1398`），
   所以无需等待首条消息。
3. **概念命名易混淆。** 两边都有 "draft"，但 Zed 的 draft 是「无消息的 live thread」，
   T3/aacode 的 draft 是「无 agent 的客户端占位」。做代码搜索/移植时不能按名字推断行为。

## 五、对 aacode 的启示

- 不要因为 Zed 在 New Thread 就 `session/new` 而回退 deferred session：
  Zed 的前提是原生集成 + 连接常驻 + 请求里就能带 config options，aacode 不具备。
- 如果未来要做「预热」（提前连 agent），可借鉴 Zed 的 auth preflight 与
  `session/new` 失败后的 `CloseSessionRequest` 回收（`acp/v1.rs:1437-1456`），
  但必须守住「会话在唯一入口创建」的约束（目前是首次交互 `handle()` → `open()`），
  并保证释放路径存在，避免预连之后没人回收。
- 术语以 [`0008`](../decisions/0008-draft-thread-client-side-with-zed-timing.md) 为准：
  aacode 的草稿叫「草稿线程 / DraftThread」；`deferred session` 只描述 server
  「先登记元数据、会话懒打开」的机制，**不再用 `pending` 指代草稿**。

## 六、Zed 的空 session 与回收

追问：点 New Thread 立即 `session/new`，会不会积累「从未 prompt 就被丢弃」的空 session？
查证结论：**Zed 确实会创建这类空 session，但有几条回收路径；其中 ACP v1 与 v2 行为不同，
v2 的关键清理路径并不发 `session/close`。**

### 1. 空 session 是否会被回收

- **侧边栏删除一个 parked draft（未发过 prompt）**：`remove_thread_internal()` 只做
  `remove_retained_thread()` + `ThreadMetadataStore::delete()` + 清 `draft_thread` 指针，
  **没有 ACP `session/close` / `session/delete`**：
  `crates/agent_ui/src/agent_panel.rs:3411-3457`。测试
  `agent_panel.rs:9770-9777` 证实 `remove_thread` 后 view 被释放（`removed.upgrade().is_none()`），
  但未断言任何 close 调用。
- **切 agent / 开新 thread 时 park 旧 draft**：旧 thread 的 `ConversationView` 被放进
  `retained_threads`（`agent_panel.rs:1894-1937`，park 语义见 `:1904`），并未销毁，
  空 session 继续保留，属于**有意的短期缓存**。
- **定时/上限清理**：`cleanup_retained_threads()` 只对「idle 且可 load 且无 pending 输入」
  的 retained thread 做 LRU 淘汰，阈值 `max_idle_retained_threads` 默认 5：
  `agent_panel.rs:4405-4433`、`crates/agent_settings/src/agent_settings.rs:216`、
  `assets/settings/default.json:1197`（测试 `agent_panel.rs:12013-12086`）。
  淘汰动作 `remove_retained_thread()` 只是从 map 移除并退订（`:4400-4403`），
  **不发 close/delete**。空 draft thread 的 `is_idle_for_retention()` 在 entries 为空时通常成立
  （`crates/acp_thread/src/acp_thread.rs:4733-4737`、`4319-4321`），所以会被 LRU 淘汰。
- **ACP v1 的实体回收（真正发 CloseSessionRequest）**：v1 的
  `register_session()` 对 `AcpThread` 注册 `observe_release`，thread 释放时
  `release_session()` → `close_session_and_drain()` → 若 agent 声明支持 close 则发
  `acp::CloseSessionRequest`（`crates/agent_servers/src/acp/v1.rs:845-864,915-962,58-74`），
  trait 默认 `should_close_sessions_on_release() = supports_close_session()`
  （`crates/acp_thread/src/connection.rs:162-167`）。所以 v1 空 thread 被释放时**会**回收远端 session。
- **ACP v2 明确不这么做**：`should_close_sessions_on_release()` 返回 `false`，注释写
  「V2 close cancels agent-owned work; disposing a view must only detach」：
  `crates/agent_servers/src/acp/v2.rs:1716-1719`；`ConversationView` 的 `on_release` /
  `set_server_state` 调 `release_sessions()`（`conversation_view.rs:1133-1145,1202-1204`），
  但 v2 下该调用是 no-op（`:1079-1085`）。v2 的 thread 释放钩子
  （`acp/v2.rs:767-796`）仅做 `remove_session()` 本地解绑，**不**发 `CloseSessionRequest`。
  因此 v2 空 session 会留在 agent 侧，直到别处显式 close/delete 或会话自然结束。
- **显式删除线程会回收**：Archive 视图的 `remove_selected_thread` / `delete_thread`
  调 `session_list.delete_session(session_id)`（`crates/agent_ui/src/threads_archive_view.rs:790-854`），
  v2 实现发 `DeleteSessionRequest`（`acp/v2.rs:1919-1947`）。这是用户手动清理的路径，
  不是自动 GC。`close_all_sessions()` 也存在（`conversation_view.rs:1051-1077`），
  调用方是 `release_sessions()`，v2 下不触发。
- **内置 agent**：`Agent::new_session` 进程内 `Thread::new` + `register_session`
  （`crates/agent/src/agent.rs:835-894`）；`NativeAgentServer` 未实现 close_session，
  用 trait 默认实现返回错误（`connection.rs:145-147,169-177`）。
  `delete_session()` 走 `ThreadStore::delete_thread()`（`agent.rs:3590-3593`），
  仍只有显式删除才回收；`on_release` 只清理 skill index（`agent.rs:717-722`）。
  **未找到内置 agent 空 thread 的定时 GC 证据**。

### 2. 判断

- 会不会积累空 session：**会，但量受 UI 生命周期限制**——空 thread 停留在 draft 槽或
  `retained_threads`（有上限 5）期间是预期保留；被 LRU 淘汰/侧栏删除后，
  ACP v1 会发 `session/close` 回收，ACP v2 与内置 agent 不发 close，仅是本地解绑，
  远端/进程内 session 需等 agent 自行结束或用户从 Archive 显式 Delete
  （`DeleteSessionRequest`）。
- 风险：对「v2 + 不支持 delete」的 agent，频繁点 New Thread 又放弃，
  理论上会在 agent 进程堆积空 session；Zed 源码中**未找到定时 GC、session 数量上限
  或空 session 自动 close 的证据**。这是 Zed 「立即 session/new」设计的真实代价，
  也是 aacode 保持 deferred session 的理由之一。
