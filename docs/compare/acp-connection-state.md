# 线程与 ACP 连接状态：aacode vs t3code vs Zed

> 只记事实，不做取舍。核对日期：2026-12-01。
> 对照源码：`/home/aa/repos/ade_ls/learn_ls/t3code`、`/home/aa/repos/ide_ls/learn_ls/zed`；
> 我们的实现 `packages/apps/server/src/thread_store.rs`。
>
> 问题来源：三方都区分「线程」与「agent 进程连接」，但暴露给客户端的程度完全不同。
> 这篇把「连接以什么粒度存在、何时连、何时断、客户端能看到什么」逐条对上。

## 结论速览

| | aacode | t3code | Zed |
|---|---|---|---|
| 连接状态存在哪 | server 内存：`AgentConnectionStore`（按 agent）+ `ThreadStore`（每线程会话句柄） | server 内存：`ProviderSessionManager` session 池 | 客户端进程内：`AgentConnectionStore`（按 Agent 缓存 `AgentConnection`） |
| 连接粒度 | **每个 agent 一个进程**，进程内每线程一条 session | **一个 session 池**，session 可挂多条线程 | **每个 Agent 一个子进程**，进程内多条 session（每线程一条） |
| 是否有显式连接状态 | 有：`AgentConnectionStatus` 三态（**agent 级，客户端可见**） | 没有单一字段；`activeProviderThreadId` 是历史指针 | 有：`AgentConnectionStatus::{Disconnected, Connecting, Connected}`（**per agent，UI 可见**） |
| 客户端能否看到「线程是否已连 agent」 | 能：`ThreadMetadata.agent_connection`（agent 级三态）+ `agent_session_id` | 不能（只有历史指针 `activeProviderThreadId`） | 线程级不能；**agent 级能**（连接中 / 已连 / 断开） |
| 何时建立连接 | **打开线程即连**（`SubscribeThread` → `handle()`）；同一 agent 复用连接 | **run 开始时才连**（turn start 决策） | **打开/新建线程视图即连**（`wait_for_connection` + `new_session`/`load_session`） |
| 何时断开 | agent 进程结束/崩溃（线程保留、状态回 Disconnected）；用户关线程（只关该 session，进程留池） | 空闲回收（2 分钟 / 不支持 resume 时 30 分钟、pin 上限 4 小时）、删线程、换 provider/model、崩溃、server 重启 | 线程视图释放 → `close_session`（支持时）；运行中的线程切换后保留；连接进程随 store 释放 / app 退出被杀 |
| idle 回收 | **没有** | 有（session 池 + 定时 release） | **没有**（`idle` 只用于阻止系统休眠） |
| 「未连过 agent」的标记 | `agent_session_id == None`（导入线程例外，一开始就有值） | `activeProviderThreadId == null` | 无（新建即建 session；草稿也是） |
| 条目存放在哪 | agent 侧（我们只存元数据，打开时重放） | 本地 DB（provider thread 行） | agent 侧（元数据在 `ThreadMetadataStore`，打开时 `session/load` 重放） |

## 一、t3code：三层实体 + session 池

| 层 | 类型 | 生命周期 | 持久化 |
|---|---|---|---|
| app thread | `OrchestrationV2AppThread` / `ThreadShell` | 永久（DB 行） | 是 |
| provider thread | `OrchestrationV2ProviderThread` | 每次 run 可能新建或 resume | 是（按行） |
| provider session | `ProviderSessionManager` 池里的运行时（ACP 子进程连接） | 临时，可被 idle 回收 | 否（进程内） |

`activeProviderThreadId` 是 app thread **指向最近一次 provider thread 的持久指针**，不是 liveness：

- 创建时就给 `null`：新建 `Orchestrator.ts:4255`、分叉 `ThreadForkService.ts:122`、导入 `ThreadImportService.ts:156`、legacy 导入 `LegacyV1ThreadImporter.ts:233`、子 agent 线程 `Orchestrator.ts:10355`。
- 由 `provider-thread.updated` 事件写入：内存投影 `ProjectionStore.ts:1197-1200`，落库列 `active_provider_thread_id` `ProjectionStore.ts:3048-3068`。
- 断开只删「session ↔ thread 绑定表」：`provider-session.detached` → `ProjectionStore.ts:2971-2983`；
  没有找到把 `active_provider_thread_id` 写回 `NULL` 的路径（grep 无结果），所以 idle 回收后它仍是旧 id。

