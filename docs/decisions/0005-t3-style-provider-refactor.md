# 0005. 是否重构成 T3 Code 那样的 provider 模型（提案）

> 状态：accepted（第 1 步已实现；第 2 步范围已确定，见文末最终决策）
> 日期：2026-11-30
> 关联：[0001](0001-pure-acp-client.md)、[0002](0002-agent-is-session-source-of-truth.md)、
> [`../compare/agent-instance-discovery.md`](../compare/agent-instance-discovery.md)、
> [`../compare/agent-instance-timing.md`](../compare/agent-instance-timing.md)、
> [`../compare/model-selection-timing.md`](../compare/model-selection-timing.md)、
> [`../compare/model-cache-freshness.md`](../compare/model-cache-freshness.md)

## 背景与问题

用户提议："重构成 T3 Code 那样的 agent provider 模型"。需要先拆解这句话——它包含四个
可以独立决策的部分，不能笼统地整体接受或拒绝：

1. **静态预置 slot + `hasDefaultInstance`**（每家 agent 一个专用 driver）；
2. **实例清单完全显式配置**（`settings.json providerInstances`，不 PATH 自动发现）；
3. **逐实例 probe 状态 + 磁盘缓存 + 异步状态推送**（`providerStatuses`/`deltas`）；
4. **模型目录作为 provider 配置级数据**（bundle manifest + probe + TTL 门控刷新），
   使"先选模型再连 agent"成为可能。

## 当时的想法（选项）

1. **整体照搬 T3（1+2+3+4 全做）**
2. **只借鉴 3+4（缓存与模型目录），保留我们的实例发现与 ACP-only 边界**
3. **不重构，维持现状**（模型来自 `session/new`，能力按需 probe）

## 验证：逐部分分析

### 第 1 部分（专用 driver 静态 slot）：与 0001 直接冲突，**不建议**

T3 的静态 slot 是为"每家 agent 写一个专用 driver"服务的（`BUILT_IN_DRIVERS` 静态表、
每家一个 `packages/provider-<name>`）。这恰恰是 [0001](0001-pure-acp-client.md) 明确拒绝的
形态——0001 的核心反例就是 T3 的 OpenCode 专用 provider 走私有 SDK，导致 ACP 会话恢复能力
消失（详见 `../advanced/session-recovery-discoverability.md §1.1`）。

我们目前的实现是正确的：`AgentSource::{Local, Registry}`、所有 agent 走同一个 ACP 路径、
不按名字写分支（`packages/agents/src/lib.rs:1-8`）。

### 第 2 部分（去掉 PATH 自动发现）：**不建议**

T3 不扫 PATH 建实例，PATH 只用于已知 slot 的健康探测。而我们的 PATH 发现
（`config.rs:15-23` 的 opencode/glm-acp-agent/... 候选）是**优势**：用户零配置即可用，
且"发现即知道能不能启动"（`resolve()` 本地算出 status）。去掉它等于让用户必须手动
Add 每一个 agent，体验倒退。

### 第 3 部分（逐实例状态缓存 + 异步推送）：**值得借鉴，范围需修正**

> 2026-11-30 修正：初稿只建议"能力缓存"，低估了这部分价值。重新分析如下。

T3 有 `installed`/`version`/`models`/`nativeSessions`/`auth`/`checkedAt` 等逐实例状态，
通过磁盘缓存水合 + 周期 probe + `providerStatuses` 事件异步推。
我们 `AgentDescriptor` 只有 `status`/`status_detail`（本地静态计算），能力靠
`Capabilities` 命令**每次现场 probe**（`server/src/main.rs:293`，无缓存）。

**不需要照搬的部分**：`installed`/`version` 这类"装没装"的状态——
aacode 的 PATH 发现让这本地就能判定（`resolve()` 算 status），
不像 T3 的静态 slot 必须 probe 才知道可执行文件在不在。

**确实有价值的部分**（初稿漏掉的）：

1. **registry agent 的实际可用性预判**：registry agent 不在 PATH，`resolve()` 只能判断
   "索引里有没有、npx/uvx 在不在 PATH"，但"能不能真启动、协议 v1/v2、支持哪些能力"
   要等用户选它 spawn 才知道。T3 的 probe 缓存提前回答这些；aacode 现在每次
   `Capabilities` 都现场 spawn，既浪费又不预判；
