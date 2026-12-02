# 0008. 草稿线程纯客户端化，删除时机借鉴 Zed

> 状态：accepted
> 日期：2026-12-01
> 关联：[`0001-pure-acp-client.md`](0001-pure-acp-client.md)、
> [`0005-t3-style-provider-refactor.md`](0005-t3-style-provider-refactor.md)、
> [`../compare/new-thread-creation-t3-vs-zed.md`](../compare/new-thread-creation-t3-vs-zed.md)
>
> 核实订正（2026-12-02）：正文保留决策当时的背景描述。此后
> `agent-connection-refactor` P3 已删除 `ThreadSlot` / `PendingThread` / `Live` 状态机
> （[`agent-connection-refactor.md:55,324`](../plan/agent-connection-refactor.md)）；
> 当前 `ThreadStore::create()` 只写 `ThreadMetadata`，会话在首次交互
> （`handle()` → `open()`）时才打开。下文凡写 `ThreadSlot::Pending` 之处均为**当时事实**，
> 受影响的实现约束与影响清单已按当前代码更新。
>
> 落地进度（2026-12-02）：桌面端先做了**阶段 1**——打开项目即进入该项目的草稿 UI
> （无会话时），首条消息才发 `ThreadNew`；草稿阶段零 RPC，侧栏不出草稿行。
> 决策正文的「客户端预分配 thread id + 草稿 store + retained LRU」仍未实现。

## 背景与问题

（当时，2026-12-01）点 New Thread 会走 `ClientMessage::ThreadNew`，server 插入
`ThreadSlot::Pending`（`thread_store.rs:106-129`），thread id 由 server 分配并广播。
也就是说，**连一个还没输入任何内容的空草稿都在服务端占一条会话记录**，这与 0005 定下的
deferred session 方向只走了一半：副作用推迟到了首条消息，但占位状态仍在服务端。

两个问题：

1. 服务端保存草稿状态意味着重连、多客户端、跨设备时都要处理「未出生会话」的同步/冲突，
   而它本质上只是用户本地 UI 的一段输入；
2. Zed 对「什么时候丢弃草稿」有一套经过打磨的 UI 规则（空草稿复用、有内容草稿 park、
   LRU 上限、首条消息后身份消失等），aacode 没有对应机制，空壳 thread 越积越多。

引用的既有事实（已核实，见关联调研文档，不再复验）：

- Zed 删除时机：①主动删侧栏 draft 只删元数据；②开新 thread 时旧 draft 有内容则 park 到
  `retained_threads`，空 draft 且 agent 变了则删元数据重建，同 agent 且用户正看 parked draft
  则只聚焦不新建；③LRU 淘汰 retained 是事件驱动（view idle / 插入移除 / 设置变更），条件
  `supports_load_session && is_idle_for_retention`，按 `updated_at` 保留最近 5 个；④首条消息
  `push_entry` 后 `is_draft` 立刻为 false；⑤编辑器清空 → `try_make_empty_draft_ephemeral`；
  ⑥无定时孤儿 GC；⑦`ensure_draft`/`activate_draft` 空草稿复用。证据：
  `learn_ls/zed/crates/agent_ui/src/agent_panel.rs:3411-3457,1918-1932,4380-4420,3240-3350,3131-3167`，
  `acp_thread.rs:4319,5828-5877`。
- T3 纯客户端状态：`draftId` 与预分配 `threadId` 都是 `randomUUID`，草稿存 zustand persist
  的 localStorage，首条消息用预分配 id，发送失败 `restoreFailedDraftThread` 把
  `promotedTo` 置回 null。证据：`learn_ls/t3code`。
- aacode 当时现状：`ThreadNew → ThreadSlot::Pending → (首条 Prompt) handle() 升 Live`
  （`thread_store.rs:39-42,106-129,196-216`、`ws.rs:481-511`）。该状态机现已删除，
  当前实现见文首订正。

## 当时的想法（选项）

### 选项 A：维持服务端 Pending，给 Pending 加 LRU / park 等删除规则

- 服务端是会话真相源，规则实现一处，多客户端天然共享；
- 但草稿输入内容也要同步、要处理并发编辑与重连，复杂度高；
- 与 0001「只做 ACP 客户端」一致，但和 T3 已验证的「草稿是客户端状态」路线相悖。

### 选项 B：草稿纯客户端 + Zed 删除时机（本决策）

- 草稿阶段零 RPC、零服务端记录；删除/回收规则照搬 Zed 的 UI 层语义；
- 代价是服务端要接受「客户端带来的 thread id」，并放弃 `ThreadNew` 这条建会话路径。

