# T3 Code 客户端什么时候知道有哪些 provider 实例

> 日期：2026-11-30
>
> 问题：客户端什么时候知道有哪些 agent 提供商实例？是连上就拿到，还是等后台 probe 完？
>
> 结论：**连上 WS 的初始快照里就有完整实例列表（来自 settings + 静态 slot + 磁盘 probe 缓存）；
> 实时状态靠后续 `providerStatuses` / `providerStatusDeltas` 事件补齐。**

## 1. 时序（从 server 启动到客户端可用）

### 阶段 1：server 启动，实例清单就绪（不联网、不 probe）

`apps/server/src/provider/ProviderInstanceRegistryHydration.ts:55-87`：
- 从 `settings.providerInstances` 起步；
- 遍历 `BUILT_IN_DRIVERS`，对 `hasDefaultInstance !== false` 的 driver 注入默认 slot
  （instanceId = driverKind）；
- 只有 acpRegistry 例外（`hasDefaultInstance: false`，`provider-acp-registry/src/server/driver.ts:617-621`）。

此时**实例清单已经确定**，但每个实例的状态（installed/version/models/capabilities）还没探测。

### 阶段 2：server 用磁盘缓存水合状态（`bootProviders`）

`apps/server/src/provider/ProviderRegistry.ts:482-551`：
- `bootSources` 来自已建好的实例；
- `loadProviders(bootSources)` 给 fallback；
- `readProviderStatusCache(<cacheDir>/<instanceId>.json)`（`:517`）读上次 probe 结果；
- 缓存与实例相关性校验（`isCachedProviderCorrelated`，`:527`）；
- 还在等首次检查的实例用 fallback 占位（`:493-499` 的 `awaitingBootInstances`）。

所以 `getProviders` **立即可返回一版带缓存状态的列表**，不用等 probe。

### 阶段 3：后台 probe 异步跑，结果推事件

`packages/provider-core/src/server/managedProvider.ts:56+`：
- 首次 probe（`awaitServerReady` 后 `forceRefresh`，`:450-470`）；
- 周期性 probe（`Effect.forever` + `refreshInterval`，`:373-445`）；
- settings 变化即时 probe（`:397-403`）。

结果经 `ProviderRegistry.upsertProviders`（`:620-670`，写缓存 + PubSub）→
`streamChanges`（`:1437`）→ WS 事件。

### 阶段 4：客户端连接 → 初始快照带 providers

`apps/server/src/ws.ts:1883-1929` `loadServerConfig`：
- `:1885` `currentProviders = yield* providerRegistry.getProviders`（阶段 2 的缓存状态）；
- `:1923` 把它放进初始快照的 `providers` 字段；
- 客户端收到 `type:"snapshot"`（`ws.ts:407-418`）时**就拿到了全部实例**。

### 阶段 5：后续状态更新

- `providerStatuses` 事件（`ws.ts:3627-3630`，全量）；
- `providerStatusDeltas` 事件（`ws.ts:518-539`，按客户端请求开关，增量）；
- debounce（`PROVIDER_STATUS_DEBOUNCE_MS`，`:3635`）；
- 客户端投影到 `providersValueAtom`（`client-runtime/src/state/server.ts:1029+`、
  `apps/web/src/state/server.ts:122`）。

## 2. 用户视角的答案

> **Q：T3 Code 客户端什么时候知道有哪些 agent 提供商？**

- **列表（有哪些实例）**：连上 server 的那一刻，从初始快照拿到——
  来源是 `settings.json` + 静态预置 slot；
- **状态（能不能用、装没装、版本、模型列表）**：初始快照里是**上次 probe 的磁盘缓存**
  （冷启动快速出列表），实时值由后续 `providerStatuses` 事件补；
- **新加的 agent**：用户显式 Add/Registry 安装 → 写 settings → server `reconcile` →
  PubSub → `providerStatuses` 事件推给已连接的客户端（`ProviderInstanceRegistryHydration.ts:137-172`、
  `ProviderInstanceRegistry.ts:571-573`）。

## 3. 一个值得注意的设计点

