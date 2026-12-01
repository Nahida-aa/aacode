# ACP 连接状态：aacode vs t3code

> 只记事实，不做取舍。核对日期：2026-12-01。
> 对照源码：t3code 本地克隆 `/home/aa/repos/ade_ls/learn_ls/t3code`；我们的实现
> `packages/apps/server/src/thread_store.rs`。
>
> 问题来源：两端都区分「线程」与「agent 进程连接」，但**都没有把这个状态完整暴露给客户端**。
> 这篇把「谁在什么条件下连、什么条件下断、客户端能看到什么」逐条对上。

## 结论速览

| | aacode | t3code |
|---|---|---|
| 连接状态存在哪 | server 内存：`ThreadSlot::{Live, Pending}` + `live: HashMap<thread_id, AcpThread>` | server 内存：`ProviderSessionManager` 的 session 池（一个 session 可挂多条线程） |
| 客户端能否直接看到「是否已连 agent」 | 不能（只有历史指针 `agent_session_id`） | 不能（只有历史指针 `activeProviderThreadId`） |
| 何时建立连接 | **打开会话即连**（`SubscribeThread` → `handle()`） | **run 开始时才连**（turn start 时按 `ProviderSessionTransitionPolicy` 决策） |
| 何时断开 | agent 进程结束/崩溃（`unload`）；用户关线程（`remove`） | 空闲回收（默认 2 分钟 / 不支持原生 resume 时 30 分钟，后台工作最长 pin 4 小时）、删线程、换 provider/model/runtime、进程崩溃、server 重启 |
| idle 回收 | **没有** | 有（session 池 + 定时 release） |
| 进程与线程关系 | 一条线程一个 `AcpThread` / 一个 agent 进程 | 一个 provider session 可同时服务多条线程（`attachThread`） |
| 「未连过 agent」的标记 | `ThreadSummary.agent_session_id == None`（导入线程例外，导入时就有值） | `OrchestrationV2ThreadShell.activeProviderThreadId == null` |
| 客户端草稿 | 没有本地占位行：点新建先发 `ThreadNew`，server 建 Pending 后才出现在壳里 | 有乐观更新（`threadLifecycle.ts`），但那是「命令成功前后先套一层状态」，不是「未建线程」 |

## 一、t3code 的三层实体

| 层 | 类型 | 生命周期 | 是否持久化 |
|---|---|---|---|
| app thread | `OrchestrationV2AppThread` / `ThreadShell` | 永久（DB 行） | 是 |
| provider thread | `OrchestrationV2ProviderThread`（agent 侧会话/对话行） | 每次 run 可能新建或 resume | 是（按行） |
| provider session | `ProviderSessionManager` 池里的运行时（ACP 子进程连接） | 临时，可被 idle 回收 | 否（进程内） |

`activeProviderThreadId` 是 app thread **指向最近一次 provider thread 的持久指针**，不是 liveness：

- 创建时就给 `null`：新建 `Orchestrator.ts:4255`、分叉 `ThreadForkService.ts:122`、导入 `ThreadImportService.ts:156`、legacy 导入 `LegacyV1ThreadImporter.ts:233`、子 agent 线程 `Orchestrator.ts:10355`。
- 由 `provider-thread.updated` 事件写入：内存投影 `ProjectionStore.ts:1197-1200`，落库列 `active_provider_thread_id` `ProjectionStore.ts:3048-3068`。
- 断开只删「session ↔ thread 绑定表」：`provider-session.detached` → `ProjectionStore.ts:2971-2983`。
  代码里**没有**找到把 `active_provider_thread_id` 写回 `NULL` 的路径（grep `active_provider_thread_id = NULL` 无结果），
  所以 idle 回收后这个字段仍是旧 id。

`provider-session.detached` 的发出点集中在：线程删除 `ThreadDeletion.ts:189`、provider 切换/重启
`Orchestrator.ts:3471,6037,6129,9169,10219`。

## 二、t3code 何时连、何时断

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

所以：**线程存在 ≠ 进程在跑**；打开历史、看列表都不触发连接。

### 断：空闲回收是主要路径

`ProviderSessionManager.ts:93-96`：

- `DEFAULT_IDLE_TIMEOUT_MS = 2 * 60 * 1000`（provider 支持原生 resume 时）
- `NO_NATIVE_RESUME_IDLE_TIMEOUT_MS = 30 * 60 * 1000`（不支持时，进程留更久）
- `DEFAULT_MAX_IDLE_PIN_MS = 4 * 60 * 60 * 1000`（有后台工作 / 子 agent 未交付时最多 pin 4 小时）

判定在 `idleTimeoutFor`（`ProviderSessionManager.ts:654-661`）；`scheduleIdleRelease` 在空闲后
睡 `idleTimeout`，醒来 `releaseIfStillIdle` → `releaseEntry(reason: "idle_timeout")`
（`ProviderSessionManager.ts:1795-1845`、`1875-1905`）。busy turn 期间不回收；后台工作会
重置 pin 预算，静默超过 4 小时才释放（`ProviderSessionManager.ts:1777-1826`）。