### 连：turn 开始，不是打开线程

`decideProviderSessionTransition`（`apps/server/src/orchestration-v2/ProviderSessionTransitionPolicy.ts:32-88`）：

| 输入 | 决策 |
|---|---|
| 没有当前 session（`current === null`） | `create_with_handoff`（新建） |
| continuation 身份不兼容 / driver 变了 | `create_with_handoff`（新建） |
| 换 instance / runtimeMode / workspace | `restart_and_resume`（重启进程 + resume） |
| 只换 model（adapter 分类为 `apply_on_next_turn`） | `switch_model_in_session`（复用连接） |
| 只换 model（adapter 要求 `restart_session`） | `restart_and_resume` |
| 其它 | `reuse`（复用池里的 session） |
| 目标 provider 不可用 / 选择变化未分类 | `reject` |

**线程存在 ≠ 进程在跑**；打开历史、看列表都不触发连接。

### 断：空闲回收是主要路径

`ProviderSessionManager.ts:93-96`：

- `DEFAULT_IDLE_TIMEOUT_MS = 2 * 60 * 1000`（provider 支持原生 resume）
- `NO_NATIVE_RESUME_IDLE_TIMEOUT_MS = 30 * 60 * 1000`（不支持时，进程留更久）
- `DEFAULT_MAX_IDLE_PIN_MS = 4 * 60 * 60 * 1000`（后台工作 / 子 agent 未交付时最多 pin）

判定在 `idleTimeoutFor`（`ProviderSessionManager.ts:654-661`）；`scheduleIdleRelease` 空闲后睡超时，
醒后 `releaseIfStillIdle` → `releaseEntry(reason: "idle_timeout")`（`ProviderSessionManager.ts:1795-1845`、`1875-1905`）。
其它断开来源：删除线程（`ThreadDeletion.ts:189`）、换 provider / 重启会话、进程崩溃、server 重启（池在进程内）。

### 客户端看到什么

`ThreadShell` 只有 `status`（`idle` 或 run 状态）、`activityRunStatus`、`pendingRuntimeRequest`、`lastError`。
客户端判断「在忙」：`activityRunStatus ?? status`（`packages/client-runtime/src/state/threadShell.ts:47-57`）。
shell 里没有 session 列表，也没有连接布尔值；`activeProviderThreadId` 只用于找 resume 目标
（如 `ProviderTurnStartService.ts:888`）。

## 二、Zed：每 Agent 一个连接 + 每线程一条 session

### 连接粒度

- `AgentConnectionStore` 按 `Agent` 缓存连接：`entries: HashMap<Agent, Entity<AgentConnectionEntry>>`
  （`crates/agent_ui/src/agent_connection_store.rs:91-103`）。
- 每条 `AcpThread` 持有同一个 `Rc<dyn AgentConnection>`（`crates/acp_thread/src/acp_thread.rs:3867`、`:4132`），
  也就是说**外部 agent 子进程按 agent 复用，不按线程**；session 才是每线程一条。
- 连接有显式状态机（**UI 可见**，但粒度是 agent 不是线程）：

```rust
enum AgentConnectionEntry { Connecting { .. }, Connected(..), Error { .. } }
enum AgentConnectionStatus { Disconnected, Connecting, Connected }
```

`crates/agent_ui/src/agent_connection_store.rs:16-58`；`Error` 映射为 `Disconnected`。

### 连：打开/新建线程视图即连

- 线程视图启动时 `wait_for_connection()`（`crates/agent_ui/src/conversation_view.rs:1388-1405`），
  连接不存在就按需建立（同一 store 内复用）。
- 拿到连接后立刻建立或恢复 session（`conversation_view.rs:1440-1481`）：
  - 有 session id 且 agent 支持 → `load_session`（连同历史重放）；
  - 没有 → `new_session`；
  - 不支持 load 但支持 resume → `resume_session`（重连后历史不全）。
