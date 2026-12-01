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
| 连接状态存在哪 | server 内存：`ThreadSlot::{Live, Pending}` + `live: HashMap<thread_id, AcpThread>` | server 内存：`ProviderSessionManager` session 池 | 客户端进程内：`AgentConnectionStore`（按 Agent 缓存 `AgentConnection`） |
| 连接粒度 | **每线程一个 agent 进程** | **一个 session 池**，session 可挂多条线程 | **每个 Agent 一个子进程**，进程内多条 session（每线程一条） |
| 是否有显式连接状态 | 有（server 内部，客户端不可见） | 没有单一字段；`activeProviderThreadId` 是历史指针 | 有：`AgentConnectionStatus::{Disconnected, Connecting, Connected}`（**per agent，UI 可见**） |
| 客户端能否看到「线程是否已连 agent」 | 不能（只有历史指针 `agent_session_id`） | 不能（只有历史指针 `activeProviderThreadId`） | 线程级不能；**agent 级能**（连接中 / 已连 / 断开） |
| 何时建立连接 | **打开会话即连**（`SubscribeThread` → `handle()`） | **run 开始时才连**（turn start 决策） | **打开/新建线程视图即连**（`wait_for_connection` + `new_session`/`load_session`） |
| 何时断开 | agent 进程结束/崩溃（`unload`）；用户关线程（`remove`） | 空闲回收（2 分钟 / 不支持 resume 时 30 分钟、pin 上限 4 小时）、删线程、换 provider/model、崩溃、server 重启 | 线程视图释放 → `close_session`（支持时）；运行中的线程切换后保留；连接进程随 store 释放 / app 退出被杀 |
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

## 三、我们的模型

### 服务端状态机

- `ThreadSlot::Pending(PendingThread)`：只有元信息（agent / resume_id / cwd / imported_key），不 spawn
  （`thread_store.rs:36-50`）。
- `ThreadSlot::Live(ThreadHandle)`：已起 agent 进程，`live` 表里持有 `AcpThread` 实体（`thread_store.rs:77-100`）。
- 启动加载 `threads.json` 后**全部 Pending**，`live` 为空（`thread_store.rs:141-197`）。

### 连：首次 `handle()`

- `ThreadNew` → `create()` 只建 Pending（`thread_store.rs:313-342`，`ws.rs:509-530`）；
  导入同理（`thread_store.rs:368-408`，`ws.rs:409-449`）。
- **订阅线程就会连**：`subscribe_thread` 末尾 `state.threads.handle(thread_id)`（`ws.rs:757`）；
  prompt / config / close 等路径同样先 `handle()`（`ws.rs:540-592`）。
- `handle()` 把 Pending 升级为 Live：解析 agent spec、带 `resume_id` 调 `spawn()`
  （`thread_store.rs:411-442`）；`session_loop` 决定 `LoadSessionRequest`（resume）还是
  `NewSessionRequest`（`acp_runtime/src/session_loop.rs:161-177`）。

### 断：进程结束才回 Pending

- agent 进程正常退出 / 崩溃：session task 结束 → 发 `ThreadEnded` → `unload()`
  （`thread_store.rs:618-636`、`462-487`）。`unload` 保留元数据与 `agent_session_id`，
  丢掉 `live` 实体并 `log.reset_thread`（线程序号作废，续传客户端回快照）。
- 用户关线程（`ThreadClose`）：`remove()` 直接删元数据（`ws.rs:550-566`、`thread_store.rs:446-460`）。
- **没有 idle 回收**：`thread_store.rs` / `ws.rs` 里搜不到 idle 逻辑。

### 客户端可见字段

`ThreadSummary`（= `ThreadShell`）只有 `agent_session_id` / `updated_at` / `archived`。
`agent_session_id` 在会话建立时写入并落盘（`thread_store.rs:618-627`），随后壳流发 `ThreadUpdated`。
它是**历史指针**：`Some` = 连过（或导入），`None` = server 登记了但从未连过。

