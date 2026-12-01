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
| 传输协议 | WebSocket + Effect RPC（`Rpc.make` 定义方法 + 运行时） | wire 类型在 `aacode_contracts`（serde tagged enum），**运行时在 `aacode_rpc`**（Hub/EventLog/ClientRpc） | **不同实现，语义对齐** |
| 订阅命名 | `subscribeShell` / `subscribeThread` / `subscribeServerConfig` | 同名（snake_case wire） | 对齐 |
| 快照基准 | 每连接第一条必是 Snapshot，无版本号 | 同样约定（无序号、先 Snapshot） | 对齐 |
| 增量游标 | 客户端持有 `afterSequence`，server 可重放 | 客户端持有 `after_sequence`，可重放 | 对齐 |
| ServerConfig 内容 | `providers` + `settings`（含 `defaultModelSelection`） + issues | 只有 `agents: Vec<AgentDescriptor>` | **缺 settings / 默认模型** |
| 默认模型 | `defaultModelSelection: ModelSelection \| null`，server settings 下发 | 无 | **缺** |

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
  - `aacode_contracts`（`packages/contracts`）：wire 类型（`ClientRequest` / `ServerFrame` /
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
- `ServerConfig`（:287）目前只有 `agents: Vec<AgentDescriptor>`。

### 1.3 明确的不同做法（不强行照搬 t3code）

1. **RPC 框架不同**：t3code 用 Effect RPC。注意 **Schema 校验本身与我们的 serde derive 差不多**
   （都是 wire 类型的声明 + 运行时校验，Effect Schema 的 `optionalKey`/`withDecodingDefault`
   对应 serde 的 `Option`/`#[serde(default)]`）；真正的差别是 `Rpc.make` 把方法名、
   payload、成功/错误类型、是否流绑成声明式 RPC 方法，由框架生成路由，
   而我们是 `ClientMethod` tagged enum + 手写 match 分发。
   aacode 是 `aacode_contracts`（serde wire 类型）+ `aacode_rpc`（Hub/EventLog/ClientRpc 运行时）
   的分层，与 Zed `proto` + `rpc` 同构。**保留现状**：引入默认模型不需要换 RPC 框架，
   只需在 `ServerConfig` / `ServerConfigItem` 加字段/变体（运行时已有
   `Hub::publish_server_config` 支持下发）。

   已补的两块（对齐 `Rpc.make` 的「方法 → payload / 成功 / 错误类型」声明）：
   `aacode_rpc::method` 的 `Method` trait 把**方法 → 请求 / 应答类型**绑在编译期
   （`type Request` + `encode`、`type Response` + `decode`；
   `RemoteConnection::call::<M>(request)` 直接拿载荷，形状不符归 `RequestError::Malformed`），
   已覆盖全部方法（无载荷方法 `Request = ()`，Ack 型 `Response = ()`）；请求载荷是独立结构，
   wire 改成相邻标记（`method` + `payload`，协议 v5）。错误侧由 `ResponseError`
   （`unauthenticated` / `not_found` / `unsupported` / `rejected` / `title_rolled_back` /
   `internal`）取代原来的裸 `message: String`。`ws.rs` 的分发仍是手写 match
   （已定案：不做宏生成 dispatch），只是匹配形状变成 `ClientMethod::X(XRequest { .. })`。
2. **客户端能力开关不同**：t3code 的 subscribeServerConfig payload 有一组 opt-in
   开关（兼容老客户端）。aacode 是开发版、无存量用户（AGENTS.md 明确不做向后兼容），
   **不加这组开关**；新增字段直接进 Snapshot。
3. **配置流事件粒度**：t3code 有多种 `ServerConfigStreamEvent`（providerStatuses /
   workspaceSnapshots / settingsUpdated 等）；aacode 目前只有 `AgentProviderStatuses`。
   默认模型属于"用户设置"，可**复用 Snapshot 全量下发**；若将来要支持运行时修改设置，
   加一个**通用的 `SettingsUpdated { settings }`** 整份覆盖事件（对齐 t3code 的
   `settingsUpdated`，[server.ts:911](/home/aa/repos/ade_ls/learn_ls/t3code/packages/contracts/src/server.ts:911)），
   而不是为默认模型单设一个事件——t3code **没有** `DefaultModelChanged` 这种专用事件，
   也不照搬它的全部事件种类。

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
下发到客户端；客户端解析时再与本地草稿 / sticky / provider 的 isDefault 合并。

---

## 三、aacode 引入方案（与 t3code 逐项对照）

### 3.1 完整对照

