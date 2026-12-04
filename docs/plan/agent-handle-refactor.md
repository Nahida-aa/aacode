# Agent 句柄层重构：句柄 / 会话分离 + AgentHandleStore

> 目标：把「与 server 的连接」和「与 agent 的句柄」彻底分开，参考 Zed 的
> `AgentConnectionEntry` / `AgentConnectionStatus` 建模，并把 agent 存活状态通过协议暴露给客户端。
>
> 命名：aacode 侧统一叫**句柄**（`AgentHandleStore` / `AgentHandleEntry` /
> `AgentHandleRequest` / `Module: agent_handle`）。这**只是把意思说明白，不是新概念**，
> 角色与 Zed 一一对应：
>
> | aacode | Zed | 角色 |
> |---|---|---|
> | `AgentHandle` | `dyn AgentConnection`（trait） | 能对 agent 操作的句柄；实现（v1/v2、子进程）不在句柄里 |
> | `AgentHandleStore` | `AgentConnectionStore` | 按 agent id 持有句柄 |
> | `AgentHandleEntry` | `AgentConnectionEntry` | 句柄槽的 Connecting / Connected / Error |
>
> 本文凡是引用 Zed 源码的地方保留 `AgentConnection*` 原名，不要混淆。
> 另：P1 阶段的 `AgentConnectionStatus` 与 `ThreadMetadata.agent_connection` 后来已并入
> `AgentStatus`，以代码为准；下面的 P1 表格是当时的快照。
>
> 关联：`docs/compare/acp-connection-state.md`（三方对比）。
> 状态：**P1–P4 全部完成并提交**（`5431b98`、P2 / P3 / P4 各自同批）。
>
> 本版先读 Zed 源码再改设计。**拓扑不同是硬约束**：Zed 是 client → agent（连接在 UI 进程里），
> 我们是 client → server → agent（连接在 server 进程里，多个客户端共享）。凡是依赖 gpui `Rc`/`Entity`、
> 「UI 释放线程」这类客户端本地语义的做法，不能照搬，见 §二。

## 零、P1 现状（已完成）

