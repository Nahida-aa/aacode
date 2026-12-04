# 通信架构对照与「默认模型」概念引入

> 只记事实与差异，不做取舍。核对日期：2026-12-02。
> 对照源码：t3code（`packages/contracts/src/rpc.ts`、`server.ts`、`settings.ts`、
> `modelSelection.ts`、`apps/mobile/src/lib/modelOptions.ts`）、
> aacode（`packages/contracts/src/lib.rs`、`packages/apps/desktop/src/connection.rs`、
> `packages/settings/src/lib.rs`）。
>
> 问题来源：用户要求在引入「默认模型」前先清楚**通信架构**，并尽量与 t3code 的
> 命名/逻辑一致；不同做法要明确记录。

## 结论速览

| | t3code | aacode（现状） | 是否对齐 |
|---|---|---|---|
| 传输协议 | WebSocket + Effect RPC（`Rpc.make` 定义方法 + 运行时） | wire 类型在 `aacode_contracts`（serde tagged enum），**运行时在 `aacode_rpc`**（`Method` 方法级类型契约 + Hub/EventLog/ClientRpc） | **不同实现，语义对齐** |
| 订阅命名 | `subscribeShell` / `subscribeThread` / `subscribeServerConfig` | 同名（snake_case wire） | 对齐 |
| 快照基准 | 每连接第一条必是 Snapshot，无版本号 | 同样约定（无序号、先 Snapshot） | 对齐 |
| 增量游标 | 客户端持有 `afterSequence`，server 可重放 | 客户端持有 `after_sequence`，可重放 | 对齐 |
| ServerConfig 内容 | `providers` + `settings`（含 `defaultModelSelection`） + issues | `agents: Vec<AgentDescriptor>` + `settings`（含 `default_models`，协议 v6） | 对齐（我们按 agent 隔离） |
| 默认模型 | `defaultModelSelection: ModelSelection \| null`，server settings 下发 | `ServerSettings.default_models: Vec<AgentDefault>`，随 Snapshot 下发（已实现 `6513b7b`） | 对齐（命名 `agent` 代替 `instanceId`） |

---

## 一、通信架构对照

### 1.1 t3code：Effect RPC + 订阅流

- 方法定义在 `packages/contracts/src/rpc.ts`：`WsSubscribeServerConfigRpc`（:2396）、
  `subscribeShell` / `subscribeThread`（:4276-4277）等，用 `Rpc.make(method, { payload, success, error, stream })`。
- `subscribeServerConfig` 的 payload 带一组 **opt-in 能力开关**（`environmentThemes` /
  `usageLimitSources` / `workspaceSnapshotsOnDemand` 等），用于兼容老客户端；
  aacode 没有这组开关（见下文差异）。
- `ServerConfig`（`server.ts:743-812`）包含 `providers`、`settings`、`issues` 等；
  **settings 里有 `defaultModelSelection` / `fallbackModelSelection` / `defaultRuntimeMode`**
  （`settings.ts:1500` 起）。
- 默认模型随 `subscribeServerConfig` 的第一条 Snapshot 下发（无版本号，靠"每连接先快照"）。

### 1.2 aacode：wire 契约 + aacode_rpc 运行时 + StreamItem

- **分层**（对应 t3code 的 contracts + rpc 运行时）：
  - `aacode_contracts`（`packages/contracts`）：wire 类型（`ClientFrame` / `ServerFrame` /
    `ClientMethod` / `StreamItem`），两端共用同一份，不另立第二套。
  - **`aacode_rpc`（`packages/rpc`）**：两端共用的连接层**运行时**——
    `Hub`（服务端流注册表 / 背压 / `publish_server_config`）、
    `EventLog`（可重放的应用事件 `append_shell` / `read_thread_after`）、
    `ClientRpc`（客户端请求号分配 + 等待者）。刻意不带定时器，由 transport 决定超时。
    server 与 `aacode_transport` 依赖它；wire 类型仍来自 contracts。
- `packages/contracts/src/lib.rs` `ClientMethod`（相邻标记 `tag = "method", content = "payload"`，
  v5 起）定义所有客户端方法：`SubscribeShell` / `SubscribeThread` / `SubscribeServerConfig`、
  `Prompt`、`ConfigOptionSet`、`ThreadSetTitle` 等；每个方法的载荷是独立的 `XxxRequest`
  结构（无载荷方法保持 unit 变体），wire 上是
  `{"method":"thread_set_title","payload":{...}}`。
