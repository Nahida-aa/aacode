# 本地存什么：元信息 vs 完整消息

> 日期：2026-11-29
>
> 澄清一个反复出现的含糊说法："本地 thread 丢了"到底丢的是什么？
> 客户端应该自己存一份完整消息，还是只存元信息？
>
> 结论：**对外部 ACP agent，头部实现都只存元信息，消息内容留在 agent 侧，
> 连接时通过 `session/load` 回放。这与我们的设计判断一致。**

## 1. 三种存储模型（实测）

| 对象 | 本地存什么 | 恢复时消息从哪来 |
|---|---|---|
| **Zed 原生 agent** | 完整消息历史（SQLite `threads.db`，`data` 列是 zstd 压缩的序列化 JSON） | 本地 DB（`agent.rs:1781-1793` `load_thread` → `Thread::from_db`） |
| **Zed 外部 ACP agent** | 只存元信息（标题、归档状态、`sessionId → threadId` 索引） | agent 侧，`session/load` 回放（`session-recovery.md §3.3`） |
| **T3 Code OpenCode 专用 provider** | 只存引用 `nativeThreadRef`（指向 agent 的 sessionId） | agent 侧，`session.get(nativeId)` 续接（不回放） |
| **T3 Code acpRegistry provider** | 只存 `nativeThreadRef.nativeId` + 标题等 provider metadata | agent 侧，`session/load` / `resume` |

### 1.1 Zed 原生 agent：本地存完整消息

证据：`crates/agent/src/db.rs`

- `:403` `ThreadsDatabase`，`:459-463` 生产环境路径
  `paths::data_dir().join("threads").join("threads.db")`；
- `:466-473` 建表 `threads(id, summary, updated_at, data_type, data BLOB)`；
- `:57-59` `DbThread` 结构含 **`pub messages: Vec<Arc<DbMessage>>`**——完整消息；
- `:187` `zstd::encode_all(...)` 压缩后存 BLOB（`:558,575`），`:717-720` 解压反序列化。

原生 agent 恢复时 `agent.rs:1781-1793` 直接 `database.load_thread(id)` → `Thread::from_db`，
不需要连 agent 回放。这是"原生 agent 自己就是 server，DB 即真相"的模型。

### 1.2 Zed 外部 ACP agent：只存元信息

证据：

- `crates/acp_thread/src` 里**没有** `save_thread` / `ThreadsDatabase` 的调用
  （全目录 grep 无结果）——外部 ACP thread 的消息**不写** `threads.db`；
- 侧栏/归档元数据在 `crates/agent_ui/src/thread_metadata_store.rs:1413-1509` 的
  `ThreadMetadataDb`（`sidebar_threads` 表），含 `threads_by_session: HashMap<SessionId, ThreadId>`
  索引（`:543-558`）——这是"元信息"而非消息内容；
- 导入时 `thread_import.rs:383` `ThreadMetadataStore::save_all(...)` 只保存 thread 元数据；
- 外部 thread 的消息来自 `session/load` 的回放（`session-recovery.md §3.3`、
  `agent_panel.rs:1772-1812` `open_thread` 按 session_id 决定 load/resume）。

### 1.3 T3 Code：存的是引用

- `packages/contracts/src/orchestrationV2.ts:1264` `nativeThreadRef: NullOr(OrchestrationV2ProviderRef)`——
  一个指向 agent 会话的引用；
- 持久化位置：`orchestration_v2_projection_provider_threads.payload_json`
  （`ProjectionStore.ts:2937-2964`、`adapter.ts:1188-1219`），
  用 SQL `json_extract(...,'$.nativeThreadRef.nativeId')` 查归属（`AcpRegistrySessions.ts:90`）；
- OpenCode 专用 provider 的续接靠 `nativeThreadId(providerThread)` + `session.get`
  （`packages/provider-opencode/src/server/adapter.ts:3692,3689-3707`），也不存消息。

## 2. 对 aacode 的设计结论

**我们只存元信息就够了**，不要在本地持久化完整消息副本：

1. **本地存**：`sessionId`、`cwd`（原样）、标题、`updatedAt`、本地 thread 元信息
   （归档状态、UI 状态）、`nativeThreadRef`（指向 agent 会话的引用）。
2. **不存**：消息正文、工具调用输出、plan 等会话内容。
3. **恢复时**：`session/list` 发现 → `session/load` 回放，由 agent 提供完整历史。
4. **投影**：回放的 `session/update` 走与实时相同的 append-only entries 投影，
   内存中的 thread 是 agent 历史的视图，不是副本。

### 为什么这样更好

- **单一真相源**：消息只有 agent 一份，不会出现本地副本与 agent 历史不一致；
- **符合 ACP 设计**：`loadSession` 能力就是为"跨重启 / 跨客户端实例共享会话"设计的；
- **本地数据丢失可恢复**：本地只丢元信息，agent 侧会话完整，`session/list` + `load` 能找回；
- **避免 Zed 原生 agent 的复杂度**：Zed 存完整消息是因为它自己就是 agent（DB 即真相），
  我们是纯客户端，没有这个理由。

### 一个必须接受的代价

本地不看 agent 就**无法离线浏览历史**——无网络/agent 不可用时，只有元信息可显示。
这与 Zed 外部 ACP agent 的行为一致（外部 thread 依赖 agent 回放），可以接受。
如果要支持离线浏览，那是另一个需求（本地缓存回放），不是基线。

## 3. 术语澄清（避免再混淆）

本文里的"本地 thread 丢了"准确含义是：**客户端本地的会话引用/元信息丢失了**，
不是"消息正文丢了"——因为我们本来就不存正文。agent 侧会话一直完整。

之前 `session-recovery-discoverability.md` §1.1 里说"本地 thread 丢了，没有任何 UI 路径
从 OpenCode 侧把会话找回"，指的是：T3 Code 的 OpenCode 专用 provider 连
`nativeThreadRef` 的"从 agent 列出/导入"能力都没有，所以一旦本地那个引用丢了
（换实例/删实例），客户端就再也不知道 agent 侧有哪个 sessionId——
尽管 OpenCode 自己的磁盘上还有会话数据。

## 参考

- Zed：`crates/agent/src/db.rs:57-59,403-473,558-575`、
  `crates/acp_thread/src`（无 save_thread）、`crates/agent_ui/src/thread_metadata_store.rs:1413-1509`
- T3 Code：`packages/contracts/src/orchestrationV2.ts:1264`、
  `apps/server/src/provider/AcpRegistrySessions.ts:90`、
  `packages/provider-opencode/src/server/adapter.ts:3689-3707`
- 相关：[session-recovery.md](session-recovery.md)、
  [session-recovery-discoverability.md](session-recovery-discoverability.md)