2. **按版本失效**：T3 把缓存按 agent version 绑定（`learnedModelOptions.ts:56-127`），
   agent 升级自动失效。只做"能力缓存"而不做版本绑定，会用过期能力；
3. **它是第 4 步的基础设施**：模型目录缓存本身就需要 probe + 版本号 + 异步推送这套骨架。
   把第 3 和第 4 拆成"只做能力缓存、不做状态推送"逻辑上不自洽。

所以修正为：**能力缓存 + 磁盘水合 + 版本号失效 + 异步推送整套骨架都值得借鉴**，
只是推送的状态字段应限于 ACP 相关（能力、模型、协议版本、可用性），
不引入 T3 那套非 ACP 的 provider 私有权属状态。

### 第 4 部分（模型目录缓存）：**这是真正值得做的**

前面讨论已确认：纯 ACP 里模型列表只能来自 `session/new`，所以"先选模型再连 agent"
不可能。T3 靠协议外旁路（静态 manifest + probe 缓存 + 磁盘 learned options）解决了，
这正是"打开 picker 时刷新、版本号门控、TTL"的基础。

若我们想支持"选模型后再初始化 agent"，必须做这一层。但它有明确代价：
- probe 要开临时 session（**只开一个**，在其中用 `setConfigOption` 逐个切换模型读选项，
  不是每个模型开一个 session，`probe.ts:438-465`），仍在 agent 里产生副作用；
- agent 不支持 `session/delete` 时会留下空 session（OpenCode 的情况 T3 也只能放任）；
- 静态 manifest 有版本维护成本。

## 决策（建议）

**不做整体重构。** 按 ADR 0001 的规则，不引入专用 driver / 静态 slot，不去掉 PATH 发现。
**分两步局部借鉴**（修正后，第 1 步范围扩大）：

- **第 1 步（先做）**：probe 状态骨架 —— 把 `probe_capabilities()` 的结果按
  agent spec + version 缓存（TTL + single-flight + 磁盘水合，复用 `agents.rs:116-145`
  的模式），并通过连接的状态流异步推送变化；字段限于 ACP 相关
  （能力、协议版本、可用性、模型），不引入 provider 私有权属状态；
- **第 2 步（需用户确认再做）**：模型目录 —— 静态 manifest + TTL 门控 probe +
  版本号失效，并把模型作为 `ThreadNew` 的输入、session 起来后由 server 应用已选值
  （对应 [model-selection-timing.md](../compare/model-selection-timing.md) 的改动清单）。
  这一步才真正解决"选模型后才初始化"，且依赖第 1 步的骨架。

明确**不做**：
- 专用 driver / 静态 slot（违反 0001）；
- 去掉 PATH 自动发现（体验倒退）；
- T3 那套非 ACP 的 provider 私有权属状态（账号/installed/version 之外的编排元数据）。

### probe 清理 session 的准确性（问题 4 的回答）

T3 的 probe 对**自己刚创建的** `started.sessionId` 发 `session/delete`（`probe.ts:653-657`），
不是按标题/列表猜，所以**不会误删别的会话**。但有边界：

- 只有 agent 声明 `session/delete` 才真发；删失败或 5s 超时就 `Effect.ignore`，
  **会留下空 session**（OpenCode 这类持久化 agent 的情况）；
- 对不声明 delete 又持久化 session 的 agent（DeepSeek `dsh`），T3 用临时目录 +
  `--patch` 把 session 存储重定向，scoped 清理（`probe.ts:499-512`）——
  不污染真实会话，但只对支持该 patch 的 agent 有效。

我们若引入第 2 步，必须同样处理：优先按精确 id 删除，其次用工作目录隔离兜底，
且**在 UI 上不承诺"探测不留痕"**。

## 后果

- 正面：保住 ADR 0001/0002 的架构边界；用最小改动拿到 T3 方案里真正有价值的
  （能力缓存、模型先选）；避免为对齐参照物引入一整套专用 provider 体系。
- 代价：第 2 步不做的话，"先初始化才知道模型列表"的体验问题依然存在；
  做了则要承担 probe 副作用与 manifest 维护成本。
- 触发重新评估的条件：出现"某主流 agent 的核心能力长期不通过 ACP 暴露"且用户强烈要求
  专用集成——此时按 0001 的触发条件新写 ADR，而不是在本 ADR 上开后门。

## 待决策问题

