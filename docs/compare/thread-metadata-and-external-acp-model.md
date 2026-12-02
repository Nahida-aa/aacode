# 线程元数据类型与外部 ACP 的模型来源对照

> 核实日期：2026-12-02。按 AGENTS.md「保持质疑」，以下结论均先读源码核对。
> 对照：aacode（`acp_types/src/agent_info.rs`、`apps/server/src/thread_store.rs`）、
> Zed（`crates/agent/src/db.rs`、`crates/agent/src/agent.rs`、`crates/acp_thread/src/connection.rs`）、
> t3code（`packages/contracts/src/orchestrationV2.ts`）。

## 结论速览

| | aacode | Zed 原生 agent | Zed 外部 ACP | t3code |
|---|---|---|---|---|
| 轻量元数据 | `ThreadMetadata`（wire + 内存 meta） | `DbThreadMetadata`（DB 行）→ `AgentSessionInfo`（wire） | 同左 | `OrchestrationV2AppThread`（读模型 + wire 一体） |
| 落盘形状 | `StoredThread`（server 私有 JSON） | `DbThread`（完整线程，含 model/messages） | **无**（只有元数据） | AppThread 投影本身落盘 |
| 完整线程内容 | **不落盘**（agent 侧） | DB（`DbThread`） | **不落盘**（agent 侧） | DB 投影 |
| 模型信息恢复 | agent 上报 config option `currentValue` | 本地 `DbThread.model`（原生 LLM 体系） | **agent 上报 config option `currentValue`** | agent 上报 `modelSelection` |

## 一、aacode：wire 视图 vs 持久化记录

- `ThreadMetadata`（[agent_info.rs:203](/home/aa/repos/ide_ls/aacode/packages/acp_types/src/agent_info.rs:203)）：
  客户端列会话/切换会话用的 wire 视图，同时是 server 内存元数据表 `ThreadStore.meta` 的项。
  字段：`thread_id` / `project_id` / `agent_session_id` / `agent` / `cwd` / `title` /
  `updated_at` / `archived` / `agent_connection` / `parent`。
  其中 `agent_connection` 是 server 现算（进程活没活），**不落盘**。
- `StoredThread`（[thread_store.rs:69](/home/aa/repos/ide_ls/aacode/packages/apps/server/src/thread_store.rs:69)）：
  server 私有的落盘形状（`threads.json`）。比 summary 少 `agent_connection`，
  多 `imported_key`（导入去重，来自 `imported` 表）和 `model`（来自 `models` 表）。
  `persist()`（[thread_store.rs:239](/home/aa/repos/ide_ls/aacode/packages/apps/server/src/thread_store.rs:239)）
  把 `meta` / `imported` / `models` 三张内存表拼成 `StoredThread`。
- 结论：两者是**视图 vs 持久化记录**，字段不是严格包含关系（`model` 不在 summary，
  `agent_connection` 不在盘上）。`parent` 已在两处都加（wire + 落盘 serde default）。

## 二、Zed：原生与外部 ACP 分道扬镳

### 2.1 原生 agent 走 `DbThread`

- `Session` 结构（[agent.rs:229](/home/aa/repos/ide_ls/learn_ls/zed/crates/agent/src/agent.rs:229)）
  的注释明确："Holds both the internal Thread and the AcpThread"，
  字段 `thread: Entity<Thread>`（内部消息处理线程）+ `execution: Option<NativeExecution>`。
- `save_thread`（[agent.rs:1970](/home/aa/repos/ide_ls/learn_ls/zed/crates/agent/src/agent.rs:1970)）
  接收 `Entity<Thread>`，调 `to_db()` 生成 `DbThread`（[db.rs:57](/home/aa/repos/ide_ls/learn_ls/zed/crates/agent/src/db.rs:57)）
  落盘；`DbThread` 有 `model: Option<DbLanguageModel>` / messages / token usage / profile / speed 等。
- **`DbThread` 是原生 agent 的持久化结构**：外部 ACP 不走这条路径。
  （曾误以为"Zed 外部 ACP 也存 DbThread"，核实后推翻——见下。）

### 2.2 外部 ACP 只存元数据

- `DbThreadMetadata`（[db.rs:32](/home/aa/repos/ide_ls/learn_ls/zed/crates/agent/src/db.rs:32)）：
  `id` / `parent_session_id` / `title` / `updated_at` / `created_at` / `folder_paths`，**没有 model**。
