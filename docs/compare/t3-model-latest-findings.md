# T3 Code 最新模型目录机制：决策材料（2026-11-30）

> 基于 t3code HEAD `fb918734a0`（2026-11-30 拉取）。
>
> 目的：为 [ADR 0005](../decisions/0005-t3-style-provider-refactor.md) 第 2 步
> （模型目录 + deferred session）提供事实依据。

## 1. probe 成本：比之前以为的低

**不是"每个模型开一个 session"，而是"只开一个临时 session，在其中用 `setConfigOption`
逐个切换模型读选项"。**

- 只 spawn 一个 agent：`packages/provider-acp-registry/src/server/probe.ts:534-703`，
  `runtime.start()` 在 `:643`。
- 发现循环 `probe.ts:427-484`：
  - `:434-437` 取当前 model select option，`attempted` 初始含当前模型；
  - `:438-469` 循环，每批最多 `MODEL_DISCOVERY_BATCH_SIZE = 24`（`:59`），
    每批 `MODEL_DISCOVERY_BATCH_TIMEOUT = 30s`（`:57`）；
  - `:447-465` 对每个 modelId `setConfigOption` → `getConfigOptions` → `onDiscovered`；
  - `:462` 单个模型失败 `Effect.ignore`，不影响其他；
  - `:467` 超时则本轮停止，剩余留下次 probe；
  - `:471-481` `Effect.ensuring` **恢复原模型**（`resendCurrentValue: true`），
    防止 probe 把切换的模型存成用户默认。

## 2. 留痕：删除 + 隔离 + 让位，多层保护

- `session/delete` finalizer：`probe.ts:652-658`，对 `started.sessionId` 精确删除，
  5s 超时 + `Effect.ignore`；只有 agent 声明 `session/delete` 才真发（`:653`）；
- **DeepSeek 隔离**：`probe.ts:486-515` `isolateDeepSeekProbeHistory`，
  仅匹配 `dsh` + `acp` profile，用临时目录 `t3-dsh-acp-probe-` +
  `--patch` 把 session 存储重定向到临时目录，结束 scoped 清理
  （解决"不声明 delete 且提前持久化 session/new"的 agent）；
- **后台 probe 遇前台启动让位**：
  `/home/aa/repos/ade_ls/learn_ls/t3code/packages/provider-acp-registry/src/server/AcpRegistryRuntimeCoordinator.ts:165-183`
  `runBackgroundProbe` 订阅 `foregroundStarts`，用户前台启动即中止后台 probe；
- **revision 门控 / accepted catalog 兜底**：`driver.ts:719-723,1044-1063,721,744-760,1117-1125`
  ——避免 probe 与 live session 互相污染目录状态。

## 3. 三层模型目录结构（没变）

| 层 | 位置 | 作用 |
|---|---|---|
| bundle manifest | `apps/server/src/provider/model-manifest.json`、`ModelManifest.ts:21,110-111,185-197` | **仅用于专用 driver**（Codex/Claude/Antigravity），ACP agent 完全不用 |
| probe/live 缓存 | `driver.ts:77-85,96-108,906-925,938-961` | 成功 TTL 15min / provisional 30s；version+launchIdentity 门控；重复打开 picker 通常不真 probe |
| learned options | `learnedModelOptions.ts:56-127,194-231` | 按 agent version 存磁盘；**真实会话学到的覆盖缓存，discovery 只填缺口**（`:56-58`） |

manifest TTL（`ModelManifest.ts:31-37`）：on-demand 5min / 常规 1h / 失败退避 5min，没变。

## 4. 刷新触发（没变）

- picker 打开 → `refreshProviders({modelCatalogOnly:true})`：
  `apps/web/src/components/chat/ProviderModelPicker.tsx:136-150`；
- server handler：`ws.ts:2610-2616`，`modelCatalogOnly` 返回空 providers，结果走 config stream；
- `ProviderRegistry.refreshModelCatalog`：`ProviderRegistry.ts:1427-1436`，
  `updatedAt` 相同直接 return，不同才 `invalidateAll + refreshAll()`（最多两轮）；
- RPC 语义注释：`packages/contracts/src/rpc.ts:798-809`。

## 5. draft → 首条消息 launch（核心模型没变）

- New Thread 纯客户端 draft：`useHandleNewThread.ts:94-432`，`newDraftId/newThreadId`
  （`:399-400`）、写 draft store（`:405-417`）、导航 `/draft/$draftId`（`:425-429`）；
  **不发 launch/session RPC**（唯一异步是 `t3.json` 后台读，`:233-262`，不等待）；
- 首条消息：`useComposerSend.ts:1588-1654` → `commands.ts:812-862` 的 `launchThread` →
  `ws.ts:2256-2273` → `ThreadMessageIntake.ts:298-357` →
  `ThreadLaunchService.ts:1461-1659`（`defer_start`）→
  `ProviderTurnStartService.ts:1145-1177`（"Opening a session does not prompt the provider"）
  → `ProviderSessionManager.ts:3418-3469` 真正 `adapter.openSession` / spawn agent。

