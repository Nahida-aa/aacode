# t3code 的 Thread 历史与 Run/Attempt 模型

> 调研日期：2026-12-01
> 来源：`/home/aa/repos/ade_ls/learn_ls/t3code`（dev 分支，本地最新）
> 目的：为 aacode 的「刷新/重连后看历史」「一次运行的身份与状态」定目标形状。
> 只记录事实，不写取舍；取舍放文末「对 aacode 的待办」并标明未实现。

## 1. 数据模型：Thread 之下分 Run 与 Attempt

t3code 的对话实体是 `Thread`，但「一轮用户输入」不是 entry 上的字段，而是独立实体：

| 实体 | 定义位置 | 关键字段 |
|---|---|---|
| `RunId` / `RunAttemptId` | `packages/contracts/src/baseSchemas.ts:305-308` | 品牌化字符串 id |
| `OrchestrationV2Run` | `packages/contracts/src/orchestrationV2.ts:876` | `id`、`threadId`、`ordinal`、`providerInstanceId`、`modelSelection`、`providerThreadId`、`userMessageId`、`rootNodeId`、`activeAttemptId`、`status`、`queuePosition`、`queueHeld`、`explicitQueue`、`steerWhenReadyRunId`、`requestedAt` / `startedAt` / `completedAt`、`checkpointId`、`restartContinuationOfRunId` / `manualContinuationOfRunId` |
| `OrchestrationV2RunAttempt` | `orchestrationV2.ts:937` | `id`、`runId`、`attemptOrdinal`、`rootNodeId`、`providerInstanceId`、`providerThreadId`、`providerTurnId`、`reason`（`initial` / `steering_restart` / `retry` / `provider_recovery`）、`status`（`pending` / `running` / `completed` / `interrupted` / `failed` / `cancelled` / `superseded`）、起止时间、该轮开始时的 modes |

要点：

- **Run 是排队单位**：`queuePosition` / `queueHeld` / `explicitQueue` / `steerWhenReadyRunId`
  表达「这条输入是排队、还是插到某轮里 steer」。
- **Attempt 是执行单位**：一次 Run 可以有多次 attempt（重试、steering 导致重启、provider 恢复），
  `Runs.activeAttemptId` 指向当前那一次；旧 attempt 不删除，状态置 `superseded`。
- **Run 绑定用户消息**：`userMessageId` + `rootNodeId`，所以「这一轮是谁触发的、产出了哪些条目」
  可以反查。
- 每一轮开始时的 model / modes 快照在 attempt 上（`modes` 注释：later change reaches only the next turn），
  即**改模型只影响下一轮**，不回写正在跑的轮次。

## 2. 线程投影与转录：Projection ≠ Transcript

| 结构 | 位置 | 内容 |
|---|---|---|
| `OrchestrationV2ThreadProjection` | `orchestrationV2.ts:2440` | `thread` + `runs` + `attempts` + `nodes` + `subagents` + `providerSessions` + `providerThreads` + `providerTurns` |
| `OrchestrationV2ThreadTranscript` | `orchestrationV2.ts:2468` | `threadId`、`title`、`updatedAt`、`items[]`（面向展示的 turn item 列表） |

客户端从 projection 派生 UI：`packages/client-runtime/src/state/threadExecution.ts:126`
从 `projection.runs` 里取「当前这次 attempt 最近一轮 provider turn」，状态/阶段文案由
`threadExecution.ts:135-151` 根据 `startupPhase` 生成。

## 3. 历史读取：HTTP + cursor 分页（不在 WS 里）

客户端取历史的入口是 HTTP，不是 WS RPC：

`packages/client-runtime/src/state/threadHistoryHttp.ts:19-60`

```ts
fetchEnvironmentThreadHistoryPage({
  prepared, threadId, cursor,
  throughEntryId?, view?: "conversation" | "activity" | "work",
  signer, remoteAuthorization, timeoutMs?
})
// GET {orchestration 组} /thread/:threadId/history
// query: cursor, compactIds=1, [throughEntryId], [view], [deferWork=1]
```

- **必须带 cursor**：服务端先 `decodeThreadHistoryCursor`，非法时返回 `invalid_history_cursor`
  （`apps/server/src/orchestration-v2/http.ts:278-290`）。
