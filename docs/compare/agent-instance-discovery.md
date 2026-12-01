# agent 提供商实例是怎么被发现的（aacode 现状 + T3 Code 对照）

> 日期：2026-11-30
>
> 前置问题：模型列表、会话列表的前提是"先知道有哪些 agent 实例"。
> 本文记录 aacode 的实例发现机制，并对照 T3 Code。

## 1. aacode：三来源合并 + TTL 探测 + 整份覆盖广播

`packages/apps/server/src/agents.rs:1-9` 的模块注释给出总纲：

> 两条来源，读时合并、写时只写前者：
> - `configured`：`settings.jsonc` 的 `agent_provider_instances` 段（用户意图，落盘）；
> - `discovered`：server 从 PATH 探测到的常见 ACP（只存内存，永不写回设置）。
> 探测由客户端请求驱动（`AgentList` / 改配置后），带 TTL 与 single-flight：
> 先回当前列表，后台探测完成且有变化时再沿 server 配置流推一份 `agent_provider_statuses`。

实际上源码里有**三**个来源（`AgentRegistry` 字段，`agents.rs:43-57`）：

| 来源 | 存储 | TTL | 说明 |
|---|---|---|---|
| `configured` | `settings.jsonc` 的 `agent_provider_instances` 段（落盘） | — | 用户意图，增删改都在这里 |
| `discovered` | 仅内存，`discover_local()` 扫 PATH | 10s（`PROBE_TTL`，`:27`） | 常见 ACP 命令，永不写回设置 |
| `index` | ACP Registry 索引（先磁盘缓存、后台刷新） | 600s（`INDEX_TTL`，`:29`） | 官方 CDN，按 id 解析 npx/uvx |

### 1.1 启动加载（不联网、不阻塞监听）

`agents.rs:60-79` `load()`：读配置 + 扫 PATH + 读 registry 磁盘缓存 → `merge()` 合并 →
`revision: 1`。文件/段不存在返回空列表（server 不依赖 agent 存在，对齐 t3code 空状态）。

### 1.2 PATH 探测候选（只是启动配置，不按名字写能力分支）

`packages/agents/src/config.rs:15-23`：

```rust
const CANDIDATES: &[(&str, &[&str])] = &[
    ("opencode", &["acp"]), ("glm-acp-agent", &[]), ("codex-acp", &[]),
    ("claude-acp", &[]), ("gemini-acp", &[]), ("auggie", &["acp"]), ("pi-acp", &[]),
];
```

### 1.3 ACP Registry（对齐 T3 的官方索引）

`packages/agents/src/registry.rs:1-5`：索引地址
`https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json`，
1MiB 上限（同 T3），只用 `distribution` 的 npx/uvx（不代下载 binary 归档），
拉不到回退上次缓存保证离线可用。`AACODE_ACP_REGISTRY_URL` 可覆盖（本地镜像/测试）。

`AgentSource::{Local, Registry}`（`packages/acp_client/src/agent_info.rs:11-19`）、
`AgentStatus::{Ready, NotFound, MissingRunner, Unprepared}`（`:21-33`）直接对齐 t3code 的
`source` / `inspect()` 状态机。`DistributionPreference::{Auto, Binary, Npx, Uvx}`（`:35-45`）。

### 1.4 请求驱动刷新（与 T3 模型目录刷新同构）

`agents.rs:116-145` `refresh()`：single-flight（`refresh_lock`）→ TTL 判断 →
PATH 重扫 / registry 索引重拉 → `rebuild()`。失败时保持旧索引（`agents.rs:137-140`
"让已解析的 agent 继续可用；失败也记时间，别每个请求都打网络"）。

**注意这和 [model-cache-freshness.md](model-cache-freshness.md) 里 T3 的模型目录刷新完全同构**：
TTL 门控 + single-flight + 先回当前值 + 变化时广播 + **内容去重**（这里由 server 比较整份
列表，那里靠 `updatedAt`）。是我们项目内一致的缓存模式。

### 1.5 协议与客户端

- `ClientMessage::AgentProviderInstancesSet { instances }`（`protocol/src/lib.rs:62-63`）——
  写配置走这里，server 校验后写回 `settings.jsonc` 并热生效（`agents.rs:81-90` `set()`）；
- `ServerConfigItem::Snapshot { config }` / `AgentProviderStatuses { agents }`
  （`packages/contracts/src/lib.rs`）——订阅起点 + 探测结果整份覆盖，wire 上没有版本号；