- `From<&DbThreadMetadata> for AgentSessionInfo`（[db.rs:43](/home/aa/repos/ide_ls/learn_ls/zed/crates/agent/src/db.rs:43)）
  生成 wire 视图（[connection.rs:496](/home/aa/repos/ide_ls/learn_ls/zed/crates/acp_thread/src/connection.rs:496)），
  也没有 model。
- `acp_thread` crate 内**没有** `DbThread` / `save_thread` —— 外部 ACP 的 `AcpThread`
  自己不管完整线程落盘，消息由 agent 持有，重连时通过 `session/resume` 回放。
- 这和我们 aacode 的外部 ACP 路径一致（条目归 agent、只存元数据）。

### 2.2.1 `ThreadMetadata` 与 `DbThreadMetadata` 的关系：新旧存储 + 一次性迁移

两者不是同一个类型的两层，而是**历史演进的产物**：

- `DbThreadMetadata`（[db.rs:32](/home/aa/repos/ide_ls/learn_ls/zed/crates/agent/src/db.rs:32)）
  是**旧版**原生 agent 线程元数据（agent DB 行），由 `agent::ThreadStore` 管理：
  `id`(SessionId) / `parent_session_id` / `title` / `updated_at` / `created_at` / `folder_paths`。
- `ThreadMetadata`（[thread_metadata_store.rs:350](/home/aa/repos/ide_ls/learn_ls/zed/crates/agent_ui/src/thread_metadata_store.rs:350)）
  是**新版**统一 sidebar 元数据（11 字段，含 `thread_id`:UUID / `agent_id` /
  `title_override` / `interacted_at` / `remote_connection` / `archived`），
  由 `ThreadMetadataStore` 存自己的 SQLite 表，注释明确 "for any thread (native or ACP)"。
- 迁移函数 `migrate_thread_metadata()`（[thread_metadata_store.rs:105](/home/aa/repos/ide_ls/learn_ls/zed/crates/agent_ui/src/thread_metadata_store.rs:105)）：
  读 `thread_store.entries()`（返回 `DbThreadMetadata`），对尚未迁移的每条构造
  `ThreadMetadata`（`agent_id: ZED_AGENT_ID`、`archived: true` 等）。
  注释："Migrate existing thread metadata from native agent thread store to **the new metadata storage**"，
  并带 `TODO: Remove this after N weeks of shipping the sidebar`——明确是过渡迁移。
- 迁移完成后 sidebar 只读 `ThreadMetadata`，`DbThreadMetadata` 不再是 sidebar 数据源。
- 另有独立的一条转换：`From<&DbThreadMetadata> for AgentSessionInfo`（[db.rs:43](/home/aa/repos/ide_ls/learn_ls/zed/crates/agent/src/db.rs:43)）
  生成 v2 wire 视图——与迁移无关，是另一条路径。
- **对照我们**：aacode 从一开始就是多 agent 的，只有一份 `ThreadMetadata`（原名 `ThreadSummary`），
  没有"先为原生 agent 建一套、再统一"的迁移历史。Zed 有两个类型是演进产物，不是设计上的两层。

### 2.3 外部 ACP 重开后怎么知道模型

**不是从本地存储读，而是 agent 在恢复时上报的 config option `currentValue`**：
- `AgentModelSelector` 对外部 ACP 是 optional，默认实现返回 `None`
  （[connection.rs:335](/home/aa/repos/ide_ls/learn_ls/zed/crates/acp_thread/src/connection.rs:335)）
  —— Zed 不通过模型选择器记住外部 agent 的模型；
- 外部 ACP 的模型走 `SessionConfigOptionCategory::Model` 的 picker
  （[config_options.rs:646](/home/aa/repos/ide_ls/learn_ls/zed/crates/agent_ui/src/config_options.rs:646)）；
- `select.current_value`（[config_options.rs:41](/home/aa/repos/ide_ls/learn_ls/zed/crates/acp_thread/src/config_options.rs:41)）
  是 agent 告诉客户端"当前模型是哪个"——会话恢复后由 agent 重新上报。
- 所以 `DbThread.model` 字段**只服务原生 agent**，不代表外部 ACP 用它。

## 三、t3code：投影即持久化

`OrchestrationV2AppThread`（[orchestrationV2.ts:556](/home/aa/repos/ade_ls/learn_ls/t3code/packages/contracts/src/orchestrationV2.ts:556)）
一个类型同时是持久 read model 与 wire 视图：`lineage` / `forkedFrom` / `handoff` /
`activeProviderThreadId` / 时间戳 / 项目工作区引用都在里面，列表接口直接返回它。
它没有 summary / stored 的二分，因为事件日志 → 投影 → DB 行这条链路里投影本身就是持久化真相。
我们的二分是"条目归 agent、元数据手写落盘"的直接后果。