- `StreamItem`（:448，`tag = "stream", content = "item"`）把三类流合在一条 WebSocket 帧上：
  `Shell` / `Thread { thread_id, item }` / `ServerConfig`。
- `ServerConfigItem`（:433）：`Snapshot { config }` + `AgentProviderStatuses { agents }`；
  **约定：每条连接第一项一定是 Snapshot**（:429-431 注释），替代版本号。
- `ServerConfig` 现有 `agents: Vec<AgentDescriptor>` + `settings: ServerSettings`（默认模型，协议 v6，见 §3.2）。

#### 1.2.1 控制帧、流终态与按方法错误（协议 v11）

Effect RPC 的 wire 消息分数据帧与控制帧（`RpcMessage.ts`）：
客户端发 `Request` / `Ack` / `Interrupt` / `Ping` / `Eof`，服务端发
`Chunk` / `Exit` / `Defect` / `Pong` / `ClientProtocolError`。aacode 的对应关系：

| Effect RPC | aacode（v11） | 说明 |
| --- | --- | --- |
| `Request` | `ClientFrame::Request { request_id, method }` | 原 `ClientRequest`，只是从裸结构改成带 `frame` 标记的枚举 |
| `Ack` | `ClientFrame::Ack { stream, through }` | **累计确认**：这条流已收到 `through` 及之前的项 |
| `Interrupt` | `ClientFrame::Interrupt { request_id }` | 取消还在跑的方法调用；**也用于结束订阅**（订阅方法的 `request_id` 就是流 id） |
| `Ping` / `Pong` | `ClientFrame::Ping` / `ServerFrame::Pong` | 心跳；客户端每 5s 发，15s 没有任何帧就断 |
| `Chunk` | `ServerFrame::Stream` | 流项（本项目是持久订阅，不是按请求的流） |
| `Exit`（一元） | `ServerFrame::Response` | 一元应答；中断的终态是 `ResponseError::Interrupted` |
| `Exit`（流式） | `ServerFrame::StreamEnd { request_id, error }` | 流的终态：`error = None` 正常结束，`Some(..)` 失败（含 `Interrupted`） |
| `Eof` | —— | 没实现（TCP/WS 关闭已能表达半关闭，且服务端没有「请求全部发完」的用例） |

「一次请求一个终态」与 Effect RPC 一致：一元方法以 `Response` 结束，订阅以
`StreamEnd` 结束，此后该 `request_id` 不再有任何帧。订阅的终态来源有三处：

- 客户端中断（`Interrupt`）→ `StreamEnd { error: Some(Interrupted) }`；
- 作用域没了（线程关闭 / 删除）→ `Hub::end_scope` 给每个订阅者发 `StreamEnd { error: None }`；
- 同一作用域被新订阅替换（重连后重订阅）→ 旧流先收到 `StreamEnd { error: None }`，
  再让位给新流。

订阅根本立不住（线程不存在）时，server 直接以 `StreamEnd { error: Some(NotFound) }`
结束它，而不是挂一条永远安静的空流；`scope` 让客户端知道该用哪个游标续订。

**慢订阅**（客户端不读 / 读得慢）按 t3code 的语义处理，对齐其
`LiveStreamBudget.ts`：

- 每条流记「已下发但还没确认」的项数与序列化字节（1000 项 / 8MB）。客户端每收下
  16 项发一次累计确认（`Ack { stream, through }`；无序号项也计入批量，只是不推进
  `through`），server 在确认时释放这些项占用的预算。
- 超预算只结束**这一条流**：`StreamEnd { scope, error: Some(StreamBufferFull {
  resume_after }) }`，连接与同一连接上的其它流照常；客户端按 `scope` + 本地游标
  重发订阅（超出事件日志窗口时自动落到 `SnapshotRequired` 全量快照）。这与 t3code
  的 `LiveStreamBufferError("... Resume from the last received sequence.")` 同一语义。
- 写队列（1024 帧）满仍然摘整条连接：那是 socket 写不动了，客户端连「这条流结束了」
  都收不到，只能靠重连自愈。t3code 那边等价于写操作永远 await 不返回。

两处仍与 Effect RPC 不同（都是因为流模型不同，不是漏做）：