- 客户端 `packages/client_runtime/state/src/server_config.rs` 处理：整份替换后比较内容，
  没变就不惊动 UI；保留当前选中 agent（若还在），否则优先选 `AgentStatus::Ready` 的；
- `AgentList` / `AgentAdd` / `Capabilities` / `AgentListSessions` 命令由 server 处理
  （`agents.rs:182-245`）：能力只从 initialize 声明读
  （`probe_capabilities`，`agents.rs:181-185`），严格 ACP、不按名字分支。

## 2. T3 Code：静态预置 slot + 用户显式配置（不扫 PATH 建实例）

**根本差异**：T3 Code **没有**"扫描 PATH 找到 opencode/glm-acp-agent 就自动注册实例"的机制。
PATH 只用于**健康探测**（某个已知 slot 的可执行文件是否存在、版本），不用于发现新实例。

### 2.1 两条路径

**路径 A：内置/专用 provider（编译期静态 slot）**
- `apps/server/src/provider/builtInDrivers.ts:33-45`：`BUILT_IN_DRIVERS` 静态表
  （Codex/Claude/Cursor/Grok/Fx/OpenCode/Antigravity/Kiro/Pi/Muse/AcpRegistry）；
- `ProviderInstanceRegistryHydration.ts:55-87`：启动时从 `settings.providerInstances` 起步，
  对 `hasDefaultInstance !== false` 的 driver，若没有默认 slot 就插入一个
  （instanceId = driverKind，`providerInstance.ts:106-108`）；
- 例外：**只有 acpRegistry 声明 `hasDefaultInstance: false`**
  （`provider-acp-registry/src/server/driver.ts:617-621`），不会自动注入；
- 默认启用状态：Codex/Claude 默认 enabled，其余（含 OpenCode）默认 disabled
  （`contracts/src/settings.ts:1675-1689`）——用户要在 Settings → Providers 显式启用；
- PATH 缺失只显示 warning/error（如 `provider-opencode/src/server/status.ts:133`），
  **不新增也不删除实例**。

**路径 B：ACP Registry（用户显式搜索 + Prepare/Add）**
- 索引 CDN 同 aacode：`AcpRegistrySupport.ts:53`，缓存 5 分钟（`:66-67`）；
- 搜索 RPC `server.searchAcpRegistry` / `prepareAcpRegistryAgent`（`contracts/src/rpc.ts:616-617`），
  只返回"能在本机运行"的（平台 target + npx/uvx 可用性过滤，`:1922-1968`）；
- UI：`AcpRegistrySearchStep.tsx:66-129`、`AddProviderInstanceDialog.tsx:317-344,385-442`；
- **本地 ACP command 是同一个 acpRegistry driver 的 `source: "local"` 配置**
  （`provider-acp-registry/src/settings.ts:8-69`，UI `AddProviderInstanceDialog.tsx:364-380`），
  不是另一个发现机制。

### 2.2 存储与同步

- 实例清单：`userdata/settings.json` 的 `providerInstances`（`apps/server/src/config.ts:163`）；
- 每实例状态缓存：`<baseDir>/caches/<instanceId>.json`（`config.ts:158,165`、
  `providerStatusCache.ts:97-144`）——只是上次 probe 结果的冷启动缓存，**不是实例清单来源**；
- probe：每实例一个 `ManagedServerProvider`（`provider-core/src/server/managedProvider.ts:56+`），
  首次 probe + 周期性 probe（间隔由 settings 决定）+ settings 变化时即时 probe；
- 同步：`ProviderRegistry.streamChanges` → WS 事件 `providerStatuses` /
  `providerStatusDeltas`（`ws.ts:3593-3635`，debounce），初始快照也带 providers
  （`:1885-1923`）；客户端投影到 `providersValueAtom`。

### 2.3 能力字段与探测时机

`ServerProvider`（`contracts/src/server.ts:230-308`）含 `nativeSessions.{canList,canLoad,canResume,canDelete}`、
`setup.{canAuthenticate,canInstall}`、`enabled/installed/version/status/auth/checkedAt` 等。
- **静态声明**（driver presentation）：`supportsConversationRollback` 等；
- **probe 动态获得**（ACP Registry 最典型）：nativeSessions 来自 `initialize` 的
  `agentCapabilities`（`probe.ts:336-367` → `driver.ts:318-334`）；
- 时机：实例创建后首次 probe、周期性刷新、用户点 Refresh、`refreshInstance`。

## 3. 对照总结

