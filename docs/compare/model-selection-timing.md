# 模型选择 vs agent 初始化：T3 Code 与 aacode 的时序对照

> 日期：2026-11-30
>
> 问题：能否"Add Project → New Thread → 选模型 → 才开始与 agent 初始化"？
>
> 结论：T3 Code 就是这么做的——因为它把**模型列表缓存在 provider 快照里**
> （配置阶段探测得到），不依赖当前 session 的 `session/new` 响应。
> aacode 目前做不到，因为模型列表来自 `session/new`，必须先初始化才知道有哪些模型。

## 1. T3 Code 的设计

### 1.1 模型列表来源：provider 探测缓存（不是当前 session）

- `packages/provider-acp-registry/src/server/driver.ts:316`：
  `models: modelsFromDiscovery(input.probe?.probe, input.settings.customModels)`——
  provider 快照的 models 来自 **configuration probe** 的结果；
- `driver.ts:350-352`：注释 "*session/load may omit models (Kimi returns `{}`); keep the probed list*"
  ——探测到的列表是权威缓存，即使后续 session 不带模型也不清空；
- `probe.ts:258-282` `normalizeAcpRegistryLiveConfiguration`：从 `configOptions` 里的
  model select option 提取模型（`isAcpModelConfigOption`），附 reasoningEffort 元数据；
- `probe.ts:57-58`：大模型目录上百个模型，探测按批次 24 个、每批 30s 超时，
  让 picker 边探测边填充（"batches let the picker fill in as they finish"）；
- `probe.ts:391-395` `AcpRegistryModelDiscovery`：agent 只上报当前模型的选项，
  所以探测**在一个临时 session 里用 `setConfigOption` 逐个切换模型**读选项
  （`:438-465`，batch 24 / 30s 超时 / `attempted` 去重 / 单个失败忽略），
  不是每个模型各开一个 session；结束后 `Effect.ensuring` 恢复原模型
  （`:470-482`，防止把 probe 选的模型存成用户默认）；
- `probe.ts:642-657`：probe 用 `runtime.start()` 起临时 session，finalizer 里
  `session/delete` 删掉它（注释："Agents that persist sessions (OpenCode) would otherwise
  keep one empty session per probe"）。

模型目录其实有**三个层次**，全是 provider 配置级、与当前 thread 无关：

1. **bundle manifest**：`apps/server/src/provider/model-manifest.json` 打包的静态目录，
   "enables offline startup while remote fetches update metadata between releases"
   （`docs/internals/03_providers.md:75-82`）；`ModelCatalog`（`provider-core/src/server/ModelCatalog.ts:29-38`）
   把它转成 `ServerProvider.models` 注入快照（如 `CodexDriver.ts:275-287`）；
2. **后台 probe 学到的 catalog**（上面那段，ACP Registry 适用）；
3. **磁盘缓存的 per-model options**：`learnedModelOptions.ts:56-127`，按 agent version 绑定，
   agent 版本变化即失效，用于初始化前展示 option 元数据。关键：`:56-58` 注释
   "Live sessions replace an entry; discovery only fills models nothing has reported yet"
   ——**真实会话中学到的会覆盖缓存，discovery 只填缺口**，所以不需要每次全量 probe。

即**添加/检查 provider 时就已知模型列表**，与用户当前会话无关。

### 1.2 建 thread 不启动 agent；首条 prompt 才启动

- **"New Thread" 是纯客户端本地 draft，零 RPC**：
  `apps/web/src/hooks/useHandleNewThread.ts:444-472` 只写本地 store + 导航到
  `/draft/$draftId`，连项目配置都异步读（注释 `:263-265`："The draft opens without waiting
  on t3.json: a cold read takes seconds on a loaded host"）。threadId 客户端预分配，
  draft 阶段显示的就是最终 id。