## 6. 对 aacode 第 2 步的启示（最值得借鉴的组合）

1. **manifest 变化才刷新**（5min on-demand TTL + `updatedAt` 门控）——避免每次打开都重 probe；
2. **一个临时 session 内切模型分批发现**（24/批，30s 超时，单模型失败忽略）——成本可控；
3. **按 agent version 磁盘缓存 learned options，只填缺口**——跨重启复用，真实会话学到的覆盖；
4. **后台 probe 遇前台启动让位**——避免和真实用户 session 抢资源/产生重复 session；
5. **针对持久化 agent 的启动参数级目录隔离**（T3 用 `--patch`，我们需要找 ACP 等价手段；
   若没有，至少用独立 cwd 或明确告知可能留痕）；
6. **删除 finalizer + 恢复原模型**——精确 id 删除 + 失败忽略 + 不污染用户默认；
7. **deferred session**——New Thread 零服务端副作用、首条消息才 spawn（减少空 session）。

**代价仍然存在**：probe 有副作用（开 agent、切模型、可能留痕）、manifest 有维护成本、
deferred session 改变了"New Thread 就 spawn"的现有行为（需要改 session_registry + 协议）。

完整逐问题证据见对话中 2026-11-30 的子代理报告；本文只保留决策所需结论。

## 7. ACP 扩展机制能不能做"无痕 session"（2026-11-30 查证）

**结论：不能。**

- T3 的 `--patch` 是 **dsh CLI 专有的 Cordis 配置覆盖层**（`dsh --patch <path>`），
  把 `session-persistence-jsonl` 的 `config.root` 改到临时目录并禁用
  `session-projection-cache`；只对 `dsh` + `acp` profile 生效，与 ACP 协议完全无关
  （`probe.ts:486-515`，来源提交 `31e31c608d` 2026-11-20）。
- ACP 标准没有任何"临时/隔离/无痕 session"或"session 存储位置"的能力/字段/RFD。
  `session-setup.md` 只说"agent 自行决定 session 保留多久，比如跳过从未 prompt 的 session"——
  策略完全留给 agent，不是 client 可控字段。
- `_meta` 存在（`InitializeRequest/Response`、`NewSessionRequest/Response` 等几乎所有对象
  类型都有），但它是 **opaque 扩展容器**：规范强制接收方"MUST NOT assign meaning to keys
  they do not recognize"，且没有标准 key 定义"ephemeral/probe/no-persist"。
  所以发送 `{"com.example/probeSession": true}` 语法合法但没有语义，agent 也不会因此改变落盘行为。
- `_` 开头方法（如 `_com.example/workspace/buffers`）是保留给自定义扩展的 JSON-RPC 通道，
  SDK 支持（`ExtRequest`/`ExtResponse`/`ExtNotification`、`#[request(method="_...")]`），
  但只提供传输+分发，不携带任何标准语义；对方不认识就回 `-32601`。

**我们的隔离策略**（确认）：
1. 优先对精确 `started.sessionId` 发 `session/delete`（仅当 agent 声明 `session.delete`）；
2. 特定 agent 若有专有启动参数（如 dsh `--patch`）可用，作为兜底；
3. 否则用独立 cwd / 独立 `AACODE_HOME` 启动 probe agent（尽力而为，不保证）；
4. UI 不承诺"probe 不留痕"，如实说明。

注意：用户提醒的"ACP 可扩展能力（下划线字段/方法）"我们已经认真查证——结论是它适合
传自定义元数据/自定义 RPC，但**不适合**表达"无痕 session"这种需要对方配合改变持久化行为的语义。

## 8. 用户本地实测：manifest 确实不用于 ACP 提供商（2026-11-30）

用户在 t3code 实际使用 `codebuddy acp`。本地数据验证：

- `~/.t3/userdata/settings.json`：`acpRegistry_codebuddy_code` 的 `driver = "acpRegistry"`、
  `agentId = "codebuddy-code"`——**标准 ACP agent，不是专用 provider**；
- `~/.t3/caches/acpRegistry_codebuddy_code.json`：17 个模型
  （`hy4std`/`hy4flash`/`deepseek-v4.1-flash`/`glm-5.4`...，version 2.188.0），
  来自 ACP probe 缓存；
- `~/.t3/userdata/model-manifest.json` 的 `currentModels`/`providers` 只有
  codex/claudeAgent/antigravity，**不含 codebuddy，也不含上述任何模型 slug**；
- 全仓 grep：manifest 应用函数只出现在 `CodexDriver.ts`/`ClaudeDriver.ts`/
  `AntigravityDriver.ts`；`packages/provider-acp-registry/src` 零引用。

**结论**：manifest 只服务 3 个专用 driver；所有 ACP agent（含 codebuddy/opencode）
的模型来自 `session/new` configOptions + `config_option_update` + learned options 缓存。
aacode 全是标准 ACP agent，不需要 manifest。
