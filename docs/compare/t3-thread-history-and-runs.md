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

## 7. 对 aacode 的待办（目标形状，未实现）

1. **协议加 Run 身份**：`RunId` / `RunAttemptId` 类型；`TurnStart { thread_id, run_id, attempt_id, user_message_id }`；
   `TurnEnd` 带 `run_id`；`Entry` 是否带 `run_id` 待定（t3code 是投影里关联，不塞进每个 item）。
2. **历史请求**：`ClientMessage::ThreadHistory { thread_id, cursor, limit, view? }` +
   `HostMessage::ThreadHistoryPage { thread_id, items, next_cursor, has_more }`。
   WS 还是 REST 可再定；t3code 选 HTTP 是为了绕开 WS 的大载荷与超时。
3. **服务端持久化**：`ThreadStore` 把条目落到本地存储（aacode 现在是 JSON + 原子写；
   条目量大时可换 SQLite，`aacode_storage` 已是抽象）。
4. **客户端合并**：先做「按 id 去重 + 前插」，再加 `next_cursor` 与「加载更早」。
5. **排队/steer 的可见性**：`Run.queue_position` 一类字段，等 Run 落地后再补。