### 选项 C：草稿纯客户端 + 自发定时 GC

- 简单但引入定时器、孤儿扫描和时钟判断，Zed 源码明确没有这套机制；
- 与「事件驱动、上限 5」的已验证行为不一致，不采用。

## 验证

- 对照调研 `../compare/new-thread-creation-t3-vs-zed.md` 已逐条核对 Zed/T3/aacode 三方事实；
- 一个关键澄清：Zed 的 `is_draft_thread()` = `entries().is_empty()`，即**已经有 ACP session、
  只是没发过 prompt**；T3/aacode 的草稿是**没有 agent、没有 session 的客户端占位**。
  同名不同物，移植的只能是 UI 生命周期规则，不是 session 生命周期规则；
- 一个实现约束（**已被后续重构推翻**）：当时 `ThreadSlot::Pending` 同时服务于「导入后的
  惰性会话」（`thread_store.rs:153-193`，带 `resume_id`/`imported_key`），所以要保留该变体。
  `agent-connection-refactor` P3 之后 `ThreadSlot` 整体删除，导入改为 `imported` 映射 +
  元数据（`thread_store.rs:509` 起），本约束不再存在。

## 决策

**草稿线程（DraftThread）是纯客户端状态；服务端不再为它建记录、分配 id 或广播。
草稿的删除/回收时机采用 Zed 的 UI 层规则。首条消息携带客户端预分配的 thread id，
server 当场 create + spawn。**

术语：统一用「草稿线程 / DraftThread」，**不再用 Pending 指代草稿**；
`Pending` 现在只用于 UI 状态（如权限请求未决），与服务端槽位无关。

规则 / 不变量：

1. 草稿阶段只在客户端存在：`draftId` 与预分配 `threadId` 均由客户端生成（UUID）；
   不调用 `ThreadNew`，不发任何 RPC，不出现在 `ThreadListed` 的服务端列表里；
2. 侧栏展示的是「服务端会话列表 + 客户端草稿列表」的合并视图，草稿项带本地标记；
3. 首个 prompt 携带预分配 `threadId`；server 收到后**当场** create + spawn，
   不再有 `Pending → Live` 的两阶段提升（对齐 T3）；
4. 发送失败时客户端回滚草稿的 `promotedTo`，thread id 不变，用户可重发（对齐 T3
   `restoreFailedDraftThread`）；
5. 首条消息成功进入记录后，草稿身份立即消失（对应 Zed `push_entry` 后 `is_draft = false`），
   该 thread 由服务端会话列表接管；
6. 删除时机（全部取自 Zed UI 层）：
   - 主动删除侧栏草稿：只删客户端元数据，无 RPC；
   - 开新 thread：空草稿直接复用；有内容草稿 park 到 retained 列表；agent 变化的空草稿丢弃；
     同 agent 且用户正在看 parked 草稿时只聚焦、不新建；
   - retained 采用事件驱动 LRU（view idle / 插入移除 / 设置变更时触发），条件
     `initialize_response.load() && is_idle_for_retention`（对应 Zed 的
     `supports_load_session && is_idle_for_retention`；注意 aacode 需先补齐这两个前置能力，
     见「前置能力补齐」一节），按 `updated_at` 保留最近 5 个；
     不做定时孤儿 GC；
   - 编辑器内容清空时，空草稿标记为 ephemeral（不进 retained、不持久化），这是 Zed
     `try_make_empty_draft_ephemeral` 的对应行为；
   - 每一项 Zed 规则的映射见下表。

| Zed 规则 | aacode 对应行为 |
|---|---|
| ① `remove_thread_internal` 只删元数据 | 客户端从 draft store 移除，无 RPC |
| ② `activate_new_thread` 的 park/复用/聚焦 | 客户端 New Thread 决策树（空复用、有内容 park、切 agent 丢弃、同 agent 聚焦） |
| ③ `cleanup_retained_threads` LRU 5 | 客户端 retained 列表事件驱动淘汰，保留最近 5 个；条件为 `initialize_response.load() && is_idle_for_retention`（需先补齐能力位与 idle 判定） |
| ④ `push_entry` → `is_draft = false` | 首条 prompt 成功后移除 draft 记录 |
| ⑤ `try_make_empty_draft_ephemeral` | 输入清空 → ephemeral 草稿 |
| ⑥ 无定时 GC | 同样不设定时器 |
| ⑦ `ensure_draft`/`activate_draft` 空草稿复用 | New Thread 先找可复用的空草稿 |