## 四、对改名的评估（ThreadMetadata → ThreadMetadata）

`ThreadMetadata` 是 wire/契约类型名，目前在 `packages/` 下有 27 处引用、9 个文件
（acp_types / contracts / server / desktop 各处）。改名为 `ThreadMetadata` 的利弊：

- 支持：与 Zed `DbThreadMetadata` / t3code 投影命名更一致；语义上"摘要"和"元数据"确实接近。
- 支持（修正）：Zed 的 `ThreadMetadata`（[thread_metadata_store.rs:350](/home/aa/repos/ide_ls/learn_ls/zed/crates/agent_ui/src/thread_metadata_store.rs:350)）
  并非"导入专用参数"，而是**所有线程（原生 + ACP）的 sidebar 轻量元数据**：
  `thread_id` / `session_id` / `agent_id` / `title` / `title_override` / `updated_at` /
  `created_at` / `interacted_at` / `worktree_paths` / `remote_connection` / `archived`。
  导入只是**构造**它的一条路径（`thread_import.rs:855`），职责与我们的 `ThreadMetadata` 高度对应。
  （此前我说它"只有 3 个字段、是导入参数"是错的，已核实推翻。）
- 反对（唯一实质理由）：27 处代码引用 + 文档，改名是纯 churn，不带来行为收益。
- 字段集合不同**不构成反对理由**：命名应按语义/角色决定，不是按字段是否完全相同。
  两个类型都是"sidebar 列会话用的轻量元数据"，语义相同就应同名；字段差异是各自实现细节
  （Zed 有 `title_override` / `interacted_at` / `remote_connection`，我们有 `agent_connection` / `parent`）。
- 建议：若要与 Zed 概念对齐，改名 `ThreadMetadata` 是合理的；唯一取舍是 27 处引用 + 文档的
  改动量。当前开发版无兼容负担，这个名字也更准确（Zed、t3code 都用 Metadata/投影语义）。

---

## 五、ACP `session/list` 响应结构（v2 / v1）

> 权威定义：`agent-client-protocol-schema` 1.21.2 的 `v2/agent.rs:3094`（`ListSessionsResponse`）、
> `v2/agent.rs:3493`（`SessionInfo`）；v1 同构（`v1/agent.rs:2756` / `SessionInfo`）。

### 5.1 `ListSessionsResponse`

```rust
pub struct ListSessionsResponse {
    pub sessions: Vec<SessionInfo>,      // agent SHOULD 按最近活跃排序
    pub next_cursor: Option<SessionListCursor>,  // 不透明游标；空串是合法游标，不是结束
    pub meta: Option<Meta>,              // 扩展保留，客户端 MUST NOT 赋予未识别 key 含义
}
```

- `sessions` 反序列化容错：无效项跳过（`DefaultOnError<VecSkipError<_>>`）。
- v1 同构，只是 `next_cursor: Option<String>`。

### 5.2 `SessionInfo`（一个会话的描述）

| 字段 | 类型 | 说明 |
|---|---|---|
| `session_id` | `SessionId` | 唯一 id（**只对下发它的 agent 有意义**） |
| `cwd` | `AbsolutePath` | 会话工作目录，必须绝对路径 |
| `additional_directories` | `Vec<AbsolutePath>` | 额外工作区根，完整有序列表 |
| `title` | `Option<String>` | 人类可读标题 |
| `updated_at` | `Option<String>` | RFC3339 最近活跃时间 |
| `archived` | `Option<bool>` | **UNSTABLE / feature-gated**（`unstable_session_archive`）；agent 声明 `session.archive` 能力时必须给 |
| `meta` | `Option<Meta>` | 扩展保留 |

**没有 model 字段**——ACP 的会话列表不告诉客户端"这个会话用的哪个模型"。
模型只能在会话建立/恢复后从 config option 的 `currentValue` 得知（见 §2.3）。

### 5.3 与 Zed `ThreadMetadata` 的映射

Zed 导入时把 `SessionInfo` 转成 `ThreadMetadata`：
`session_id` → `session_id`、`cwd`+`additional_directories` → `worktree_paths`、
`title` → `title`、`updated_at` → `updated_at`；
并**自行补充** `thread_id`（本地新生成）、`agent_id`（来自哪个 agent）、
`title_override`（用户改名）、`created_at` / `interacted_at`、`remote_connection`、
`archived: true`。所以 `ThreadMetadata` 是"ACP SessionInfo + Zed 本地字段"，不是协议结构本身。