1. **确认是累计游标，不是逐 chunk**。Effect 的 `Ack` 只有 `requestId`（每个 chunk
   一次）；aacode 的 `Ack` 带 `through`，一次确认释放「该序号及之前」的全部项。
   对背压等价，而且 `through` 还能兼作重放游标；客户端同样按项数成批发送。
2. **订阅是持久的、按作用域去重**。t3code 每条 RPC 是一次性流；aacode 的壳 / 线程流
   跨请求存活，同一连接对同一作用域只保留一条（重订阅替换，旧流先收 `StreamEnd`），
   断线重连靠 `after_sequence` 续传。

方法级错误也按 `Rpc.make({ error })` 的方式绑在方法上（v11 前是所有方法共用
一个 `ResponseError` 联合）：

- `Method::Error` 声明该方法可能返回的那一组：线程域 `ThreadError`、项目域
  `ProjectError`、通用拒绝 `RejectedError`、只回成功的方法 `Never`。
  server 的 `Handler::handle` 返回 `Result<Self::Response, Self::Error>`，
  `Method::encode_error` 把它翻成同一个扁平 `kind` 的 wire 错误。
- 客户端 `RemoteConnection::call::<M>` 按同一契约解失败：属于方法集合的进
  `CallError::Rejected(M::Error)`，其余（未认证 / 被中断 / 分类漂移）进
  `CallError::Server` / `CallError::Request`。框架级错误**不塞进**方法的错误集合。
- 按领域分组而不是每条方法各开一个枚举：同一领域的方法共用一份，和 server 的
  `domains` 模块一一对应；`from_response_error` 只接受该领域的 `kind`，
  其它分类原样退回。

为了让控制帧真的能被处理，server 把每个已认证方法放到独立任务里跑
（`ws.rs` 的 `in_flight`）：慢方法（连 agent / fork / 导入）不再挡住同一连接上的
心跳、确认与中断。客户端 `incoming` 也改成**有界**（1024），消费方不读时读循环
就停手，不会在客户端无界堆帧。

### 1.3 明确的不同做法（不强行照搬 t3code）

1. **RPC 框架不同**：t3code 用 Effect RPC。注意 **Schema 校验本身与我们的 serde derive 差不多**
   （都是 wire 类型的声明 + 运行时校验，Effect Schema 的 `optionalKey`/`withDecodingDefault`
   对应 serde 的 `Option`/`#[serde(default)]`）。t3code 的 `Rpc.make` 把方法名、
   payload、成功/错误类型、是否流绑成声明式 RPC 方法，由框架生成路由。

   aacode 的分层是 `aacode_contracts`（serde wire 类型）+ `aacode_rpc`
   （Hub/EventLog/ClientRpc 运行时），与 Zed `proto` + `rpc` 同构。
   已补两轮（对齐 `Rpc.make` 的「方法 → payload / 成功 / 错误类型」声明）：
   `aacode_rpc::method` 的 `Method` trait 把**方法 → 请求 / 应答 / 失败类型**绑在编译期
   （`type Request` + `encode`、`type Response` + `decode` / `encode_response`、
   `type Error`（v11 加入）+ `encode_error` / `decode_error`）；
   `RemoteConnection::call::<M>(request)` 直接拿载荷与类型化失败
   （形状不符归 `CallError::Request(RequestError::Malformed)`），
   已覆盖全部方法（无载荷方法 `Request = ()`，Ack 型 `Response = ()`）；请求载荷是独立结构，
   wire 改成相邻标记（`method` + `payload`，协议 v5）。错误侧 wire 仍是扁平 `ResponseError`
   （`unauthenticated` / `not_found` / `unsupported` / `rejected` / `title_rolled_back` /
   `interrupted` / `internal`，另有只出现在流终态的 `stream_buffer_full`），但每个方法只声明并接受自己领域的那一组
   （见 §1.2.1）。server 的分发
   （`packages/apps/server/src/domains/mod.rs`）仍是手写 match（已定案：不做宏生成
   dispatch），但每个分支只有一行 `call::<M>(&ctx, request)`，方法体按领域拆在
   `domains/*`；对 `ClientMethod` 的穷尽 match + `M: Handler: Method` 让「新增方法忘了
   接线」变成编译错误。