- **按视图分页**：`view = conversation | work`；`deferWork` 表示本轮先不取 work 项。
- **`compactIds=1`**：响应里把 id 换成表（`idTable: true`），客户端再展开，减小分页体积
  （`http.ts:307-309`）。
- **`throughEntryId`**：以某条目为界截断（恢复/定位到某条时用）。
- 超时默认 6s（`DEFAULT_THREAD_HISTORY_TIMEOUT_MS`）。

客户端合并逻辑在 `packages/client-runtime/src/state/threadHistoryMerge.ts`：

| 导出 | 作用 |
|---|---|
| `mergeOlderHistoryIntoProjection`（:86） | 把更旧的一页并进已有 projection，保持顺序与去重 |
| `mergeOlderSubagentsIntoProjection`（:206） | 子 agent 的历史单独合并 |
| `applyHistoryPageMeta`（:216） | 写回分页元信息（是否还有更早） |
| `shouldShowLoadEarlierControl`（:233） | UI 是否显示「加载更早」 |
| `isActiveHistoryRequestCursor`（:26） / `clearActiveHistoryLoading`（:33） | 并发分页请求的游标与 loading 归属 |

另有 `threadSnapshotHttp.ts` 与 `boundedThreadSnapshotHttp.ts`：一次性快照与
**有上限**的快照，作为历史分页前的首屏。

## 4. 实时事件与历史的衔接

- WS 只推增量：`packages/client-runtime/src/state/threadStream.ts` 把事件应用到
  projection / 转录上，UI 不直接消费事件。
- 历史（HTTP 分页）与增量（WS）在客户端汇合：分页只补「更早」，新条目只从流里来；
  两者按 id 去重，合并函数在 `threadHistoryMerge.ts`。

### 4.1 客户端状态按线程分区，没有分区就不建

实时事件不是「应用到一个全局当前线程」，而是**按 `environmentId + threadId` 分区**：

| 事实 | 位置 |
|---|---|
| 每线程一份 `EnvironmentThreadState`（projection + status + history + sequence） | `packages/client-runtime/src/state/threadState.ts:8-19` |
| 状态按 `threadKey(ref)`（`environmentId\0threadId`）存成 Atom family | `state/threads.ts:1308-1332` |
| 没有订阅者的线程状态立即销毁（`Atom.setIdleTTL(0)`）；只留一份 resume 快照供恢复 | `state/threads.ts:1299-1326` |
| 线程状态还没建（`data` 为 None）时，事件一律 noop；`thread.deleted` 除外 | `state/threads.ts:609-617` |
| 重新订阅时用缓存快照的 sequence 起点，再靠 `afterSequence` 追平 | `state/threads.ts:300-320` |
| 同一批事件按 `sequence` 去重/丢弃旧事件 | `state/threads.ts:559-577` |

即：**没打开的线程不保留客户端状态，事件直接丢；打开（重新订阅）时用快照 + sequence
追平。** 丢弃之所以安全，是因为服务端持有权威投影与事件序列（§5）。

对 aacode 的落点：v4 已经照这个形状做了——订阅某个线程才收它的流项，客户端持有
`last_sequence`，`snapshot` 带 `snapshot_sequence`，之后按 `sequence` 严格 +1 追平，
缺口用 `after_sequence` 续传、重放不了就回 `snapshot-required`。差异只有两处：
我们的事件日志只在内存、有界裁剪（条目归 agent 所有，进程重启后靠 agent 重放补齐），
所以没有 t3code 那种基于 SQLite 投影的历史分页。

## 5. 持久化

服务端持久化后端是 **SQLite**（`packages/shared/src/nodeSqliteClient.ts` 基于
`node:sqlite`，worker 里持有 `DatabaseSync`）。历史分页读的是持久化后的投影，
所以客户端断线/刷新后仍能按 cursor 往回翻。

### 5.1 为什么自己存一份，外部继续聊会不会过时

`getThreadHistoryPage` 的实现是 `ProjectionStore` 直接查自己的事件日志
（`orchestration_events` 等表，`apps/server/src/orchestration-v2/ProjectionStore.ts:7949`），
**不从 provider 回读**。也就是说 t3code 确实维护了一份自己的会话副本，而不是「历史在 agent 里、
自己只存指针」。原因是它要存的东西 ACP 没有：