- `apps/web/src/components/chat/useComposerProviderModel.ts:55-87`：模型列表读
  `providerStatuses[].models`（服务端配置连接同步来的快照），**不读 session configOptions**；
  `ProviderModelPicker.tsx:139-146` 打开 picker 才触发 `modelCatalogOnly` 刷新（刷新远端
  manifest 元数据，不是连 agent）。
- `apps/web/src/components/chat/useComposerSend.ts:1535-1601`：发首条消息时，
  `startThreadTurn` 的 bootstrap 带 `createThread: { modelSelection, ... }`；
  `client-runtime/src/operations/commands.ts:828-846` 才发 RPC `launchThread`。
- `apps/server/src/orchestration-v2/ThreadLaunchService.ts:100-130`：`modelSelection` 是
  `ThreadLaunchInput` 必填字段；`:1526-1551` 首条消息随 `thread.create` 一起提交。
- `apps/server/src/orchestration-v2/ProviderTurnStartService.ts:1058-1089`：
  `providerSessions.open({ modelSelection: run.modelSelection, ... })`，注释
  ":1058 Opening a session does not prompt the provider"——开 session 与发 prompt 分离；
  `ProviderSessionManager.ts:3311` `adapter.openSession(...)` 此时才真正 spawn agent。
- `packages/provider-acp/src/server/AcpSessionRuntime.ts:2497-2503` 发 `session/new`，
  `:2530` 从响应初始化 configOptions；`provider-acp/src/server/adapter.ts:8382-8438`
  `configureSession` 在 session 已开后校验并 `setConfigOption` / `setSessionModel`——
  即 **`session/new` 在前、`set_config_option` 在后，但"选模型"的决定在更早的 draft 阶段，
  这里只是应用已选值**。已存在 session 时运行时改模型走 `Orchestrator.ts:5694-5731`
  的 outbox effect（无 session 时只持久化、等 session 起来再应用）。
- `packages/contracts/src/modelSelection.ts:9-24`：`ModelSelection { instanceId, model }`
  是 thread 创建时的输入；`applicationEvent.ts:41` `defaultModelSelection` 是环境级默认；
- `apps/web/src/components/ChatView.logic.ts:1367` 禁用文案：
  "*Start a new thread to use this model.*"——模型是 **thread 级属性**，
  已开始的 thread 不能换模型，换模型要开新 thread。

### 1.3 用户视角时序

```
配置 provider（后台 probe 缓存模型列表）
  → Add Project（本地/环境实体）
  → New Thread（选模型，列表来自缓存；此时无 agent 进程）
  → 发首条 prompt → ensureThread(modelSelection) → session.create → agent 初始化
  → 流式输出
```

这与你设想的"Add Project → New Thread → 选模型 → 才初始化 agent"完全一致。

## 2. aacode 当前时序

```
Add Project（server 元数据，不碰 agent）
  → New Thread (SessionNew) → 立即 spawn agent（session_registry.rs:98-117 create→spawn）
      → initialize + session/new → 响应带 configOptions
      → server 广播 SessionConfigOptions（session_loop.rs:383-396 → session_registry.rs:306-315）
  → 客户端这时才知道模型列表（desktop connection.rs:209-214）
  → 用户选模型 → ConfigOptionSelect → session/set_config_option
  → 发 prompt → session/prompt
```

关键代码：

- `packages/apps/server/src/session_registry.rs:98-117` `create()` 直接 `spawn()`；
- `packages/acp_client/src/session_loop.rs:383-396` 模型列表来自 setup 响应的 config_options；
- `docs/plan/remote-minimal-design.md:303-313` 明确"模型不是独立协议概念，是
  `SessionConfigOption` 里 `category:"model"` 的 select"。

**所以"选模型后才初始化"在我们这里逻辑上不成立**：模型列表是初始化的产物。

### 标准 ACP 层面的硬约束