2. **客户端能力开关不同**：t3code 的 subscribeServerConfig payload 有一组 opt-in
   开关（兼容老客户端）。aacode 是开发版、无存量用户（AGENTS.md 明确不做向后兼容），
   **不加这组开关**；新增字段直接进 Snapshot。
3. **配置流事件粒度**：t3code 的 `ServerConfigStreamEvent`（`server.ts:955-964`）共 8 种：
   `snapshot` / `keybindingsUpdated` / `providerStatuses` / `providerStatusDeltas` /
   `settingsUpdated` / `environmentThemesUpdated` / `usageLimitSourcesUpdated` /
   `hostPressureUpdated`，每种都带 `version: 1` 的事件信封版本。
   注意 **`workspaceSnapshots` 不是事件种类**：它是 `ServerConfig` 的字段（`server.ts:321`），
   失效靠 `workspaceRescannedAt`（:326）。`settingsUpdated` 的载荷是
   `{ settings: ServerSettings }`（`server.ts:875-877`、`:911-917`），整份覆盖。
   aacode 目前只有 `AgentProviderStatuses`。默认模型属于"用户设置"，已按上面的结论实现：
   `ServerConfig.settings` 随 Snapshot 全量下发，并加一个**通用的
   `ServerConfigItem::SettingsUpdated { settings }`**（整份覆盖，对齐 t3code 的
   `settingsUpdated`），而不是为默认模型单设一个 `DefaultModelChanged`——t3code
   **没有**这种专用事件（已核实全仓无此类型），也不照搬它的全部事件种类。
   当前 aacode 的 settings 只在启动时读一次、没有文件监听，也没有设置写接口，
   所以这一项目前**没有发送方**：先建通道，等设置能运行时修改时复用。

---


## 二、t3code 的「默认模型」概念

> 2026-12-02 修订：上一版把 t3code 说成"单套 provider、单一全局默认"是**错的**。
> t3code 也是多 agent：provider instance 的 `driver` 可以是 `acpRegistry`
> （`model.ts:129`），实例 config 带 `agentId`（`modelOptions.ts:346` 的 `registryAgentId`）。
> 关键在于 `ModelSelection` **自带 `instanceId`**（`modelSelection.ts:9-13`），
> 默认值是"某个 agent 的某个模型"，不跨 agent。

### 2.1 它不是 ACP 协议字段

ACP 的 model config option 只有 `currentValue`（当前选中），没有"默认模型"标记。
t3code 的默认模型是**客户端 settings / project 层**的概念：

- `defaultModelSelection: Schema.NullOr(ModelSelection)`：
  `packages/contracts/src/settings.ts:1500`（全局 settings）、`project.ts:188`（项目级）、
  `orchestrationProject.ts:16`、`applicationEvent.ts:41`。
- `fallbackModelSelection`（settings.ts:1501）：模型不可用时的回退选择。
- `ModelSelection`（`modelSelection.ts:9-13`）：`{ instanceId, model, options? }` ——
  **`instanceId` 就是选中的 agent / provider 实例**，不丢 agent 信息。
- `ModelOption.isDefault`（`apps/mobile/src/lib/modelOptions.ts:54`，从 provider 模型标记的
  `model.isDefault` 读取 :435），UI 显示「Default」徽章（`ThreadSettingsRows.shared.tsx:112`）。

### 2.2 解析优先级（命名与逻辑尽量对齐）

`resolveNewTaskModelSelection`（`modelOptions.ts:296`）：

```
草稿选择 → 项目默认 → sticky → 第一个 isDefault 且可用 → 第一个可用 → null
```

`resolveDefaultableModelSelection`（:282）先过滤不可用 / legacy / 项目禁用的 provider。
`scheduledTaskDefaultModel`（`scheduledTaskDraft.ts:32`）对定时任务做同样的分层解析。

### 2.3 下发路径

`ServerConfig.settings.defaultModelSelection` 随 `subscribeServerConfig` 的 Snapshot
下发到客户端（**服务端持久存储**的配置，客户端只缓存收到的那份）；客户端解析时再与
客户端内存里的草稿、sticky（上次选择）以及 provider 的 isDefault 合并。

注意区分两种存储：`defaultModelSelection` / `defaultModelSelection`（项目级）是**服务端持久存储**
的配置（t3code 客户端与 server 常常同机，但配置归 server 的 settings 文件所有，经 RPC 下发）；
`sticky` / 草稿是**客户端内存态**。`thread.modelSelection` 也是**服务端持久存储**的线程数据
（`OrchestrationV2AppThread.modelSelection`，由 `apps/server/src/` 写入、thread 快照下发），
不是客户端独立持久化的选择。