1. 第 1 步（probe 状态骨架：缓存 + 磁盘水合 + 版本失效 + 异步推送）现在做吗？
2. 第 2 步（模型目录 + deferred session）做吗？它的 probe 成本（临时 session、可能留痕）
   与静态 manifest 维护成本是否可接受？
3. 推送状态的字段边界划在哪——只推 ACP 相关（能力/协议版本/模型/可用性），
   还是也包括 registry agent 的实际启动结果？
4. 是否有具体 agent 的专有能力是 ACP 不暴露、必须专用 driver 才能拿到？
   （若有，应按 0001 的触发条件单独评审，而不是整体重构。）

## 附录：第 1 步实现记录（2026-11-30）

第 1 步已落地，未做整体重构：

- `acp_types::AcpConfigurationProbeResult` 保留协议版本与模型目录字段；
  能力以顶层 `initialize_response: Option<AcpInitializeResponse>` 为唯一来源，
  通过 `AcpInitializeResponse` 上的 helper（`load/list/resume/close/delete/fork/providers`）
  从原生响应读取：v1 读顶层 `loadSession` + `sessionCapabilities` 子字段，
  v2 读 `session` baseline + `delete`/`fork` 子能力
  （`packages/acp_types/src/agent_info.rs:213-...`）；
- `packages/apps/server/src/capability_cache.rs`：TTL（10min）+ single-flight +
  磁盘水合 + spec 签名失效（command+args+env）；探测到变化时通过回调广播
  `CapabilitiesResult`。落盘文件在 `{home}/caches/`（可用 `AACODE_CACHES` 覆盖）：
  - `<agent-id>.json`：主缓存，存 `CacheEntry { signature, result: AcpConfigurationProbeResult }`，
    因此 `initialize_response` 原文（ACP 原生类型，协议升级自动跟进）也在此文件；
  - `acp-model-options-<hash>.json`：独立的每模型 options 缓存（`LearnedModelOptions`），
    与模型列表分开失效。**不含** `initialize_response`。
- server `Capabilities` 命令改走缓存（`main.rs:289-...`），不再每次现场 spawn；
- CLI 显示完整能力字段（`remote.rs:234-...`）；
- 单测：签名变化、文件名安全、磁盘水合（`capability_cache.rs::tests`）；
- 端到端实测：fake-agent（`--fork`）返回 `protocol=v2 list=是 resume=是 close=是 fork=是`，
  首次探测广播一次、两次命令直发两次；缓存文件写入正确。

补充（2026-12-01）：我们比 Zed 多的是一个**需求**（能力要缓存到磁盘，需要可序列化表示），
不是"多了一个层"，也不应限定该需求的实现方式。Zed 同样要统一展示 v1/v2 agent，靠
`Rc<dyn AgentConnection>` trait 接口 + 已有统一数据结构解决（`agent_connection_store.rs:27-29`、
`connection.rs:495-503`）；统一展示不是我们特有。Zed 的能力只作为运行时字段存于连接、
无 serde derive，明确注释「A snapshot belongs to the live process, not to a session or a
saved agent configuration」（`connection.rs:210`）。`dyn AgentConnection` 无法 serialize，
满足不了我们的缓存需求；但满足序列化的方式不止当前的可序列化结构一种。
因此当前设计里 `initialize_response` 原文负责保真与协议升级，布尔能力位不再另存一份、
统一由它上面的 helper 读出；可序列化需求由该原生类型的 serde derive 满足。

第 2 步（模型目录 + deferred session）仍未做，需要单独决策。

## 最终决策（2026-11-30，基于 t3code 最新代码 fb918734a0）

用户已拍板三点，第 2 步范围确定：

1. **deferred session 要做**：New Thread 纯客户端 draft（零服务端副作用），首条消息才
   `launchThread → openSession → spawn`；模型作为 `ThreadNew` 输入，
   session 起来后由 server 应用已选值。改 `session_registry` + 协议。
2. **session 隔离**：确认 ACP 标准没有"无痕 session"机制（`_meta` 是 opaque、
   接收方必须忽略未知 key；`_` 方法是无语义的自定义 RPC 通道），
   T3 的 `--patch` 是 dsh CLI 专有配置覆盖层。策略：
   优先精确 `session/delete`（agent 声明时）→ 特定 agent 专有参数 → 独立 cwd 兜底 →
   **UI 不承诺不留痕**（见 `../compare/t3-model-latest-findings.md §7`）。