- 新建线程（草稿）也走这条路径，没有找到「延迟到首条消息才建 session」的分支；
  `ThreadStatus::Unconfirmed` 是 session 刚建、agent 还没上报活动的那一小段
  （`acp_thread.rs:4509-4517` 由 `ForegroundActivity::Unconfirmed/Unknown` 映射）。

### 断：视图释放关 session，进程随 store 走

- 线程视图 `on_release` 时调用 `release_sessions`（`conversation_view.rs:1134-1138`）；
  若 agent `should_close_sessions_on_release()`（默认等于 `supports_close_session()`，
  `crates/acp_thread/src/connection.rs:162-172`），对视图里所有 session 发 `close_session`
  （`conversation_view.rs:1050-1072`）。即**关掉线程视图 = 关掉该 session**（支持 `session/close` 的 agent）。
- 运行中的线程例外：`clear_base_view` / 切换视图会 `retain_running_thread`
  （`crates/agent_ui/src/agent_panel.rs:1850-1860`），不打断生成。
- 连接进程：`AgentConnectionStore` 在 store 释放或 app 退出时 `shutdown_connections`
  （`agent_connection_store.rs:100-118`），runtime 收到 shutdown 后结束子进程
  （`crates/agent_servers/src/acp/runtime.rs:82`、`:103-108`），transport 侧 `kill` 兜底
  （`crates/agent_servers/src/acp/transport.rs:22`）。
- **没有 idle 回收**：`idle` 相关代码是 `update_idle_sleep_prevention`（阻止系统休眠），不是回收 session。
- 进程崩溃 → `LoadError::Exited`（`acp_thread.rs:4098-4100`），连接条目进 `Error`，UI 显示断开，可重连。

### 客户端看到什么

- agent 级：`AgentConnectionStatus`（连接中 / 已连 / 断开）；
- 线程级：只有 `ThreadStatus::{Unconfirmed, Idle, Generating}`（`acp_thread.rs:4084-4088`），
  由 `ForegroundActivity` 映射（`:4509-4517`），是「模型活动」不是「连接状态」；
  侧边栏的 `AgentThreadStatus` 同样只有活动维度（`crates/sidebar/src/sidebar.rs:5983` 等）。

## 三、我们的模型（P3 起：连接池 + 每线程一条会话）

### 服务端状态机

- 连接池 `AgentConnectionStore`（`packages/acp_runtime/src/connection.rs`）：键 = **agent id**，
  条目 `AgentConnectionEntry::{ Connecting, Connected(Arc<ConnectedAgent>), Error{reason} }`；
  `Error` 与「进程已退出」都映射成 `Disconnected`（与 Zed 同款三态）。
- `ConnectedAgent`：一个 agent 进程 + 一张会话表；能力快照只在它身上
  （`initialize_response`），会话句柄只持连接引用。
- `ThreadStore`（`packages/apps/server/src/thread_store.rs`）：`sessions: thread_id → SessionHandle`
  + `threads: thread_id → Arc<Mutex<AcpThread>>`（条目投影）+ `meta`（元数据，落盘）。
  没有会话的线程只有元数据。
- 启动加载 `threads.json` 后所有线程都只有元数据（`agent_connection = Disconnected`）。

### 连：订阅 / 首次交互（懒连接）

- `ThreadNew` / 导入只登记元数据（`create` / `import`），不 spawn agent。
- `subscribe_thread` 末尾 `handle(thread_id)`；prompt / config / cancel / permission 同样先 `handle()`。
- `handle()`：已有会话直接返回；否则在该线程的打开锁内 `connection_for(agent)`
  （同一 agent 复用连接；spec 变了换新连接、旧连接不杀）→ `open_session(new | resume | fork)`：
  - `agent_session_id` 有值 → v2 `session/resume`（`replayFrom: start`）/ v1 `session/load`；
  - 无值 → `session/new`；
  - fork 线程在创建时就打开（fork 的 session id 只有 agent 能给）。
- 状态：`summary()` / `list()` 读 `connections.status(agent)`；连接在飞（锁被占）就是 `Connecting`。
  开始连接 / 连上 / 会话结束都按 agent 广播 `ThreadUpdated`。

### 断：进程结束或用户关线程

- agent 进程退出 / 崩溃：连接断开 → 会话循环退出（`ConnectedAgent::wait_closed`）→ 发
  `ThreadEnded` → 丢实体 → 状态回 `Disconnected`；线程与 `agent_session_id` 保留，下次打开重连。