---

## 三、aacode 引入方案（与 t3code 逐项对照）

### 3.1 完整对照

| 维度 | t3code | aacode | 差异性质 |
|---|---|---|---|
| 多 agent | provider instance（`driver: acpRegistry` + `agentId`） | agent id（`AgentHandleRequest.agent` / `ThreadMetadata.agent`） | 只是命名不同 |
| 默认值形状 | 单槽 `ModelSelection{instanceId, model, options?}` | 需要 `{agent, model, options}` | **把 `instanceId` 换名成 `agent`** |
| 每 agent 兜底默认 | provider 模型上的 `model.isDefault` | **不需要额外字段**：ACP `SessionConfigOption.currentValue` 在 `session/new` 后就是 agent 自己的默认 | 实现方式不同，我们零代码 |
| 项目级默认 | `projectDefaultSelection`（项目设置里有字段） | 没有项目设置层（`Project` 只有 id/path/title/repository） | 先不做 |
| sticky / 上次选择 | 客户端记住上次选择 | 已有 per-thread `model` 持久化（thread_store），性质接近 | 用现有字段 |

**真正的差异只有两点**：
1. **命名**：`instanceId` → `agent`。照抄 `instance_id` 会和
   `AgentHandleRequest.agent` / `ThreadMetadata.agent` 命名脱节。
2. **兜底层实现**：t3code 靠 provider 的 `isDefault` 标记；ACP 没有该标记，
   但 `session/new` 返回的 `currentValue` 本身就是 agent 的默认——**什么都不做就是正确行为**。

### 3.2 通信契约（`packages/contracts/src/lib.rs`）

已实现（协议 v6 默认模型；v8 起加收藏）：

```rust
struct ServerConfig { agents: Vec<AgentDescriptor>, settings: ServerSettings }
struct ServerSettings { default_models: Vec<AgentDefault>, favorites: Vec<FavoriteModel> }
struct AgentDefault { agent: String, model: String, options: Vec<ConfigOptionChoice> }
struct FavoriteModel { agent: String, model: String }
enum ServerConfigItem { Snapshot { config }, AgentProviderStatuses { agents }, SettingsUpdated { settings } }
enum ClientMethod { /* … */ FavoriteModelsSet(FavoriteModelsSetRequest) }
```

- 默认模型挂在 `ServerConfig.settings` 下，而不是 `ServerConfig.default_models`：
  t3code 的载荷也是 `settingsUpdated { settings: ServerSettings }`，一个字段类别
  对应一种事件，以后加设置项不用再改事件种类。
- `options` 复用 `acp_types::ConfigOptionChoice`（模型选择本质是
  `session/set_config_option`），`AgentDefault` / `ServerSettings` 本身放
  `aacode_contracts`：它们是**设置**与 wire 形状，不是 ACP 协议事实。
- **不照搬 `instanceId` 字段名**——用 `agent`（见差异 1），与 `ThreadMetadata.agent` 一致。
- 不改 RPC 框架、不加 opt-in 开关（差异见 §1.3）；下发走现成
  `Hub::publish_server_config`。

### 3.3 server 侧

- 新 section `agent_default_models`（与 `agent_provider_instances` 并列，同一份
  `settings.jsonc`）：数组，每项 `{ "agent": …, "model": …, "options": []? }`；
  同一 agent 重复、agent / model 为空都按配置错误拒绝，不静默挑一条。
- 收藏存在并列的 `agent_favorite_models` section（每项 `{ "agent": …, "model": … }`），
  由 `FavoriteModelsSet` **全量替换**：server 先校验并写回 JSONC（文本补丁，保留注释），
  成功后才更新内存并沿 `SettingsUpdated` 整份广播；写失败就什么都不改。
- 由 `packages/apps/server/src/settings.rs` 在启动时读一次（`packages/settings`
  的 `Settings` 是 LLM 侧配置，server 不依赖它；`agent_provider_instances`
  也是由 `aacode_agents` 直接读同一文件，同一套做法）。
- 在 `subscribeServerConfig` 的 Snapshot 里整份下发；改设置走 `SettingsUpdated`
  （收藏是目前唯一的运行时写接口）。