其它断开来源：删除线程（`ThreadDeletion.ts:189`）、换 provider / 重启会话、进程崩溃
（adapter 自己上报 session 结束）、server 重启（池在进程内，重启即空）。

### 客户端看到什么

`OrchestrationV2ThreadShell` 里与「活没活」相关的字段：
`status`（`idle` 或 run 状态）、`activityRunStatus`（`preparing/starting/running/waiting`）、
`pendingRuntimeRequest`、`lastError`。客户端判断「线程是否在忙」的表达式
（`packages/client-runtime/src/state/threadShell.ts:47-57`）：

```text
activityRunStatus !== null ? live : status ∈ {preparing, starting, running, waiting}
```

shell 投影里没有 provider session 列表，也没有「已连接/未连接」布尔值；`activeProviderThreadId`
只被用来关联 provider thread 行（如 `ProviderTurnStartService.ts:888` 用它找 resume 目标）。

## 三、我们的模型

### 服务端状态机

- `ThreadSlot::Pending(PendingThread)`：只有元信息（agent / resume_id / cwd / imported_key），不 spawn
  （`thread_store.rs:36-50`）。
- `ThreadSlot::Live(ThreadHandle)`：已起 agent 进程，`live` 表里持有 `AcpThread` 实体（`thread_store.rs:77-100`）。
- 启动加载 `threads.json` 后**全部是 Pending**，`live` 为空（`thread_store.rs:141-197`）。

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
  丢掉 `live` 实体并 `log.reset_thread`（线程序号作废，续传客户端会回快照）。
- 用户关线程（`ThreadClose`）：`remove()` 直接删元数据（`ws.rs:550-566`、`thread_store.rs:446-460`），
  不是回 Pending。
- **没有 idle 回收**：`thread_store.rs` / `ws.rs` 里搜不到 idle 逻辑；打开过的线程在 agent 不退出时一直占进程。

### 客户端可见字段

`ThreadSummary`（= `ThreadShell`）只有 `agent_session_id` / `updated_at` / `archived`。
`agent_session_id` 在会话建立时写入并落盘（`thread_store.rs:618-627`），随后壳流发
`ThreadUpdated`。它是**历史指针**：`Some` = 连过（或导入），`None` = server 登记了但从未连过。

## 四、对照表：状态转换

| 场景 | aacode | t3code |
|---|---|---|
| 新建线程 | Pending，进程不起 | app thread 行，`activeProviderThreadId = null` |
| 打开/订阅线程 | Pending → Live（起进程、resume、重放历史） | 不连接，只读 DB 历史 |
| 首次 prompt | 已 Live 或先 `handle()` 再发 | turn start 决策后建/复用 session |
| run 结束、空闲 | 连接保持 | 2 分钟（或 30 分钟）后 idle release |
| 长时间后台工作 | 连接保持 | pin 上限 4 小时后强制 release |
| agent 进程退出/崩溃 | `unload` → Pending，保留 `resume_id` | 池里移除 session，线程行保留；下次 run resume/new |
| server 重启 | 全 Pending，首次打开 resume | 池清空；线程指针仍是旧值，下次 run 按决策恢复 |
| 用户关线程 | `remove` 删元数据 + `ThreadRemoved` | 删除线程 + `provider-session.detached` |
| 换 model | 重开 agent 进程后应用（`ConfigOptionSet` 走连接内配置） | `switch_model_in_session` 或 `restart_and_resume` |

## 五、几个容易混淆的点

1. **「Pending」不是客户端草稿。** 客户端的草稿只是输入框内容；点「新建」先发 `ThreadNew`，
   server 立即建 Pending 并回 `ThreadCreated`，客户端这时才有行（桌面端
   `connection.rs` 的 `ResponseValue::ThreadCreated` 分支、Web `app.rs` 的 `new_session`）。
   所以 `agent_session_id: None` 表示的是「server 已登记、从未连过 agent」，不是「客户端草稿」。
2. **两端都没有对 UI 暴露连接状态。** 如果要在侧边栏显示「已连接 agent」，需要新增协议字段
   （我们可用 `agent_session_id` + 一个 runtime 标志；t3code 用 `activeProviderThreadId` + 池内会话）。
3. **t3code 的 `activeProviderThreadId` 不能当连接标志用。** idle 回收后它不会复位；它回答的是
   「这条线程最近绑定过哪个 provider 会话」，用于 resume 与后台任务归因。
4. **t3code 的 session 可多线程共享。** `ProviderSessionManager.attachThread`
   （`ProviderSessionManager.ts:1913` 起）把 `(providerSessionId, threadId)` 绑定起来；
   我们的 `AcpThread` 与线程一一对应，进程数随打开过的线程线性增长。
5. **`ThreadEnded` 在两端的语义不同。** 我们把它当作「agent 会话结束」并随后 `unload`；
   t3code 的 run 结束只是 `status` 回 `idle`，provider session 仍在池里等下一次 turn。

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