## 与 Zed 的偏差说明

Zed 的草稿本来就已经有 ACP session，因此它必须区分两种「删除」：

- **UI 层丢弃**：从 `retained_threads` / `ThreadMetadataStore` 移除，只影响本地视图；
- **session 层回收**：v1 的 `observe_release → close_session_and_drain → CloseSessionRequest`
  会真正发 ACP close，v2 明确 `should_close_sessions_on_release() = false`（“disposing a view
  must only detach”），内置 agent 也只有显式 `delete_session` 才回收。

aacode 的草稿**从一开始就没有任何 session / agent 进程 / RPC**，所以整个 session 层都不存在：

- 上述「UI 丢弃」部分全部适用，逐条照搬；
- 「session close / delete / release」部分**不适用**，不实现、不映射、不留空钩子；
- Zed 因为 v2 不发 close 而可能堆积空 session 的代价，在 aacode 天然为零——这是纯客户端
  方案的核心收益。

另一点偏差（重要，且是**必须先补的前置能力**，不能当「不适用」跳过）：Zed 的
`supports_load_session`（`acp_thread/src/connection.rs:128-131`）决定 retained 线程淘汰后能否
恢复，LRU 只淘汰 `supports_load_session() && is_idle_for_retention()` 的 view
（`agent_panel.rs:4418`）。aacode 对应的是 `AcpConfigurationProbeResult.initialize_response` 上的 `load()` helper
（`acp_types/src/agent_info.rs`），v2 语义为 `capabilities.session` 存在即 capable，与 Zed
一致。`is_idle_for_retention` 在 Zed 是纯状态判断（Idle、无 unsettled/recoverable
submissions、无 permission/elicitation，`acp_thread.rs:4733-4748`），aacode 目前只有部分概念
（桌面 ThreadStatus 无 Idle、pending 仅权限请求、无 saved-input），也需补齐。详见下节。

## 前置能力补齐（实施本决策前必须先做）

Zed 的 retained LRU 依赖两个能力位，aacode 不能把「草稿无 session」当成跳过理由——
Zed 的 retained 线程也是已 detach 的 view（session 未必还在活动），它照样要求 `load` 能力
才允许淘汰，因为淘汰意味着「以后还能按 id 恢复」。aacode 要照搬这条语义，必须先补齐：

1. ~~**v2 probe 补 `load` 能力位**~~ **已完成（2026-12-01）**：能力位改为从
   `AcpInitializeResponse::load()` helper 读取，v2 映射为 `initialize.capabilities.session`
   存在即可 load（`agent_servers/src/acp/v2.rs:1526-1528`）；`probe.rs` 不再维护布尔投影。
2. **草稿项/idle 状态字段**：草稿 store 项加 `retained: bool`、`updated_at`、
   `has_saved_input: bool`、`pending_inputs: usize`。`is_idle_for_retention` 的最小形态
   （纯客户端草稿无 agent）：`输入为空 && pending_inputs == 0 && status == Ready`；
   对应 Zed 的 `ThreadStatus::Idle` + 无 unsettled/recoverable submissions + 无 permission/
   elicitation（`acp_thread.rs:4733-4748`）。Zed **没有** idle 时长阈值，不要引入定时器。
3. **活动视图追踪**：客户端 retained store 跟踪当前 view（`Threads.current`
   `desktop/src/threads.rs:40` 已有基础），淘汰时排除 current。
4. **事件驱动入口**：在 view 切换、草稿插入/移除、设置变更时调用 cleanup，按
   `updated_at` 排序保留最近 5 个（Zed 默认 `agent_settings.rs:216`）。

## 对 aacode 代码的影响清单（仅清单，本次不改代码）

### 前置能力（必须先于客户端 LRU 落地）

- `acp_runtime/src/probe.rs:58-64`：v2 probe 补 `summary.load = true`（当 session capability
  存在时），对齐 Zed v2 映射（`acp/v2.rs:1526-1528`）。这是 bug 修复，不依赖本决策。

### contracts（`packages/contracts/src/lib.rs`）

- `ClientMessage::ThreadNew`（:200）：建议**移除**；草稿阶段不再需要 server 建会话。
  若考虑 CLI 远程 `/new` 的兼容路径，至少改为「仅用于显式建会话」并注明草稿不走它。
- `ClientMessage::Prompt`（:219）：结构基本不变（`thread_id` 已有），需明确 `thread_id`
  在首条消息时是客户端预分配的 id；可选增加 `agent` / `project_id` / `model` 字段，
  使 server 能在一条消息里完成 create + spawn（否则 server 无法知道用哪个 agent）。