### 3.4 解析链与时机

```
用户显式选择 → 该线程已存的值（thread_store.model）→ agent 的 currentValue（不干预）
```

- **不引入 sticky 第三层、不引入项目默认**（项目设置层是另一个子系统）；
- **不写 provider isDefault 层**：ACP 无该标记，`session/new` 的 `currentValue`
  就是 agent 默认，不干预即正确（差异 2）；
- 时机：`ThreadNew` 时把默认模型写成线程持久 `model` 字段的初值（显式传了 model
  就不覆盖），会话建立、拿到 `config_options` 之后才由 `apply_wanted_model`
  真正应用（`session/new` 之前无法传模型，
  [thread_store.rs:612](/home/aa/repos/ide_ls/aacode/packages/apps/server/src/thread_store.rs:612)）；
- 客户端投影侧按「`agents` / `settings` 两类变化分开报告」处理：agent 列表变了才
  重新探测能力，设置变了只重算菜单标注；
- 模型选择都是客户端**草稿**（对齐 t3code 把 provider 选择写进 composer draft），
  选中本身不通知 server：
  - 同 agent：随下次发送的 `Prompt.model` 提交，server 在会话循环里先应用 config option
    再发 prompt，保证该回合就用新模型；
  - 跨 agent：发送时客户端发 `ThreadContinue`（协议 v7），server 用父线程历史做 handoff
    新建线程，并把草稿里的模型写入新线程的 `model` 初值；原线程的模型 / 会话 / 条目
    一律不动（见 `docs/plan/agent-switch-handoff.md`）。

### 3.5 UI（`acp_ui`）

- 模型选择器是 t3code 式**两栏 picker**（`aa_ui_iced::model_picker`）：左栏「收藏 +
  每个 agent 一栏」，右栏带搜索的模型列表、行尾星标；有收藏时默认打开收藏分栏，
  有查询串时跨全部分栏过滤、左栏收起（对齐 t3code `ModelPickerContent`）。
- 当前 agent 的模型行标注「默认」（`set_default_model`，数据来自
  `ServerConfig.settings.default_models`）与思考档位；收藏行置顶并显示实心星标
  （`set_favorites`，数据来自 `ServerConfig.settings.favorites`）。
- 星标点击只抛 `Message::ToggleFavorite`：宿主把它换算成 `FavoriteModelsSet` 全量写回，
  星标态以 server 回传的 `SettingsUpdated` 为准（不乐观更新）。
- 模型菜单按 agent 分组：当前 agent 的模型选择记为面板草稿（`pending_model`），
  随发送的 prompt 提交；其它 agent 的项可点，标注「新线程继续」，选择同样只记在
  面板里（`pending_agent`），发送时由宿主取走（`take_pending_agent`）新建线程；
- acp_ui 仍只抛消息，不持有业务解析逻辑（见架构分层）。

---

## 四、待办与风险

- 设置目前只在 server 启动时读一次；默认模型要运行时修改仍需写接口或文件监听，
  并沿已建的 `SettingsUpdated` 通道下发（收藏已有写接口，可照抄同一路径）；
- 命名硬约束：`instanceId` → `agent`，与 `ThreadMetadata.agent` 保持一致；
- 时序风险见 §3.4——默认模型只能作为 thread 持久 model 字段的初值，
  不要在 `session/new` 前解析；
- 默认模型已实现（提交 `6513b7b`，协议 v6）；跨 agent 交接（新线程 + handoff）已实现
  （协议 v7）；模型收藏与两栏选择器已实现（协议 v8）；
  本文记录事实、对照与落地结果。

---

## 五、t3code 的 `workspaceSnapshots` 是什么（aacode_rpc 改进参考）

### 5.1 它是什么

`ServerProviderWorkspaceSnapshot`（`server.ts:139-150`）是 **provider × cwd（工作目录）的能力快照**：

```ts
{
  cwd, checkedAt,
  slashCommands, skills, optionDescriptors,
  models?,              // 可选；缺省表示沿用 provider 的机器级 models
  slashCommandsPending?, modelsPending?
}
```

- 同一个 provider 在**不同项目目录**下可能暴露不同的 slash 命令、skills、模型列表，
  所以按 cwd 缓存；`checkedAt` + TTL 5 分钟（`PROVIDER_WORKSPACE_SNAPSHOT_TTL_MS`，
  `server.ts:151`），过期后 client 重新拉（pending 标记表示"边扫边用，稍后重扫"）。