`InitializeResponse` 只有 `{ protocolVersion, info, capabilities?, authMethods?, _meta? }`
（`packages/effect-acp/src/_generated/schema.gen.ts:7422-7462`）——**没有 models 字段**。
模型列表只能来自 `session/new` 的 config option 或后续 `config_option_update`
（`adapter.ts:520-523` 注释：agent 在 `session/new` 返回后才 advertise model option，
Kiro 甚至放在 `config_option_update` 里）。

所以**纯 ACP 里"初始化前选模型"不可能**。T3 Code 的解决办法不是协议内取巧，
而是**协议外旁路**：把模型目录变成 provider 配置级数据（manifest + probe + 磁盘缓存），
与 session 生命周期解耦。

## 3. 对照表

| 维度 | T3 Code | aacode |
|---|---|---|
| 模型列表数据源 | provider 配置级：bundle manifest + probe 缓存 + 磁盘 learned options | `session/new` 响应 |
| New Thread 做什么 | 纯客户端 draft、零 RPC、threadId 预分配 | 发 `SessionNew` → 立即 spawn agent |
| 模型何时可选 | 首条消息前（draft 阶段，快照已就绪） | `SessionNew` 初始化**后** |
| agent 何时启动 | 首条消息（`launchThread` → outbox → `openSession`） | `SessionNew` 立即 spawn |
| `set_config_option` | session 开后**应用 draft 已选值** | 用户选完后单独发 |
| 模型能否中途改 | 已开始 thread 不能改（"Start a new thread to use this model"） | 能（随时 `set_config_option`） |
| 探测成本 | 中（一个临时 session 内逐模型切换，batch/超时/去重，结束恢复原模型） | 无独立探测（随会话初始化顺带拿到） |
| 离线模型列表 | 有（bundle manifest） | 无 |

## 4. 若要对齐 T3 Code，我们需要什么

1. **provider 级模型目录（配置级数据）**：
   - 静态 manifest（可离线、随版本发布）作为基线；
   - 扩展已有的 `acp_client::probe_capabilities()`
     （`packages/acp_client/src/agent_info.rs:80`，目前只 initialize 读能力）
     增加"读模型列表"——起临时 session 读 configOptions，再 `session/delete`
     （若 agent 声明 delete）；结果按 agent version 缓存到磁盘；
   - explicit refresh 更新远端 manifest；
2. **server 缓存模型列表并下发**：随 `Agents` / `AgentAdded` 一起发给客户端；
3. **模型作为 New Thread 的输入**：`SessionNew { agent, project_id, model? }`，
   客户端从快照里选；session 起来后由 server **应用已选值**
   （`session/new` → 校验 → `set_config_option`），不是让用户事后再点；
4. **deferred session（draft）**：New Thread 只做客户端本地 draft（预分配 id）、
   首条 prompt 才发 `launchThread` → spawn → 开 session → 发 prompt。
   注意与 **ADR 0002 的导入惰性登记**区别：导入本来就没有 `session/new` 步骤（只记指针），
   新建会话的 `session/new` 是 agent 创建上下文的动作，只是在 T3 模型下被推迟到首条消息。

代价：probe 很重（T3 上百模型逐个开 session），且要处理"agent 不支持 delete 时留下空 session"
（OpenCode 这种情况 T3 也只能放任）；静态 manifest 还引入版本维护成本。
对我们当前规模（本地 PC、agent 数少），是否值得引入这层缓存，是一个待决策的取舍——
应写 ADR，而不是顺手改。

## 5. 相关

- [../decisions/0002-agent-is-session-source-of-truth.md](../decisions/0002-agent-is-session-source-of-truth.md)
- [../plan/remote-minimal-design.md](../plan/remote-minimal-design.md)（ACP config options 数据链路）
- [../plan/frontend-backend-status.md](../plan/frontend-backend-status.md)（前端模型 UI 仍硬编码 3 项）
- T3 Code 路径（参照）：
  `packages/provider-acp-registry/src/server/probe.ts`、`driver.ts`、
  `apps/server/src/orchestration-v2/ProviderTurnStartService.ts`、
  `apps/web/src/components/ChatView.logic.ts`
