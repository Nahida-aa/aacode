# 0005. 是否重构成 T3 Code 那样的 provider 模型（提案）

> 状态：proposed（待决策）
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

### 第 3 部分（逐实例状态缓存 + 异步推送）：**有条件借鉴**

T3 有 `installed`/`version`/`models`/`nativeSessions`/`auth`/`checkedAt` 等逐实例状态，
通过磁盘缓存水合 + 周期 probe + `providerStatuses` 事件异步推。
我们 `AgentDescriptor` 只有 `status`/`status_detail`（本地静态计算），能力靠
`Capabilities` 命令**每次现场 probe**（`server/src/main.rs:293`，无缓存）。

值得借鉴的只是"**能力探测结果缓存**"（避免每次 `Capabilities` 都 spawn agent），
不是整套 provider 状态机——后者会引入大量与 ACP 无关的模型。
缓存时要注意：能力随 agent 版本变化，需按 spec + version 做失效（T3 的
`learnedModelOptions.ts:56-127` 就是按 agent version 绑定的）。

### 第 4 部分（模型目录缓存）：**这是真正值得做的**

前面讨论已确认：纯 ACP 里模型列表只能来自 `session/new`，所以"先选模型再连 agent"
不可能。T3 靠协议外旁路（静态 manifest + probe 缓存 + 磁盘 learned options）解决了，
这正是"打开 picker 时刷新、版本号门控、TTL"的基础。

若我们想支持"选模型后再初始化 agent"，必须做这一层。但它有明确代价：
- probe 要开临时 session（T3 为每个模型开一个，`probe.ts:391-392`），重且有副作用；
- agent 不支持 `session/delete` 时会留下空 session（OpenCode 的情况 T3 也只能放任）；
- 静态 manifest 有版本维护成本。

## 决策（建议）

**不做整体重构。** 按 ADR 0001 的规则，不引入专用 driver / 静态 slot，不去掉 PATH 发现。
**分两步局部借鉴**：

- **第 1 步（低风险，先做）**：能力探测缓存 —— 把 `probe_capabilities()` 的结果
  按 agent spec + version 缓存（TTL + single-flight，复用我们已有的模式，见
  `agents.rs:116-145`），避免每次 `Capabilities` 都 spawn agent；
- **第 2 步（需用户确认再做）**：模型目录缓存 —— 静态 manifest + TTL 门控 probe +
  版本号失效，并把模型作为 `SessionNew` 的输入、session 起来后由 server 应用已选值
  （对应 [model-selection-timing.md](../compare/model-selection-timing.md) 的改动清单）。
  这一步才真正解决"选模型后才初始化"，也才需要"打开 picker 时刷新"
  （[model-cache-freshness.md](../compare/model-cache-freshness.md) 的机制）。

明确**不做**：
- 专用 driver / 静态 slot（违反 0001）；
- 去掉 PATH 自动发现（体验倒退）；
- 整套 T3 式 provider 状态机（与 ACP-only 边界无关，收益不明确）。

## 后果

- 正面：保住 ADR 0001/0002 的架构边界；用最小改动拿到 T3 方案里真正有价值的
  （能力缓存、模型先选）；避免为对齐参照物引入一整套专用 provider 体系。
- 代价：第 2 步不做的话，"先初始化才知道模型列表"的体验问题依然存在；
  做了则要承担 probe 副作用与 manifest 维护成本。
- 触发重新评估的条件：出现"某主流 agent 的核心能力长期不通过 ACP 暴露"且用户强烈要求
  专用集成——此时按 0001 的触发条件新写 ADR，而不是在本 ADR 上开后门。

## 待决策问题

1. 第 1 步（能力缓存）现在做吗？
2. 第 2 步（模型目录缓存 + deferred session）做吗？它的 probe 成本与维护成本是否可接受？
3. 是否有具体 agent 的专有能力是 ACP 不暴露、必须专用 driver 才能拿到？
   （若有，应按 0001 的触发条件单独评审，而不是整体重构。）