- Run / RunAttempt（排队、steer、重试原因、superseded）；
- 权限决策、计划、时间线视图、未读水位（`lastVisitedAt`）、checkpoint 关联；
- 分页读取所依赖的稳定 id 与顺序（provider 的 `load` 不保证重放，opencode 实测就不重放上下文）。

过时问题按三种情况处理：

1. **用户在 t3code 里聊**：t3 是 provider 的唯一驱动方，事件全部经过它并落库，副本完整。
2. **用户绕过 t3，直接用 agent CLI 继续同一个 provider session**：t3 不会自动看到这段增量。
   它的做法是**导入**而非持续同步：扫描 provider 会话后以 `thread.create` +
   `importedNativeThread` 登记（`Orchestrator.ts:17395-17416`），之后由 t3 驱动才继续写。
3. **导入线程的上下文何时接上**：`message.dispatch` 遇到 `importedNativeThread` 时在
   首次派发建立/派生 provider thread 映射（`Orchestrator.ts:4288-4324`），
   即「第一次真正发送」时才接回 agent；t3 的 UI 历史仍来自自己的库，不从 provider 回填。

结论：t3code 接受「外部继续聊的增量不可见」，靠重新导入/扫描补，不做双向合并。


## 6. 与 aacode 现状对比

| 能力 | t3code | aacode 现状 |
|---|---|---|
| 一轮运行的身份 | `RunId` + `RunAttemptId`，含排队/steer/重试原因 | 无：只有 `TurnEnd { thread_id, stop_reason }` 与 `SessionInput::follow_up / steer` 的输入队列 |
| 失败重试的痕迹 | 旧 attempt 保留并标 `superseded` | 无：重连由 `ConnectionManager` 处理，agent 侧重试不可见 |
| 历史读取 | HTTP GET + cursor 分页 + view/compact/through | 无请求；`TODO(server)` 里记着「取某会话已有条目」缺失 |
| 条目持久化 | SQLite 落盘，分页读投影 | 只在 `ThreadStore` 内存里，进程重启即丢 |
| 客户端合并 | `mergeOlderHistoryIntoProjection` + 元信息 + 「加载更早」 | 无；刷新后重新从空开始（Web 端已知缺口） |
| 实时 | WS 只推增量，投影在客户端 | WS 推 `Entry` / `TurnEnd` 等，客户端直接渲染 |

## 7. Zed 的路线：内容只在 agent 侧，打开时重放

t3code 自存副本（§5.1）之外还有另一条路：**客户端不存对话内容，只存线程元数据**；
每次重新打开线程时，用 ACP 的 load / resume 让 agent 把历史重放一遍。Zed 就是这么做的，
**aacode 决定采用这条路线**（理由见 §7.2）。

### 7.1 证据

| 事实 | 位置（`learn_ls/zed`） |
|---|---|
| ACP 线程只有元数据表 `sidebar_threads`，**没有消息表** | `crates/agent_ui/src/thread_metadata_store.rs:1420` |
| 元数据字段：`thread_id`（自己的 uuid）、`session_id`（可空，草稿态）、`agent_id`、`title` / `title_override`、`updated_at` / `created_at` / `interacted_at`、worktree paths、`remote_connection`、`archived` | 同文件 `ThreadMetadata`（:350） |
| 打开已有线程：`supports_load_session()` 就走 `load_session`（重放），否则退到 `resume_session`（不重放）并置 `resumed_without_history` | `crates/agent_ui/src/conversation_view.rs:1442-1473` |
| 崩溃恢复时只能 resume、不能重放，直接报错「Reconnecting requires full history replay」 | 同处 :1458-1462 |
| 连接接口把「带重放的 load」与「不带重放的 resume」分开，`supports_session_history() = load \|\| resume` | `crates/acp_thread/src/connection.rs:129-200` |
| 进程内已经持有的会话直接复用同一个 `AcpThread`，不重复加载 | `crates/agent_servers/src/acp/v1.rs:1039-1047` |
| 内存回收只卸载「能重载」的线程：`supports_load_session() && is_idle_for_retention()` | `crates/agent_ui/src/agent_panel.rs:4407-4436` |
| 只有原生 agent 才把消息存进 `threads.db`（zstd 压缩的 JSON） | `crates/agent/src/db.rs:187`、`:461` |
| agent 的 `SessionInfoUpdate` 可以改标题，但用户改名（`title_override`）优先，不被后续 agent 更新覆盖 | `thread_metadata_store.rs:355-358` |