### 5.2 on-demand 下发（不是每次都全量塞进 config）

- 老 server：`ServerConfig` 里带**所有 cwd 的** `workspaceSnapshots`（可能很大）；
- 新 client/server：`subscribeServerConfig` 的 payload 带 `workspaceSnapshotsOnDemand: true`
  （`rpc.ts:2405`、`session.ts:208`），server 就不在 config 里下发快照，client 按当前 cwd
  通过 `server.refreshProviders` 自己 fetch，最多缓存 32 份
  （`MAX_FETCHED_WORKSPACE_SNAPSHOTS`，`client-runtime/state/server.ts:920`）；
- `workspaceRescannedAt`（`server.ts:326`）：server 在会话启动后重扫了某 cwd 且能力变化时，
  通知 client 把已 fetch 的快照失效重拉。

### 5.3 对 aacode 的对照

aacode **没有直接对应物**：`ServerConfig` 有 `agents` + `settings`（默认模型），
但没有按 cwd 的能力快照；能力探测走
`ClientMethod::Capabilities`（载荷 `CapabilitiesRequest`）+ server 端 `capability_cache.rs`
（TTL 缓存），模型列表来自 `session/new`——没有"按 cwd 隔离 + 客户端 fetch"这套机制。

改进 `aacode_rpc` 时可参考的**模式**（不是照搬事件名）：
- 能力数据按作用域（agent / cwd）隔离，而不是全塞一份 Snapshot；
- on-demand 拉取避免 Snapshot 膨胀（t3code 用 opt-in 开关；我们开发版无兼容负担，
  可直接设计成按需拉取，见 §1.3 差异 2）；
- TTL + `rescannedAt` 式的失效通知。

---

## 六、未连接 server 时：消息编辑器与模型按钮

> 核实日期：2026-12-02。问题：一开始就没连上 server 时，消息编辑器和模型按钮怎么显示？

### 6.1 t3code

**消息编辑器照常显示、草稿仍可编辑**：
- `ThreadDetailScreen.tsx:1968` 的 `<ThreadComposer>` 没有连接状态门槛，
  `connectionState` 只是作为 prop 传入；
- `ThreadComposer.tsx:511` 的 `canSend` 条件是
  `(props.canOperateThread || props.connectionState !== "connected")`
  —— 未连接时即使不能操作线程也允许编辑；
- 发送按钮从 "Send" 变成 **"Queue"**（`composerSendPresentation.ts:30`：
  `deliveryDeferred = connectionState !== "connected"`），消息进队列，重连后投递；
- 文案明确（ThreadComposer.tsx:1173）："You can still edit your draft."

**模型按钮也显示，无模型信息时显示占位**：
- `currentModelSelection = props.selectedThread.modelSelection`（:345）——
  来自 **server 持久存储**的线程数据（`OrchestrationV2AppThread.modelSelection`，
  `apps/server/src/` 写入，thread 快照下发），不是客户端独立持久化的选择；
- `buildModelOptions(serverConfigForCwd(props.serverConfig, ...))`（:624）：
  未连接 → `serverConfig = null` → `config?.providers ?? []` → 选项列表为空；
- `ComposerModelControl.tsx:42` 的 label 优先级：
  `modelOption?.label ?? selection?.model ?? "Choose model"`
  —— 有线程数据就显示 model 字符串；冷启动未收到任何线程数据则显示 **"Choose model"**。

### 6.2 aacode（本次对齐后）

- 消息编辑器：草稿存在 `acp_ui::AgentPanel.draft`（客户端内存态），不依赖 server；
  发送走 `ClientMethod::Prompt`，未连接时会失败——**尚无 Queue/重连补发机制**
  （这是与 t3code 的差异，未在本方案中引入）。
- 模型按钮：**原先** `if !self.models.is_empty()` 才渲染，未连接时直接消失；
  **已改为始终渲染**，`self.model` 初值 `"Select a Model"` 作为占位
  （对齐 t3code 的 "Choose model"），点开菜单显示 "No models reported"。
  当前模型 id 仍是 **server 持久存储**的 `thread_store.model` 经 config options 下发，
  与 t3code 性质一致。