| 维度 | aacode | T3 Code |
|---|---|---|
| 实例来源 | 用户配置 + **PATH 自动探测** + Registry 索引 | **静态预置 slot** + 用户显式配置/Registry 搜索 |
| PATH 的作用 | **发现新实例**（discover_local 直接产出实例） | **只做健康探测**，不新增实例 |
| 默认实例 | 无（server 不依赖 agent 存在） | 每个内置 driver 有默认 slot（Codex/Claude 默认开，其余默认关） |
| 第三方 agent | Registry 索引解析 + `/agent add` | Registry 搜索 + Prepare/Add + local command |
| 实例清单存储 | `settings.jsonc` 的 `agent_provider_instances` | `userdata/settings.json` 的 `providerInstances` |
| 状态缓存 | 内存 `discovered`（10s TTL） | `caches/<instanceId>.json`（冷启动水合） |
| 同步协议 | `ServerConfigItem::Snapshot` + `AgentProviderStatuses` | WS `snapshot` + `providerStatuses` / `providerStatusDeltas` |
| 变更检测 | server 侧比较整份列表，相同不发 | `serverProviderDeltas` 增量 + debounce |
| 能力探测 | `probe_capabilities()`，只 initialize 读声明 | ACP Registry probe 开临时 session 读能力/模型 |

**一个值得注意的点**：aacode 的 `agents.rs:25` 注释写"PATH 探测的最小间隔（对齐 t3code 的
10s 缓存）"——但 T3 的 PATH 缓存只服务健康探测，**不用于发现新实例**。所以"对齐 t3code"
在这里只对 TTL 数值成立，语义不同：aacode 把 PATH 探测当作实例发现来源，T3 当作已知
实例的可用性检查。这是有意差异（aacode 更自动、更省配置），不是 bug。

## 4. 关键结论

1. **客户端不是"自己知道"agent 实例的**——它由 server 通过 `Agents` 事件下发快照，
   客户端只持有投影；
2. aacode 实例的来源是"用户配置 + 本机 PATH 探测 + ACP Registry 索引"三者合并，
   严格区分 `local` / `registry` 两种 source；T3 Code 则是"静态预置 slot + 用户显式配置"，
   **PATH 只做健康探测、不发现新实例**；
3. 两边探测都是请求驱动、带 TTL、先回快照、变化再推新版本
   （aacode `revision` / T3 `updatedAt` + delta），是项目内一致的缓存模式；
4. 模型列表、会话列表都建立在这份实例列表之上——所以发现机制是整个能力链条的第一步。

## 5. 待定：provider 状态与 delta（2026-12）

当前实现是「`Snapshot` 建立基准 + `AgentProviderStatuses` 整份覆盖」，**没有** delta，
`AgentDescriptor` 也只有「能不能启动」这一层状态。这可能过于保守，记录待定点：

1. **要不要补齐 provider 状态字段**：t3code 的 `ServerProvider` 有 `auth`（登录/邮箱/
   能否登出）、`installed`、`version` / `installedVersion`、`setup`（能否安装/登录）、
   `updateState` 与两个 `*Advisory`（版本/兼容性建议），我们只有 `status` + `status_detail`。
   缺了它们，设置页的 Providers 就只能显示状态，无法承载「去登录 / 去安装 / 去升级」。
2. **模型与 catalog 该不该进配置流**：现在模型走 `Capabilities` 一元按需拉，
   t3code 把 `models` / `subProviders` / `slashCommands` / `skills` 都塞进 provider 状态。
   若改为推送（多端同时看到能力变化），载荷立刻变大，第 3 点才有意义。
3. **要不要 `agent_provider_statuses_deltas`**：当前不做的依据是「可省字段只有 `args` / `env`」。
   一旦 1 或 2 落地（models / catalog / usage 进描述符），可省字段变成 KB～MB 级，
   delta 就从「省几十字节」变成「省一个数量级」，结论会翻转。
4. **要不要订阅入参做能力协商**（t3code 的 `environmentThemes: true` / `providerStatusDeltas: true`）：
   它防的是「老客户端反序列化未知事件失败 → 丢掉整条配置订阅」。当前三端同仓同版本发布，
   暂不需要；出现版本滞后的客户端时再补。
5. **设置页 Agents 分组的归属**：桌面端已加 Agents → Providers / Threads 两个子项，
   Providers 目前只读展示（name / command / status）。若要做成可操作页（安装、登录、改配置），
   依赖第 1 点的字段；Threads 目前没有可配置项。

判断改变的条件是**字段变多/变重**，而不是对照物有我们就必须有：只要 provider 描述符仍然
只有几 KB，整份覆盖 + 内容去重就比 delta 简单且等价。