一句话：**ACP 线程的历史始终归 agent 所有，Zed 只在重新建连时要一遍。**

### 7.2 为什么选这条路（aacode 的决定）

用户会在 agent 自己的客户端里继续聊；回到 aacode（或 Zed）打开同一线程时应该看到最新内容。
自存副本做不到：agent 侧的增量不会同步过来，t3code 只能靠「重新导入」（§5.1）。
重放路线天生正确——每次打开都向 agent 重新拉一遍，最新内容自然出现，也不需要处理「副本
何时过时」。

接受以下代价：

1. **没有历史分页**：重放一次给全量，长线程首屏即全部条目。Zed 如此，我们也如此。
2. **agent 不重放就没有历史**：opencode 实测不重放 `load`（§5.1），只能看到连上之后的内容。
3. **agent 侧删了会话，本地只剩元数据**：打开会失败，UI 要显式提示（对应 Zed 的
   `resumed_without_history`）。

### 7.3 对 aacode 代码的落点

- **v2**：`session/resume` 的 `replayFrom` 缺省是**不重放**，要历史必须显式传
  `{"type": "start"}`。已改在 `packages/acp_runtime/src/session_loop.rs` 的 resume 分支传
  `ReplayFrom::Start`；v2 基线的 session 方法就包含 `session/resume`，不需要能力闸门。
- **v1**：`session/load` 按规范就是「加载并重放」，历史经 `session/update` 通知到达；
  响应里的 `modes` / `config_options` 我们目前不消费。agent 不支持 load 时没有退路，
  错误向上报（v1 没有不带重放的 resume）。
- **实体**：server 侧的会话实体叫 `AcpThread`（`acp_types`），角色对应 Zed 同名结构——
  只是 Zed 放在客户端进程、我们放在 server 进程。它本来是 upsert 语义（文本按 message id
  合并、工具调用按 id 更新、用户消息按末条追加），重放条目重复应用是幂等的，不需要去重。
- **复用**：会话已 live（agent 进程在跑）时直接复用，不重放——与 Zed 的
  `open_or_create_session` 一致。

## 8. 对 aacode 的待办（按 Zed 路线）

1. ~~**线程元数据持久化**~~（已做）：server 的 `ThreadStore` 把元数据落到
   `{home}/threads.json`（`AACODE_THREADS` 可覆盖），字段与 Zed 的 `sidebar_threads` 同形：
   `thread_id` / `agent_session_id`（可空，草稿态）/ `agent` / `cwd` / `title` / `updated_at` /
   `archived` / 导入来源 key / 选中的模型。**只存元数据，不存条目**。
   agent 进程结束（含崩溃）不再删线程，只退回惰性状态（`unload`），下次打开重连并重放。
2. **打开线程即重放**（部分）：重启恢复的线程在首次交互时重新解析 agent 启动配置，
   走 `session/load` / `resume(replayFrom: start)`，条目随重放广播给所有客户端。
   仍缺：**已 live 的线程对新客户端没有快照**——晚连上的客户端要等新条目才看得到内容；
   需要 server 在内存里保留每个 live 线程的条目，并在客户端请求时补发（不落盘）。
3. **幂等合并**：每次打开从空投影重建；重放期间同时到达的实时条目按现有 upsert 语义合并。
   不做 cursor、不做「加载更早」。
4. **导入仍保留**：`session/list` 扫描把 agent 侧已有会话登记成本地线程元数据
   （`ThreadStore::import`），首次打开时走第 2 条重放——「导入」与「历史存哪」因此解耦。
5. **不做**：历史分页请求、自存 transcript、双向合并、`threads.db` 式条目落盘。
6. **Run 身份仍值得加**：§1 的 Run / RunAttempt 是「运行身份与排队语义」，与历史存哪无关；
   `TurnStart` / `TurnEnd` 带 `run_id`，`Entry` 不塞 `run_id`（与 t3code 一致）。