T3 Code 把"实例清单"和"实例状态"分成两条通道：

| | 来源 | 时机 | 通道 |
|---|---|---|---|
| 清单（哪些实例） | settings + 静态 slot | server 启动时确定 | 初始快照 `providers` |
| 状态（可用性/模型） | probe + 磁盘缓存 | 异步、周期性 | `providerStatuses` / `deltas` 事件 |

这正是为什么模型选择器可以"先显示缓存、再后台刷新"——模型列表属于"状态"，
而状态本来就是通过 stream 异步补的。客户端从一开始就知道"有哪些 agent"，
只是它们的模型列表可能还是上次缓存的，等 picker 打开时触发一次刷新（见
[model-cache-freshness.md](model-cache-freshness.md)）。

## 4. 与 aacode 对照：**列表即时相同，状态模型不同**

"客户端一连上就拿到列表"这一点两边一样：
- aacode server `AgentRegistry::load()`（`agents.rs:60-79`）启动时读配置 + 扫 PATH + registry
  缓存 → 合并出列表；客户端连接时 `HostMessage::Agents { agents, revision }` 立即下发
  （`connection.rs:239-259`）。

但 **"状态是缓存优先 + 异步补的"这句话对 aacode 不成立**，差别在"状态"指的是什么：

| | T3 Code | aacode |
|---|---|---|
| 实例"状态"字段 | `installed`/`version`/`models`/`nativeSessions`/`auth`/`checkedAt` | 只有 `status` + `status_detail` |
| 状态来源 | **probe 结果**（磁盘缓存水合 + 周期 probe） | **`resolve()` 本地静态计算**（找可执行文件、registry 索引、runner） |
| 状态缓存 | 有（`caches/<instanceId>.json`） | **无**（`AgentDescriptor` 无 models/capabilities/version 字段） |
| 动态能力 | `nativeSessions.canList` 等随快照下发 | 需单独 `Capabilities` 命令 probe；模型来自 `session/new` |
| 异步更新状态 | `providerStatuses` / `deltas` 事件 | 只有 `Agents` 列表变更（revision），无逐实例状态事件 |

证据：
- `AgentDescriptor`（`packages/acp_client/src/agent_info.rs:116-138`）字段只有 name/command/args/
  label/source/agent_id/env/status/status_detail/discovered——**没有 models、version、capabilities**；
- `status` 由 `resolve()`（`packages/agents/src/resolve.rs:26-48`）本地算出：
  `NotFound`（找不到可执行文件 / registry 索引不可用）、`MissingRunner`（npx/uvx 不在 PATH）、
  `Unprepared`（配置不完整）；默认 `Ready`（`agent_info.rs:155`）；
- 能力是按需 `probe_capabilities()`（`agents.rs:181-185`），只 initialize 读声明；
- 模型来自 `session/new` 响应的 configOptions（`session_loop.rs:383-396`），
  不在 `Agents` 事件里（见 [model-selection-timing.md](model-selection-timing.md)）。

**所以对用户的准确回答**：aacode 是"列表即时（配置 + PATH + registry 缓存），
但**没有 T3 那种逐实例动态状态的缓存/异步补齐机制**"。aacode 把状态压到最小
（只能指出"这个 agent 起不来、为什么"），能力和模型按需在会话初始化时获取。
这是更轻的设计，代价就是前面讨论的"必须先初始化才知道模型列表"。

差异根源在 [agent-instance-discovery.md](agent-instance-discovery.md)：T3 的静态 slot
需要 probe 才知道可用性和模型；aacode 的 PATH 发现本身就是"发现即知道能不能启动"，
不需要额外缓存状态。

## 参考

- `apps/server/src/provider/ProviderInstanceRegistryHydration.ts:55-87,137-172`
- `apps/server/src/provider/ProviderRegistry.ts:482-551,620-670,1437`
- `apps/server/src/ws.ts:1885,1923,518-539,3593-3635`
- `packages/provider-core/src/server/managedProvider.ts:373-470`
- `packages/client-runtime/src/state/server.ts:1029+`