## 四、三方状态转换对照

| 场景 | aacode | t3code | Zed |
|---|---|---|---|
| 新建线程 | Pending，进程不起 | app thread 行，`activeProviderThreadId = null` | 建 session（`new_session`），`ThreadStatus::Unconfirmed` |
| 打开线程 | Pending → Live（起进程、resume、重放） | 不连接，只读 DB 历史 | 复用/建立 agent 连接 + `load_session` 重放 |
| 首次 prompt | 已 Live 或先 `handle()` | turn start 决策后建/复用 session | 已有 session，直接 prompt |
| run 结束、空闲 | 连接保持 | 2 分钟（或 30 分钟）后 idle release | 连接与 session 都保持 |
| 长时间后台工作 | 连接保持 | pin 上限 4 小时后强制 release | 连接保持 |
| 关闭线程视图 | 不触发（桌面端只是不再订阅） | 不触发 | 释放视图 → `close_session`（支持时） |
| agent 进程退出/崩溃 | `unload` → Pending，保留 `resume_id` | 池移除 session，线程行保留，下次 turn 恢复 | 连接进 `Error`/`Disconnected`，重连后 resume/load |
| server 重启 | 全 Pending，首次打开 resume | 池清空，指针仍是旧值，下次 turn 恢复 | 不适用（agent 进程随 Zed 退出被杀） |
| 用户关线程 | `remove` 删元数据 + `ThreadRemoved` | 删除线程 + `provider-session.detached` | 删元数据 + 视图释放关 session |
| 换 model | 重开进程/连接内配置 | `switch_model_in_session` 或 `restart_and_resume` | 走该 agent 的 config option / 重建 session |

## 五、几个容易混淆的点

1. **「Pending」不是客户端草稿。** 客户端点「新建」先发 `ThreadNew`，server 立即建 Pending 并回
   `ThreadCreated`，客户端这时才有行；`agent_session_id: None` 指的是「server 已登记、从未连过 agent」。
2. **只有 Zed 把「连接」做成了一等状态。** 但粒度是 **agent**（`AgentConnectionStatus`），不是线程；
   线程级三方都只有「活动状态」（`idle` / working / waiting）。
3. **历史指针不能当连接标志。** t3code 的 `activeProviderThreadId` 在 idle 回收后不复位；
   我们的 `agent_session_id` 在线程 unload 后保留。它们回答「最近连过哪个会话」，用于恢复。
4. **粒度差异**：我们每线程一个进程；t3code session 池可多线程共享；Zed 每 agent 一个进程、
   进程内每线程一条 session。对应地，只有我们会在「打开过的线程数」上线性消耗进程。
5. **关闭语义差异**：Zed 关视图会 `close_session`（支持时），我们把关闭当「server 端删除线程」，
   t3code 删除线程时发 `provider-session.detached` 但 session 可能仍在池里被其它线程使用。
6. **`ThreadEnded` 语义不同**：我们把它当「agent 会话结束」并随后 `unload`；
   t3code 的 run 结束只是 `status` 回 `idle`，provider session 留在池里；
   Zed 的 run 结束只是 `ThreadStatus::Idle`，session 与连接都不动。

## 六、证据索引

aacode（相对仓库根）：

- `packages/apps/server/src/thread_store.rs:36-50`（slot 定义）、`:141-197`（重启恢复全 Pending）、
  `:313-342`（create 只建 Pending）、`:368-408`（import）、`:411-442`（handle 升级 Live）、
  `:446-460`（remove）、`:462-487`（unload）、`:618-636`（on_session / ThreadEnded → unload）
- `packages/apps/server/src/ws.rs:509-530`（ThreadNew）、`:550-566`（ThreadClose）、
  `:745-760`（subscribe_thread → handle）
- `packages/acp_runtime/src/session_loop.rs:161-177`（resume vs new）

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
