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
- `probe.ts:391-392` `AcpRegistryModelDiscovery`：agent 只上报当前模型的选项，
  所以探测**为每个候选模型开一个 session** 读它的选项；
- `probe.ts:642-657`：probe 用 `runtime.start()` 起临时 session，finalizer 里
  `session/delete` 删掉它（注释："Agents that persist sessions (OpenCode) would otherwise
  keep one empty session per probe"）。

即**添加/检查 provider 时就已知模型列表**，与用户当前会话无关。

### 1.2 建 thread 不启动 agent；首条 prompt 才启动

- `apps/server/src/orchestration-v2/ProviderTurnStartService.ts:1652`：
  `session.ensureThread({ modelSelection: run.modelSelection, ... })` 在 **Turn Start** 调用——
  即用户发首条消息时才 `session.create` / 连 agent；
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

## 3. 对照表

| 维度 | T3 Code | aacode |
|---|---|---|
| 模型列表数据源 | provider 配置阶段 probe 缓存 | 当前 session 的 `session/new` 响应 |
| 模型何时可选 | 建 thread 前（缓存已就绪） | `SessionNew` 初始化之后 |
| agent 何时启动 | 首条 prompt（`ensureThread`） | `SessionNew` 立即 spawn |
| 模型是否 thread 级固定 | 是（换模型要开新 thread） | 否（随时 `set_config_option`） |
| 探测成本 | 重（每个模型开一个 session，分批） | 无独立探测（随会话初始化顺带拿到） |
| 空 session 清理 | probe 后 `session/delete`（若 agent 支持） | 不适用 |

## 4. 若要对齐 T3 Code，我们需要什么

1. **provider 级模型探测缓存**：扩展已有的 `acp_client::probe_capabilities()`
   （`packages/acp_client/src/agent_info.rs:80`，目前只 initialize 读能力），
   增加"读模型列表"——起一个临时 session 读 configOptions，再删掉（若 agent 声明 delete）；
2. **server 缓存模型列表**：按 agent spec 存，随 `Agents` / `AgentAdded` 一起下发；
3. **模型作为 New Thread 的输入**：`SessionNew { agent, project_id, model? }`，
   spawn 时把选中的模型传给 `session/new` 的 config option（或建好后立即 set）；
4. **（可选）延迟 spawn**：New Thread 只登记元数据、首条 prompt 才 spawn——
   但这对**新建会话**要小心：`session/new` 本身是 agent 创建会话上下文的动作，
   不像导入会话那样只记指针（见 ADR 0002）。把模型选择作为 `session/create` 的前置输入，
   就需要第 1–3 步的缓存先就位。

代价：probe 很重（T3 上百模型逐个开 session），且要处理"agent 不支持 delete 时留下空 session"
（OpenCode 这种情况 T3 也只能放任）。对我们当前规模（本地 PC、agent 数少），
是否值得引入这层缓存，是一个待决策的取舍——应写 ADR，而不是顺手改。

## 5. 相关

- [../decisions/0002-agent-is-session-source-of-truth.md](../decisions/0002-agent-is-session-source-of-truth.md)
- [../plan/remote-minimal-design.md](../plan/remote-minimal-design.md)（ACP config options 数据链路）
- [../plan/frontend-backend-status.md](../plan/frontend-backend-status.md)（前端模型 UI 仍硬编码 3 项）
- T3 Code 路径（参照）：
  `packages/provider-acp-registry/src/server/probe.ts`、`driver.ts`、
  `apps/server/src/orchestration-v2/ProviderTurnStartService.ts`、
  `apps/web/src/components/ChatView.logic.ts`