3. ~~静态 manifest 直接用 t3code 的做法~~ **已修正（2026-11-30）**：
   原判断"manifest 是少数 provider 的离线基线，其余靠 probe"是**错的**。
   实测确认：T3 的 `model-manifest.json` **只用于 3 个专用 driver**
   （`CodexDriver` / `ClaudeDriver` / `AntigravityDriver`，见
   `apps/server/src/provider/Drivers/*Driver.ts` 的 `applyModelCatalog` 调用），
   **`provider-acp-registry`（所有 ACP agent）完全不引用 manifest**
   （`grep modelCatalog|applyModelCatalog packages/provider-acp-registry/src` 零命中）。
   用户本地证据：`~/.t3/userdata/settings.json` 里的 codebuddy 是
   `driver: "acpRegistry"`，其 17 个模型来自
   `~/.t3/caches/acpRegistry_codebuddy_code.json`（ACP probe 缓存），
   这些模型 slug（`hy4std`/`hy4flash`/`deepseek-v4.1-flash`...）在 manifest 里一个都没有。
   **结论**：aacode 全是标准 ACP agent，没有专用 driver，因此**不需要 manifest**；
   模型只来自 ACP `session/new` 的 configOptions + learned options 缓存（2a 已实现）。

借鉴组合（按价值排序，来自 `../compare/t3-model-latest-findings.md §6`）：
manifest 变化才刷新 + 单 session 内切模型分批发现 + 按 agent version 缓存 learned options
只填缺口 + 后台 probe 遇前台启动让位 + 精确删除/恢复原模型 + deferred session。

**下一个动作**：开始实施第 2 步，分小阶段提交，每阶段保持核心链路可编译。

## 实施记录（2026-11-30，第 2 步已完成）

| 阶段 | 提交 | 内容 |
|---|---|---|
| 2a | `61262ac` | `AcpConfigurationProbeResult.models`；v1/v2 probe 读 session/new 的 model configOptions（v2 还会 delete/close 探测 session）；端到端验证 glm 读到 4 个模型 |
| 2b | `f279301`（**已撤销**） | 曾复用 t3code manifest 做兜底——错误：manifest 只用于专用 driver，不用于 ACP agent；见下方撤销记录 |
| 2c | `7ede619` | deferred session：New Thread 创建 PendingSession（不 spawn），首条消息经 `handle()` 提升为 Live；`ThreadNew.model` 传入，session/new 后应用 |
| 2d | `263d0d4` | CLI `/new <agent> <project> [model]`；acp_ui 模型菜单从 capabilities 读（替换硬编码 3 项）；desktop 在 Agents 事件后请求 capabilities 并更新面板 |

核心链路（desktop/server/cli/acp_ui/acp_types/acp_runtime）全部编译通过；
acp_types 6 + acp_runtime 2 + acp_ui 3 + server 13 个测试通过。

**已知限制 / 后续**：
- probe 仍可能留痕（agent 不声明 `session/delete` 时）——UI 不承诺不留痕（见 ADR 决策 2）；
- desktop 模型菜单选中后只更新显示，尚未发 `ConfigOptionSelect` 给 server 切模型
  （当前模型通过 `ThreadNew` 在建会话时应用）；
- manifest 只覆盖 codex/claude/antigravity 三家（T3 原样），其余靠 probe。

### 2b 撤销记录（2026-11-30，同日）

用户质疑"manifest 只用于 3 个专用 provider"，查证后确认成立（见上面最终决策 3 的修正）：
- T3 的 manifest 应用函数只被 `CodexDriver` / `ClaudeDriver` / `AntigravityDriver` 调用；
  `provider-acp-registry` 零引用；
- 用户本地 codebuddy（`driver: acpRegistry`）的 17 个模型来自 ACP probe 缓存，
  manifest 里既无 codebuddy 也无这些模型 slug。

因此 **2b 的 manifest 兜底是错的**：把专用 CLI 的模型 slug 猜测成 ACP agent 会接受的 ID，
违反 ADR 0001（不特判 agent、模型必须来自 agent 自己的声明）。
已移除 `model_catalog.rs` / `assets/model-manifest.json` / reqwest 依赖 / server 中的兜底逻辑。
模型列表的唯一来源仍是 2a 的 ACP probe（session/new configOptions + learned options 缓存）。