- 用户关线程（`ThreadClose`）：`close_session`（agent 声明 `session/close` 时）+ 删 `meta` +
  `ThreadRemoved`；进程留在连接池里，别的线程继续用。
- **没有 idle 回收**：连接活到 server 退出 / 进程退出 / 条目被新连接替换且旧会话全部结束。
  最后一条是**本地回收策略**（Zed 零会话也不回收，见 §五.4）。

### 客户端可见字段

`ThreadMetadata`（= `ThreadShell`）带 `agent_connection: AgentConnectionStatus`（三态）、
`agent_session_id`、`title`、`updated_at`、`archived`。`agent_connection` 是 **agent 级**
连接状态（同一 agent 的所有线程同值），不是线程级 session 状态；`agent_session_id` 仍是
历史指针（`Some` = 连过或导入）。连接错误原因随 `ThreadEnded { reason }` 下发。

### 标题同步（0009）

`ThreadSetTitle` 在 server 侧按 agent 能力处理：有能力 → 乐观写 `meta.title` + 调
`session/set_title`，成功回填规范化值、失败回滚；无能力 / 尚未连上 → 不写任何状态，
应答 `ThreadTitleStatus::Unsupported`。

## 四、三方状态转换对照

| 场景 | aacode | t3code | Zed |
|---|---|---|---|
| 新建线程 | 只有元数据，进程不起 | app thread 行，`activeProviderThreadId = null` | 建 session（`new_session`），`ThreadStatus::Unconfirmed` |
| 打开线程 | 起连接（同 agent 复用）→ `resume`/`new` + 重放 | 不连接，只读 DB 历史 | 复用/建立 agent 连接 + `load_session` 重放 |
| 首次 prompt | 已有会话或先 `handle()` | turn start 决策后建/复用 session | 已有 session，直接 prompt |
| run 结束、空闲 | 连接与会话都保持 | 2 分钟（或 30 分钟）后 idle release | 连接与 session 都保持 |
| 长时间后台工作 | 连接保持 | pin 上限 4 小时后强制 release | 连接保持 |
| 关闭线程视图 | 不触发（桌面端只是不再订阅） | 不触发 | 释放视图 → `close_session`（支持时） |
| agent 进程退出/崩溃 | 连接 Disconnected，线程保留 `agent_session_id`，下次打开重连 | 池移除 session，线程行保留，下次 turn 恢复 | 连接进 `Error`/`Disconnected`，重连后 resume/load |
| server 重启 | 全部只有元数据，首次打开 resume | 池清空，指针仍是旧值，下次 turn 恢复 | 不适用（agent 进程随 Zed 退出被杀） |
| 用户关线程 | `remove`：关该 session + 删元数据 + `ThreadRemoved`（进程留池） | 删除线程 + `provider-session.detached` | 删元数据 + 视图释放关 session |
| 换 model | 连接内 config option（同进程） | `switch_model_in_session` 或 `restart_and_resume` | 走该 agent 的 config option / 重建 session |

## 五、几个容易混淆的点

1. **「只有元数据」不是客户端草稿。** 客户端点「新建」先发 `ThreadNew`，server 立即登记并回
   `ThreadCreated`，客户端这时才有行；`agent_session_id: None` 指的是「server 已登记、从未连过 agent」。
2. **只有 Zed 和现在的我们**把「连接」做成了一等状态，粒度都是 **agent**
   （`AgentConnectionStatus`），不是线程；线程级三方都只有「活动状态」（`idle` / working / waiting）。
3. **历史指针不能当连接标志。** t3code 的 `activeProviderThreadId` 在 idle 回收后不复位；
   我们的 `agent_session_id` 在进程退出后保留。它们回答「最近连过哪个会话」，用于恢复。
4. **粒度差异**：P3 起我们是每 agent 一个进程（进程内每线程一条 session），与 Zed 同构；
   t3code 是 session 池可多线程共享。早先「每线程一个进程」已在 P3 改掉。
5. **关闭语义差异**：Zed 关视图会 `close_session`（支持时），我们把关闭当「server 端删除线程」，
   t3code 删除线程时发 `provider-session.detached` 但 session 可能仍在池里被其它线程使用。