| 层 | 事实 | 位置 |
|---|---|---|
| 协议 | `AgentConnectionStatus { Disconnected, Connecting, Connected }`（`Default` = Disconnected，snake_case） | [agent_info.rs](file:///home/aa/repos/ide_ls/aacode/packages/acp_types/src/agent_info.rs#L164-L178) |
| 协议 | `ThreadMetadata.agent_connection`（无 serde default） | [agent_info.rs](file:///home/aa/repos/ide_ls/aacode/packages/acp_types/src/agent_info.rs#L195-L196) |
| server | 过渡映射 `slots_status`：`Live` → Connected、`Pending`/无 → Disconnected（**P3 已删除**，改由agent 句柄池三态给出） | [thread_store.rs](file:///home/aa/repos/ide_ls/aacode/packages/apps/server/src/thread_store.rs) |
| server | `list()` / `summary()` 填状态；连上 / 退回 Pending 时 `publish_shell_update` | [thread_store.rs](file:///home/aa/repos/ide_ls/aacode/packages/apps/server/src/thread_store.rs#L262-L347) |
| 缓存 | `CACHE_SCHEMA_VERSION = 2`；`restore_shell` 把水合线程的状态归零为 Disconnected | [cache.rs](file:///home/aa/repos/ide_ls/aacode/packages/client_runtime/state/src/cache.rs#L24) |
| 展示 | 桌面圆点、Web `connection_label`、CLI `[已连/连接中/未连]` | [projects.rs](file:///home/aa/repos/ide_ls/aacode/packages/apps/desktop/src/projects.rs#L167)、[app.rs](file:///home/aa/repos/ide_ls/aacode/packages/apps/web/src/app.rs#L661)、[remote.rs](file:///home/aa/repos/ide_ls/aacode/packages/apps/cli/src/remote.rs#L826) |

**唯一没实现的语义**：`Connecting` 从未真正产生（过渡映射只有两态）。P3 起由
`AgentHandleStore` 产生：`status()` 在连接锁被占（spawn + initialize 在飞）时返回 `Connecting`。

## 零·五、P2 现状（已完成）

`packages/acp_runtime/src/agent_handle.rs`（句柄层）+ `session_loop.rs`（每会话 task）。

| 项 | 实现 | 与计划的差异 |
|---|---|---|
| 句柄表 | `AgentHandleStore`：键 = agent id，`handle_for` 槽内 `tokio::Mutex` 排队；`Connected` 且 spec 一致就复用，spec 变了换新连接、旧连接不杀；`Error` 先置后删 | `AgentHandleEntry` 多一个 `Connecting` 占位（P3 用来发状态） |
| 能力 | `AgentHandle.initialize_response: AcpInitializeResponse` 唯一来源；`SessionHandle::capabilities()` 只转发 | — |
| 会话 | `open_session(new / resume / fork)`；`Session { handle, events }`；`SessionDriver::{V1, V2}` 承载发送器 | **没有独立 idle 通道**：v2 的 idle 直接从 `StateUpdate::Idle` 得出，少一条通道 |
| 暂存 | `PendingSessionUpdates`：只有「会话未注册且有创建在飞」才暂存，响应回来按 session id（含公告出的子会话）取回；1024 条 / 16 MiB 上限 | 用本地 generation 代替 Zed 的 request id（`start_session()` 不暴露请求 id） |
| 路由 | ①会话表命中（含子会话公告，child → parent 转发）②创建在飞则暂存 ③未注册 = 记日志 + 关会话 | — |
| v1 | `connect_v1`：`session/new` 可多次、`session/load` 做 resume，一连接多会话 | 协商仍是先 v2、`is_v1_only_message` 才回退 v1 |
| elicitation | 按 `CreateElicitationRequest::scope()` 路由：`Session` 查会话表，`Request` 退化为「单会话才投」 | `Request` 分支的退化是本地方案（Zed 用 `ElicitationStore`，见 §六.3） |
| CLI | 直接走 store + `run_session`，连接身份 = 启动命令 | — |
| server | P3 起直接用agent 句柄池 + `open_session`（`run_session_auto` 已删除） | 见 §零·六 |

单测（`agent_handle.rs` / `agent_handle_wire_tests.rs`，进程内 `Channel::duplex()` fake agent）：
连接复用、spec 变化不杀旧会话、Error 可重连、连接断开 → Disconnected → 可重连、
连接断开时在跑的会话循环退出、响应前暂存顺序、按会话路由、
per-session cancel 不串、未注册会话被关闭、v1 一连接两会话。

## 零·六、P3 现状（已完成）

`packages/apps/server/src/thread_store.rs` 直接建在agent 句柄池上。

| 项 | 实现 |
|---|---|
| 字段 | `handles: Arc<AgentHandleStore>`、`sessions: HashMap<thread_id, ThreadSession { session, permission_tx, elicitation_tx }>`、`opening`（每线程一把打开锁）、`threads`（每线程的实体） |
| 删除 | `ThreadSlot` / `PendingThread` / `live` 状态机 / `agent_session_ids` 独立 map（`agent_session_id` 并入 `ThreadMetadata`，随元数据落盘） |
| `handle(id)` | 已有会话直接返回；没有就在**该线程的打开锁**内二查后 `open()`——并发首次交互只开一个会话 |
| `open(id)` | meta → `agents.spec` → 推一版 `Connecting` → `handle_for(agent)` → `open_session(new / resume / fork)` → 写回 `agent_session_id` → 建实体 → 起 `run_session` → 按 agent 广播 `Connected` |
| 状态 | `summary()` / `list()` 直接读 `connections.status(agent)`（`try_lock` 不阻塞：连接在飞就是 `Connecting`，进程已退出就是 `Disconnected`） |
| `remove(id)` | `close_session` + 丢句柄 → 会话循环收尾；process 留池，别的线程继续用 |
| 会话结束 | 发 `ThreadEnded` → 丢实体 → `reset_thread` → 删会话 → 状态回 `Disconnected`；线程与 `agent_session_id` 保留，下次打开重连 |
| 实体表保留 | 计划里「删 `live`」指删「live / pending 两态状态机」；`threads`（`Arc<Mutex<AcpThread>>`）仍按线程强持有——快照与序号分配都要它 |

单测（`thread_store.rs`，进程内 fake agent + `AgentRegistry::for_tests`）：
同 agent 两线程只 spawn 一次（cwd 不同也复用）、删线程不动共享进程、导入按
`agent/session_id` 去重、`replay_config_options` 仍能重放缓存的 options。

## 一、Zed 实际怎么做的（源码事实）

`/home/aa/repos/ide_ls/learn_ls/zed`：

**1. 条目与状态**

- `AgentConnectionEntry::{ Connecting{connect_task}, Connected(AgentConnectedState), Error{error} }`；
  `status()` 把 `Error` 映射成 **Disconnected**（状态栏只有三态）。`Connected` 里持
  `Rc<dyn AgentConnection>`（强引用）。`crates/agent_ui/src/agent_connection_store.rs:16-54`
- `request_connection`：已有条目直接复用；否则先插 `Connecting`，后台任务成功后替换为
  `Connected`，**失败时先置 `Error` 再把条目从 map 里删掉**（`entries.remove(&key)`）。
  `agent_connection_store.rs:186-249`
- `restart_connection`：正在 Connecting 直接复用该条目；否则 remove 后重连；
  「重连不关旧连接」有测试保证（`restart preserves older views`）。`agent_connection_store.rs:170-184, 428-467`
- store 只持 `Weak<dyn AgentConnection>`（`owned_connections`），退出时逐个 `shutdown()`
  （不发 `session/close`）。`agent_connection_store.rs:115-125, 364-379`

**2. 连接身份与 cwd**

- store 的键是 `Agent`（agent id），**不含 cwd、不含 env**。
- cwd 是**会话参数**：`new_session(self: Rc<Self>, project, work_dirs: PathList)`；
  `SessionContext { cwd, additional_directories, mcp_servers }`。
  `crates/acp_thread/src/connection.rs:121-126`、`acp/v2.rs:141-160`
- 连接上有一个 settings 订阅，但只管默认 config options（模型/档位），**不管 env/command**；
  改 env 不会重启连接（旧进程继续用旧凭据，直到连接结束）。`acp/v1.rs:76-99, 806`

**3. 会话表与路由（v2 / v1 同构）**

- v2：`sessions: HashMap<SessionId, AcpSession { thread: WeakEntity<AcpThread>, subagent_root, .. }>`
  + `session_owners: HashMap<SessionId, SessionOwner { context, initialization, closing }>`
  + `pending_session_updates: PendingSessionUpdates`。`acp/v2.rs:197-211`
- v1：同样有 `sessions` 与 `pending_sessions` 两张表——**ACP v1 也支持一个连接多会话**，
  Zed 的 v1 连接就是这么用的。`acp/v1.rs:76-99`
- **响应前暂存**（这是我们最该抄的一块）：会话创建请求发出前 `begin(request_id)`，
  之后所有 `session/update` 先进暂存队列；响应回来 `take(request_id, session_id)` 按
  **session id** 把属于新会话（含其公告过的子会话）的 update 取回并按序投递，
  其它请求的 update 留在队列里。多个创建请求可以并发，靠 session id 关联。
  未注册会话的 update 视为错误（`Session update for unannounced session {}`），
  并把该会话关掉。`acp/session_updates.rs:14-151`、`acp/v2.rs:1401-1524`
- 子会话：公告（`SubagentUpdate`）在**父会话流**里到达（外层 `session_id` 是父，
  `update.session_id` 是子）；Zed 给子会话建独立 `AcpThread` 并记 `subagent_root`，
  所以子会话的后续流量直接命中会话表。`acp/v2.rs:710-729, 797-808, 1452-1465`
- 连接已关：发请求前 `is_connection_closed` 判定（`is_incoming_closed() || termination().is_some()`）。
  `acp/v2.rs:41-43, 939, 999, 1022, 1592`
- 进程退出：`watch_process` 只打日志；会话/线程由连接关闭的错误自行收敛。`acp/runtime.rs:176-190`
- elicitation：协议**带 scope**——`ElicitationScope::{ Session(ElicitationSessionScope), Request(ElicitationRequestScope) }`
  （v1/v2 同构），`CreateElicitationRequest::scope()` 返回它。`Session` 分支自带 `sessionId`
  （可选 `toolCallId`），可以按会话表路由；`Request` 分支才是「不在任何会话里」（auth / 建会话前）。
  Zed 用连接级 `ElicitationStore` + `active_request_scopes` 追踪 **request 作用域**那一类；
  不能据此推出「协议没有 session id」。
  `agent-client-protocol-schema-1.21.2/src/v{1,2}/elicitation.rs:1493/1456, 1621/1642`、`acp/v2.rs:47-73`

**4. 能力快照放在连接上，不放进会话**

- v2：`AcpV2Connection.initialize_response: acp::InitializeResponse`（完整原生响应）；
  v1：`AcpConnection.agent_capabilities: acp::AgentCapabilities`（扁平快照）。
  两者没有统一类型，统一靠 `Rc<dyn AgentConnection>` 的 trait 方法。
  `acp/v2.rs:196-205`、`acp/v1.rs:76-99`、`connection.rs:102-367`
- `AcpThread` 只持 `connection: Rc<dyn AgentConnection>`，不自己存能力；
  唯一留在会话级的是 prompt capabilities（由连接推 watch 增量）。`acp_thread.rs:3867`
- 协议协商：feature flag 开时先试 v2，仅 `UnsupportedVersion` / `InvalidInitializeResponse`
  才回退 v1，其它错误直接失败。`acp.rs:138-181`
- 原则性注释：「A snapshot belongs to the live process, not to a session or a saved agent
  configuration」（写在该文件的 `auth_status` 上，同样适用于能力快照）。`connection.rs:210`

**5. 没有任何「按时间回收」**

- 会话关闭只有三类触发：`ConversationView::on_release` → `release_sessions` →
  `close_all_sessions`（UI 释放该会话）；连接状态重建/换 agent 时同样 `release_sessions`；
  连接条目被移除（agent 被删除、`restart_connection`）。
  `conversation_view.rs:1035-1083, 1133-1141, 1200-1202`、`agent_connection_store.rs:170-184, 311-325`
- 应用退出是 `AgentConnectionStore::shutdown_connections()` → `connection.shutdown()`，
  **不发** `session/close`（测试断言 `take_close_session_calls().is_empty()`）。
  `agent_connection_store.rs:115-125, 468-469`
- 空闲不回收：store 条目持 `Rc<dyn AgentConnection>` 强引用，所以即使一个会话都没有，
  连接（进程）也活着，直到条目被移除或 app 退出。
- 代码里搜不到任何 idle/TTL 定时器（`agent_ui` / `acp_thread` / `agent_servers` 全无）。
  「2/30 分钟回收」是 **t3code** 的做法，别混到 Zed 上。

## 二、拓扑差异带来的硬约束（client→agent vs client→server→agent）

| 维度 | Zed（client → agent） | 我们（client → server → agent） | 结论 |
|---|---|---|---|
| 连接归谁 | UI 进程；`Rc<dyn AgentConnection>` | server 进程；多个客户端观察 | 状态必须序列化（P1 三态），错误原因走 `ThreadEnded{reason}` |
| 连接生命周期 | store 条目 + 线程强引用，最后一个引用消失即析构 | 只能由 server 明确 `shutdown` / 进程崩溃决定 | 不照抄引用计数语义；写死「server 退出 / 条目回收」两个终止点 |
| 会话何时关 | `observe_release(thread)`：UI 丢弃线程即关会话 | 客户端断开 ≠ 线程结束 ≠ 会话关闭 | 只在 `remove(thread)` / server 退出时关会话；不能拿客户端断线当信号 |
| 连接身份 | 每 Project 一棵 store，键 = agent | 一个 store 服务所有项目/所有客户端 | 键 = agent（不按项目分）；cwd 是会话参数 |
| 客户端数量 | 1 | N（桌面/Web/CLI 可同时开同一线程） | 会话句柄归 server；事件经 `Hub` 广播，状态变化发 `ThreadUpdated` |
| 子会话展示 | 每个子会话一个独立 AcpThread | 子会话折叠进父线程（`SubagentUpdate` 事件） | 只登记「子 → 父」归属，投给父线程；不建子线程 |

## 三、目标结构

### 3.1 `acp_runtime::connection`

```rust
/// agent 句柄：一个 agent 进程 + 一张会话表。
pub struct AgentHandle {
    /// agent id：连接身份就是它（对齐 Zed）。
    agent: String,
    /// 建立连接时用的启动配置（指纹见 3.2）。
    spec: AcpAgentSpec,
    /// 能力：复用协议原生类型（AGENTS.md 约定），v1/v2 都可表达。
    initialize_response: AcpInitializeResponse,
    /// 协议句柄：v1 / v2 两种具体实现，协议独有 API 从这里取原始连接。
    connection: ConnectionHandle,
    /// 会话表：agent session id → 会话槽（线程、能力、通道、子会话根）。
    sessions: Mutex<HashMap<String, SessionSlot>>,
    /// 响应前暂存：见 3.4。
    pending_updates: Mutex<PendingSessionUpdates>,
    /// 连接关闭（进程退出 / 主动 shutdown）时通知所有会话结束。
    shutdown: watch::Sender<()>,
}

/// 协商结果对应的协议句柄；公共操作收在句柄上，协议独有 API 经 v1()/v2() 取回。
pub enum ConnectionHandle {
    V1(AcpV1Handle),
    V2(AcpV2Handle),
}

pub struct AcpV1Handle(v1::ConnectionTo<Agent>);
pub struct AcpV2Handle(v2::ConnectionTo<Agent>);

impl AgentHandle {
    pub fn status(&self) -> AgentConnectionStatus;   // 恒为 Connected（条目层才是三态）
    pub fn is_closed(&self) -> bool;                  // is_incoming_closed() || termination().is_some()
    pub fn capabilities(&self) -> &AcpInitializeResponse;  // 会话只读转发到这里
    pub async fn open_session(&self, request: OpenSessionRequest) -> Result<SessionHandle, String>;
    pub async fn close_session(&self, session_id: &str);
    pub fn agent_session_ids(&self) -> Vec<String>;
}
```

`initialize_response` 是能力的**唯一来源**（Zed：v2 存完整 `InitializeResponse`，v1 存扁平
`AgentCapabilities`，都在连接上）；`SessionHandle` 只持 `Arc<AgentHandle>`，不复制一份。
`AcpHandle`（`AcpV1Handle` / `AcpV2Handle`）留在句柄层（`set_title` 等由会话转调连接）。

**不需要「OpenSession 命令循环」**：SDK 5.5.1 里有两层同名类型——runner 的 `ActiveSession`
（不是 Clone，会话循环持有）和命令句柄 `ActiveSession<Link>`（Clone，用来发 prompt / 改配置）。
v2 的会话用 `build_session` / `fork_session` / `resume_session_from`（`.start_session()`）；
v1 没有这些命令，走原始 `send_request(NewSessionRequest / LoadSessionRequest)`。
`session/new|resume|fork` 都是普通请求，任意任务都能发起
（`block_task` 只禁止在 incoming handler 内 await）。连接闭包只做三件事：
initialize → 交出 `AgentHandle` → 挂住连接（`select!(shutdown, terminated)`），闭包返回即关连接。

### 3.2 句柄表：身份、配置变更、错误（对齐 Zed）

```rust
pub enum AgentHandleEntry {
    Connecting,
    Connected(Arc<AgentHandle>),
    Error { reason: String },
}

impl AgentHandleEntry {
    /// Error → Disconnected（Zed 同款：状态栏只有三态）。
    pub fn status(&self) -> AgentStatus;
}
```

- 键 = **agent id**（对齐 Zed）；cwd 不进身份——`AcpAgentSpec::from_descriptor` 不设
  `spec.cwd`，会话 cwd 走 `session/new`，所以一个进程可以服务不同项目的会话。
- **配置变更**：`AgentRegistry::set` 可在线改 `agent_provider_instances`（env/args），
  server 长驻，若继续复用旧进程就会用旧凭据。借用 Zed `restart_connection` 的**语义**
  （换新连接、旧连接不杀），但**触发条件是本地的**：Zed 由 UI 动作触发
  （`acp_tools.rs:256`、`conversation_view.rs:1271`），我们按「新请求解析出的 spec 与
  `AgentHandle.spec` 不一致」自动触发。旧连接继续服务已开会话，最后一个会话关闭后由
  引用消失回收——**这条回收策略是本地新增的**，Zed 不做（§一.5：零会话也不回收）。
  不做「身份含 env」——那会把「同一 agent」拆成多把键，状态语义变复杂。
- **错误**：先置 `Error`（把原因交给发起线程 → `ThreadEnded{reason}`），随后移除条目
  （Zed 同款），客户端看到的状态就是 Disconnected；下次请求重新 Connecting。
  不存在的「Error 永久占键」问题。
- 并发：槽内 `tokio::sync::Mutex<AgentHandleEntry>`，发起者在持锁期间完成
  spawn + initialize；排队者拿到锁时读到 Connected（复用）或由自己重试。

### 3.3 `SessionHandle`（每条线程一份）

```rust
pub struct SessionHandle {
    /// agent 侧 session id（`ThreadMetadata.agent_session_id` 的唯一来源）。
    pub session_id: String,
    /// 每会话独立通道（不再是连接级）。
    pub input_tx: UnboundedSender<Input>,
    pub cancel_tx: UnboundedSender<()>,
    pub config_tx: UnboundedSender<ConfigOptionChoice>,
    /// 连接引用（不是能力副本）：能力/协议版本一律从连接读，对齐 Zed
    /// 「快照属于活着的进程，不属于会话」。同一个引用也供 `set_title` 用。
    agent: Arc<AgentHandle>,
}

impl SessionHandle {
    /// 能力只从连接读，会话不复制：直接转发到 `AgentHandle.initialize_response`，
    /// 判断仍走 `AcpInitializeResponse::capabilities().session().set_title()` 这类 View。
    pub fn capabilities(&self) -> &AcpInitializeResponse;
    /// 改标题：`set_title.rs` 需要 `ConnectionTo<Agent>`；v1 不支持。
    pub async fn set_title(&self, title: impl Into<String>) -> Result<String, String>;
    pub fn cancel(&self);
    pub async fn close(&self);
}
```

- `SessionHandle` **不存** `capabilities`：`AgentHandle.initialize_response` 是唯一来源
  （对应 Zed 的 v2 `initialize_response` / v1 `agent_capabilities`）。
- 唯一可以留在会话级的能力是 prompt capabilities（Zed 由连接推 watch 增量）；我们目前没有，
  需要时再加，仍然由连接写入、会话只读。
- `set_title` 是 0009 决策的接入点：句柄自带连接引用，P4 已接桌面标题栏，不再找别处拿 `ConnectionTo`。
- 每个会话一个 task 拥有自己的 input / cancel / config 通道与 follow-up 队列，
  不再有「连接级 input_rx」（现在的 `run_session_auto` 就是一连接一会话）。

### 3.4 会话路由（照 Zed 的暂存 + 会话表）

按序判定，不跳步：

1. **响应前暂存**：有会话创建请求在飞（可并发）时，`session/update` 先进
   `PendingSessionUpdates`；创建响应回来后按 **session id** 取回并投递
   （沿 `SubagentUpdate` 公告把子会话一并纳入）。
   → 这解决了「新会话 id 未知」的问题，比「串行开启 + 猜归属」稳。
2. **会话表命中**：`notification.session_id` 在 `sessions` 里 → 投给该线程。
3. **子会话**：公告 `SubagentUpdate` 建立 `child → parent` 归属，后续子会话流量投给
   父线程（发 `ThreadEvent::SubagentUpdate`，不建子线程）。
4. **未注册**：视为错误（对齐 Zed 的 `Session update for unannounced session`）：
   记日志、关掉该会话，**绝不**投给任意线程。

其他流量：

| 流量 | 路由 | 依据 |
|---|---|---|
| `session/request_permission` | `session_id` 查会话表 | 协议字段（v1/v2 都有） |
| `config_option_update` | `session_id` 查会话表 | 协议字段 |
| cancel | per-session 通道 | `SessionHandle::cancel` 只影响自己 |
| idle / follow-up | per-session 队列 | 保持现在 `idle_seen` 语义 |
| elicitation | `request.scope()` 双分支：`Session` 查会话表；`Request` 走本地兜底 | 协议字段（v1/v2 同构） |

elicitation 路由：

- `ElicitationScope::Session(scope)` → `sessions.get(scope.session_id)`，**这就是协议给的
  session id**（可带 `toolCallId`，我们暂时不用它细分到工具调用）。
- `ElicitationScope::Request(_)` → 不在任何会话里（auth / 建会话之前）。Zed 用
  `active_request_scopes` 按 request id 追这类请求；我们还没有「请求 id → 会话」的登记链，
  兜底策略（**本地策略**）：连接上只有一个顶层会话就投给它，否则不投（responder 回 Decline），
  不编「最近活跃会话」这种假精度。以后要做精确归属，再按 request id 登记。

### 3.5 v1（修正上一版的错误）

**v1 不需要独占连接**：ACP v1 的 `session/new` 可以多次调用，prompt / cancel / 通知都带
session id，Zed 的 v1 连接就是一张 `sessions` 表 + `pending_sessions`（`acp/v1.rs:76-99`）。
我们现在的「一连接一会话」是 `run_session_v1` 的实现限制，不是协议限制。

P2 统一形状：v1/v2 都用「连接 + 会话表 + per-session 任务」；差异只在
stop_reason 来自 prompt 响应（v1）、cancel 是 notification（v1）、`session/load` 做 resume（v1）。

### 3.6 server：thread_store 只留「元数据 + 会话句柄」

**必须保留**（删了会断）：

| 保留项 | 归属 | 谁在用 |
|---|---|---|
| `agent_session_id` | 并入 `ThreadMetadata`（meta 持久化），不再有独立 map | `ws.rs` fork 父 id、`persist()`、import、`on_session` |
| `config_options: thread_id → Vec<ConfigOption>` | 留在 `ThreadStore`（客户端投影缓存） | `replay_config_options`、config 回调 |
| `imported: agent/session_id → thread_id` | 留在 `ThreadStore`（落盘 `imported_key`） | `import()` 去重 |
| `models` / `next_id` / 落盘 | 不动 | — |

**删除**：`ThreadSlot` / `PendingThread` / `live` / `agent_session_ids` 独立 map。
新增：`sessions: HashMap<thread_id, SessionHandle>`、`handles: Arc<AgentHandleStore>`。

- `handle(id)`：meta 存在 → `handle_for(agent)`（回调发 Connecting → Connected）→
  `open_session(new | resume | fork)`；已有会话直接返回。
- 状态回调：store 维护「连接 → 引用它的线程」索引，逐个更新 `meta.agent_connection` 并
  `publish_shell_update`。
- `remove(id)`：`close_session` + 删 meta（进程留池）。
- 连接关闭：所有会话结束 → 各线程 `ThreadEnded`、状态回 Disconnected；线程与
  `agent_session_id` 保留，下次打开重连；`unload` 概念消失。
- 客户端（P4）：三态圆点已在 P1 就位，只补 `Connecting` 的呈现（呼吸点、面板头部文案）。

## 四、实施阶段

| 阶段 | 内容 | 验证 |
|---|---|---|
| **P1 已完成** | 协议三态 + 展示 + 缓存 schema 2（`5431b98`） | 全绿 |
| **P2 已完成** | `agent_handle.rs`：条目 / 句柄表 / `AgentHandle` / `SessionHandle` / 会话槽 / 响应前暂存；`run_session_auto` 改为薄封装；CLI 迁移；elicitation 按 `scope()` 路由（`Session` 查会话表） | 单测：身份与 spec 变化（新连接、旧连接不杀）、Error → 可重连、**连接断开 → Disconnected → 可重连**、连接断开时会话循环退出、v1 多会话、**响应前暂存**、**路由四分支**、per-session cancel 不串、未注册会话报错；CLI 跑通 |
| P3 server | store 接进 `thread_store`；删 `ThreadSlot`/`live`/`agent_session_ids`；状态回调发 `ThreadUpdated`；旧连接最后一个会话结束后随 `Arc` 释放（本地回收策略的唯一实现点） | 单测：同 agent 两线程只 spawn 一次（cwd 不同也复用）；改 env 后新线程用新连接、旧会话不受影响；进程退出 → Disconnected → 可重连；fork 取 meta 的 `agent_session_id`；`replay_config_options` 仍工作；导入去重不破 |
| **P4 已完成** | 客户端三态展示（P1 已就位：桌面 `●/◐/○`、Web / CLI 文案）；`ThreadSetTitle` 接 UI（桌面标题栏双击改名 → 乐观显示 → 三态回执提示；0009）；`docs/compare/acp-connection-state.md` 与 `docs/plan/refactor-layering.md` 同步到「agent 句柄池 + 每线程 session」 | 全绿 + `cargo check -p aacode-web --target wasm32-unknown-unknown`；Web 端暂无改名入口（只有展示），不在本轮范围 |

## 五、与上一版计划 / review 意见的差异

| 来源 | 上一版 | 本版（按 Zed 源码修正） |
|---|---|---|
| review「身份含 env」 | 身份 = (agent, cwd, spec 指纹) | 身份 = **agent**（Zed）；cwd 是会话参数；spec 变了走 `restart_connection` 语义 |
| review「路由」 | 串行开启 + 把未知 id 归给 pending | **响应前暂存**，响应后按 session id 投递（Zed `PendingSessionUpdates`） |
| review「Error 占键」 | Error 可被下次覆盖 | Error 先置后删（Zed 同款），客户端只看到 Disconnected |
| 上一版「v1 独占」 | v1 一连接一会话 | **错，已修正**：v1 也支持多会话，Zed v1 就是这么用的 |
| 上一版「elicitation 投最近活跃」 | 最近活跃会话 | 按 `scope()` 双分支：`Session` 查会话表；`Request` 只做单会话兜底（本地策略） |
| 上一版「OpenSession 命令循环」 | 连接闭包内命令循环 | 不需要：`session/new|resume|fork` 是普通请求；v2 用 `ActiveSession<Link>` 命令句柄，v1 走原始 `send_request`；闭包只 initialize + 挂住 |
| 上一版「`SessionHandle.initialize_response`」 | 每个句柄复制一份能力 | **改成句柄层唯一来源**：`AgentHandle.initialize_response`，句柄只持 `Arc<AgentHandle>` 转发（Zed 同款；顺带解决 `set_title` 句柄） |
| review「P3 悬空引用」 | 已补 | 保留项表见 3.6（无变化，继续有效） |
| review「set_title」 | 已补 | 3.3（无变化） |

## 六、风险与边界

1. **路由**：响应前暂存 + 四分支判定都要有专门单测（含「A 会话的通知进不了 B 线程」）。
2. **暂存上限**：Zed 有字节/条数上限，超限就放弃暂存并让创建失败；我们照做（防止 agent 刷爆内存）。
3. **elicitation 的 `Request` 作用域**：协议带 scope，`Session` 分支能按会话表精确路由；
   `Request` 分支（auth / 建会话前）我们没有 request id 登记链，只能单会话兜底。这是本地
   策略，不是协议限制；要精确归属得按 request id 登记。
4. **改 env 不杀在跑会话**：新会话用新连接，旧连接最后会话结束后回收（**本地回收策略**，
   Zed 不做：零会话也不回收）。回收时机归 P3（`sessions` 表清空 + 条目被替换时释放）。
5. **不做 idle 回收**：连接活到 server 退出 / 进程退出 / 条目回收。Zed 也没有时间回收
   （§一.5：只有 UI 释放、连接重建、条目移除三种关闭时机），t3code 的 2/30 分钟回收是另一套做法；
   我们要加也是后续独立改动，并各自定阈值。
6. **共享进程隔离**：同 agent 的线程共用一个进程，取消 / 权限 / config 全按 session 路由；
   不同 cwd 也共用（Zed 语义），因为 cwd 是会话参数。
7. 开发期无兼容负担：字段/结构/消息直接改，旧缓存靠版本号丢弃，禁止 `#[serde(alias)]`。
8. 提交按 P2–P4 分开，每阶段 `cargo test --workspace` 全绿，web 另跑 wasm check。