- `HostMessage::ThreadCreated`（:278）：语义从「响应 New Thread」变为「首条消息后确认新建」，
  仍广播给各客户端；`origin` 用于发起方切换当前会话。
- 注意保留 `ThreadFork` / `ThreadImport` / `ThreadClose` 等既有消息，不受影响。

### server（`packages/apps/server/src/ws.rs`、`thread_store.rs`）

- `ws.rs:481-511`：删除 `ThreadNew` 分支或改为显式建会话入口。
- `ws.rs:512-521` `Prompt` 分支：`handle()` 找不到 id 时，不再静默丢弃；若该 id 是
  首次出现且消息携带足够信息（agent/project/model），改为 `create(...)` + `handle(...)`
  当场 create + spawn，再广播 `ThreadCreated`。
- `thread_store.rs`：
  - ~~新建路径不再插入 `ThreadSlot::Pending`~~：`ThreadSlot` 已整体删除，`create()`
    现在只写 `ThreadMetadata`（`:388-411`），不再有槽位可插；本决策落地时只需让它接受
    **指定 id**（客户端预分配），而不是 `next_id()` 自增（`next_id()` 见 `:379`）；
  - `import()` 的惰性导入不再依赖 Pending 槽位（`imported` 映射 + 元数据，`:509` 起），
    无需保留任何变体；
  - `handle()`（`:544` 起）仍负责按需打开会话（含导入），但不再有「草稿提升」语义；
  - `next_id()` 仅服务 fork / import；需处理客户端 id 与自增 id 的命名空间冲突
    （如统一 UUID 或加前缀）。

### desktop 客户端（`packages/apps/desktop/src/`）

- `threads.rs:149-163` `start_new_thread()`：不再发 `ThreadNew`，改为在客户端草稿 store
  创建 DraftThread（生成 `draftId` + 预分配 `threadId`），并选中它。
- `threads.rs:129-146` `send_prompt_text()`：首条消息使用草稿的预分配 `threadId`，
  并在消息中带上 agent/project/model；成功后把草稿提升为服务端会话。
- `connection.rs:298-309` `ThreadListed` / `:561-564` `ThreadCreated`：列表合并「服务端会话
  + 客户端草稿」，草稿带本地标记；`ThreadCreated` 确认后移除对应草稿。
- `threads.rs` 侧栏重建逻辑：实现 Zed 规则①③④⑤⑦（park / LRU 5 / ephemeral / 复用），
  在 view idle、插入移除、设置变更时触发 retained 淘汰。
- 新增本地草稿 store（建议放在 `threads.rs` 或新 `draft_threads.rs`）：持有
  `draftId`、`threadId`、`agent`、`project_id`、`model`、输入内容、`promotedTo`、
  `updated_at`、retained 标记；用 `aacode_storage` 持久化（桌面 `file.rs`）。

### web 客户端（`packages/apps/web/src/`）

- `app.rs:93,153,221-222` 的单个 `draft: String` 升级为草稿线程 store（多条草稿），
  用 `aacode_storage` 的 IndexedDbStorage 持久化；实现与桌面端相同的 Zed 删除时机。
- `app.rs:376` 处 `ThreadNew` 调用改为客户端建草稿；`app.rs:318-333` `ThreadCreated`
  处理改为「确认后移除草稿并选中服务端会话」。
- 发送失败时回滚草稿的 `promotedTo`（对齐 T3 `restoreFailedDraftThread`），web/desktop 一致。

### CLI（`packages/apps/cli/src/remote.rs:362,396`）

- `/new` 远程路径若保留 `ThreadNew`，需明确它是「显式建会话」而非草稿；否则改为复用
  首条 prompt 的 create+spawn 路径。

## 后果

- 正面：草稿阶段零 RPC、零服务端状态、零空 session；跨设备/重连不再需要处理草稿同步；
  删除行为与 Zed 一致，用户熟悉的 park / 复用 / 聚焦语义可直接迁移。
- 代价：server 接受客户端提供的 thread id，id 分配权从 server 移到客户端；
  `ThreadNew` 路径废弃或语义收窄；客户端需要新增草稿 store 与 retained LRU 逻辑（两端）。
- 触发重新评估的条件：若未来需要在多个设备间同步「未发送的草稿输入」，则纯客户端方案
  不再成立，需新写 ADR 讨论草稿同步，而不是在本 ADR 上直接加 RPC。