6. **`ThreadEnded` 语义不同**：我们把它当「该会话结束」（进程退出 / 线程被删），线程与元数据
   按场景保留或删除，不再有 `unload` 这一步；
   t3code 的 run 结束只是 `status` 回 `idle`，provider session 留在池里；
   Zed 的 run 结束只是 `ThreadStatus::Idle`，session 与连接都不动。

## 六、证据索引

aacode（相对仓库根）：

- `packages/acp_runtime/src/connection.rs`：`AgentConnectionStore::connection_for`（连接复用 /
  spec 变化换连接）、`ConnectedAgent::open_session`、`close_session`、`wait_closed`、
  `elicitation_client_v1/v2`（按 scope 路由）
- `packages/acp_runtime/src/session_loop.rs`：每会话 task，`run_session` 的退出条件
  （输入关闭 / 连接断开）
- `packages/apps/server/src/thread_store.rs`：`handle` / `open`（懒连接 + 打开锁）、
  `session_ended`、`remove`、`set_title`（0009 三态）
- `packages/apps/server/src/domains/threads.rs`：`ThreadNew` / `ThreadClose` / `ThreadSetTitle`；
  `domains/subscriptions.rs` 的 `subscribe_thread` 末尾 `handle()`
- `packages/acp_types/src/agent_info.rs`：`AgentConnectionStatus`、`ThreadMetadata.agent_connection`

t3code（相对仓库根）：

- `packages/contracts/src/orchestrationV2.ts:773-785`（RunStatus）、`:2476-2480`（shell status）、
  `:2503-2545`（ThreadShell 字段，含 `activeProviderThreadId` / `activityRunStatus`）、
  `:1194-1200`（detached 事件载荷）
- `apps/server/src/orchestration-v2/ProviderSessionTransitionPolicy.ts:32-88`（session 决策）
- `apps/server/src/orchestration-v2/ProviderSessionManager.ts:93-96`（idle 常量）、
  `:654-661`（按 native resume 选超时）、`:1777-1845`（idle release / pin）、
  `:1875-1905`（scheduleIdleRelease）、`:1913+`（attachThread）
- `apps/server/src/orchestration-v2/ProjectionStore.ts:1197-1200`（内存写 activeProviderThreadId）、
  `:2971-2983`（detached 删绑定）、`:3048-3068`（SQL 落库）
- `apps/server/src/orchestration-v2/Orchestrator.ts:4255` / `ThreadForkService.ts:122` /
  `ThreadImportService.ts:156` / `LegacyV1ThreadImporter.ts:233`（创建时为 null）
- `packages/client-runtime/src/state/threadShell.ts:47-57`（客户端只按 run 状态判忙）

Zed（相对仓库根）：

- `crates/agent_ui/src/agent_connection_store.rs:16-58`（`AgentConnectionEntry` /
  `AgentConnectionStatus`）、`:91-103`（按 Agent 缓存连接）、`:100-118`（store 释放时 shutdown）
- `crates/acp_thread/src/acp_thread.rs:3845-3890`（`AcpThread` 持有 `Rc<dyn AgentConnection>`）、
  `:4084-4088`（`ThreadStatus`）、`:4091-4102`（`LoadError::Exited`）、
  `:4509-4517`（`ForegroundActivity` → `ThreadStatus`）
- `crates/acp_thread/src/connection.rs:146-172`（`supports_close_session` /
  `should_close_sessions_on_release`）
- `crates/agent_ui/src/conversation_view.rs:1050-1072`（`close_all_sessions`）、
  `:1079-1084`（`release_sessions`）、`:1134-1138`（视图 `on_release`）、
  `:1388-1481`（等待连接 + `load_session` / `resume_session` / `new_session`）
- `crates/agent_ui/src/agent_panel.rs:1850-1860`（`retain_running_thread`）、
  `:3320-3355`（`create_thread_with_options`）
- `crates/agent_ui/src/thread_metadata_store.rs:546`（线程元数据存储）
- `crates/agent_servers/src/acp/runtime.rs:82`、`:103-108`（shutdown → 结束子进程）、
  `crates/agent_servers/src/acp/transport.rs:22`（child kill 兜底）