| 维度 | t3code | aacode | 差异性质 |
|---|---|---|---|
| 多 agent | provider instance（`driver: acpRegistry` + `agentId`） | agent id（`ConnectionRequest.agent` / `ThreadSummary.agent`） | 只是命名不同 |
| 默认值形状 | 单槽 `ModelSelection{instanceId, model, options?}` | 需要 `{agent, model, options}` | **把 `instanceId` 换名成 `agent`** |
| 每 agent 兜底默认 | provider 模型上的 `model.isDefault` | **不需要额外字段**：ACP `SessionConfigOption.currentValue` 在 `session/new` 后就是 agent 自己的默认 | 实现方式不同，我们零代码 |
| 项目级默认 | `projectDefaultSelection`（项目设置里有字段） | 没有项目设置层（`Project` 只有 id/path/title/repository） | 先不做 |
| sticky / 上次选择 | 客户端记住上次选择 | 已有 per-thread `model` 持久化（thread_store），性质接近 | 用现有字段 |

**真正的差异只有两点**：
1. **命名**：`instanceId` → `agent`。照抄 `instance_id` 会和
   `ConnectionRequest.agent` / `ThreadSummary.agent` 命名脱节。
2. **兜底层实现**：t3code 靠 provider 的 `isDefault` 标记；ACP 没有该标记，
   但 `session/new` 返回的 `currentValue` 本身就是 agent 的默认——**什么都不做就是正确行为**。

### 3.2 通信契约（`packages/contracts/src/lib.rs`）

- `ServerConfig` 加 `default_models: Vec<AgentDefault>`：
  ```rust
  struct AgentDefault { agent: String, model: String, options: Option<Vec<...>> }
  ```
  或复用 `acp_types::ConfigOptionChoice` 表达 choice（模型选择本质是
  `session/set_config_option`）。比 t3code 的单槽更直白，不丢 agent 信息。
- **不照搬 `instanceId` 字段名**——用 `agent`（见差异 1）。
- `ModelSelection`（若需要）放 `aacode_contracts` 而非 `acp_types`：默认模型是
  **设置**，不是 ACP 协议事实；`ConfigOptionChoice` 留 `acp_types` 是因为它投影协议字段。
- 不改 RPC 框架、不加 opt-in 开关（差异见 §1.3）；下发走现成
  `Hub::publish_server_config`。

### 3.3 server 侧

- `packages/settings` 的 `Settings` 有 `proxy` / `language_model_providers` /
  `compaction` / `title_bar` / `agent` / `theme`（[settings.rs:88](/home/aa/repos/ide_ls/aacode/packages/settings/src/lib.rs:88)），
  `agent_provider_instances` 由 `aacode_agents` 读同一份文件，**没有 default model 字段**；
  新增配置 section 存按 agent 的默认；
- 在 `subscribeServerConfig` 的 Snapshot 里下发；若将来支持运行时修改设置，加通用的
  `ServerConfigItem::SettingsUpdated { settings }`（整份设置覆盖，对齐 t3code 的
  `settingsUpdated`；不是为默认模型单设 `DefaultModelChanged`，t3code 没有这种专用事件）。

### 3.4 解析链与时机

```
用户显式选择 → 该线程已存的值（thread_store.model）→ agent 的 currentValue（不干预）
```

- **不引入 sticky 第三层、不引入项目默认**（项目设置层是另一个子系统）；
- **不写 provider isDefault 层**：ACP 无该标记，`session/new` 的 `currentValue`
  就是 agent 默认，不干预即正确（差异 2）；
- 时机：会话建立、拿到 `config_options` 之后才应用（`session/new` 之前无法传模型）；
  默认值作为 thread 持久 `model` 字段的初值，走现有 `apply_wanted_model`
  （[thread_store.rs:612](/home/aa/repos/ide_ls/aacode/packages/apps/server/src/thread_store.rs:612)）。

### 3.5 UI（`acp_ui`）

- 模型按钮旁不做「Default」徽章（ACP option 无默认标记）；在模型菜单里标注
  「默认」项（来自设置里的 default_models）；
- acp_ui 仍只抛消息，不持有业务解析逻辑（见架构分层）。

---

## 四、待办与风险

- 按 agent 的默认模型配置是新 section（`Settings` 没有现成字段）；
- 命名硬约束：`instanceId` → `agent`，与 `ThreadSummary.agent` 保持一致；
- 时序风险见 §3.4——默认模型只能作为 thread 持久 model 字段的初值，
  不要在 `session/new` 前解析；
- 本文只记录事实与方案；实现由后续任务完成。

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

aacode **没有直接对应物**：`ServerConfig` 只有 `agents`，能力探测走
`ClientMethod::Capabilities`（载荷 `CapabilitiesRequest`）+ server 端 `capability_cache.rs`
（TTL 缓存），模型列表来自 `session/new`——没有"按 cwd 隔离 + 客户端 fetch"这套机制。

改进 `aacode_rpc` 时可参考的**模式**（不是照搬事件名）：
- 能力数据按作用域（agent / cwd）隔离，而不是全塞一份 Snapshot；
- on-demand 拉取避免 Snapshot 膨胀（t3code 用 opt-in 开关；我们开发版无兼容负担，
  可直接设计成按需拉取，见 §1.3 差异 2）；
- TTL + `rescannedAt` 式的失效通知。
