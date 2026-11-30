# T3 Code 的模型目录缓存时效性：有没有 SWR 式后台刷新

> 日期：2026-11-30
>
> 问题：模型选择器左侧有 agent tabs，选中 agent 时先显示缓存的 models，
> 同时后台拉一次最新 models，结果不同就更新显示——类似 TanStack Query 的机制。有吗？
>
> 结论：**有相似效果，但实现机制不是客户端 query cache，而是"服务端 manifest 版本号
> + 打开 picker 时显式刷新 + provider 快照广播"**。而且刷新触发点是"打开 picker"，
> 不是"选中某个 agent tab"。

## 1. 触发点：打开 picker 时刷新一次（不是选 tab 时）

`apps/web/src/components/chat/ProviderModelPicker.tsx:136-150`：

```tsx
const refreshProviders = useAtomCommand(serverEnvironment.refreshProviders, { reportFailure: false });
const refreshModelCatalog = useEffectEvent(() => {
  if (environmentId === null) return;
  const config = registry.get(serverEnvironment.configValueAtom(environmentId));
  if (config?.environment.capabilities.modelCatalogRefresh !== true) return;
  void refreshProviders({ environmentId, input: { modelCatalogOnly: true } });
});
// 注释：asks the server for newly released models on every open;
// a parent, a keybinding or the palette can open the picker, so no one handler sees them all
useEffect(() => { if (isMenuOpen) refreshModelCatalog(); }, [isMenuOpen]);
```

- 触发条件是 `isMenuOpen` 变为 true——**整个 picker 打开时触发一次**，覆盖所有 provider，
  不是选中某个 agent tab 才触发；
- 需要先检查服务端能力 `capabilities.modelCatalogRefresh`（老 server 会跳过）；
- `refreshProviders({ modelCatalogOnly: true })` 是**显式 RPC**，不是 query 层的自动重验证；
- 注释说明了为什么用 effect：父组件、快捷键、命令面板都可能打开 picker，没有单一事件入口。

## 2. 服务端刷新逻辑：版本号比较 + 有变化才全量重跑

`apps/server/src/provider/ProviderRegistry.ts:1403-1412`：

```ts
const refreshModelCatalog = Effect.fn(...)(function* () {
  const { updatedAt } = yield* manifestService.refreshOnDemand;  // 拉远端 manifest
  for (let pass = 0; pass < 2; pass++) {
    if ((yield* Ref.get(probedManifestUpdatedAt)) === updatedAt) return;  // 没变就直接返回
    yield* latestVersions.invalidateAll;
    yield* refreshAll();                                          // 变了才重跑所有 provider probe
  }
});
```

- **比较的是 manifest 的 `updatedAt`**，不是逐 agent 比 models 差异；
- 没变 → 立即返回（零 probe）；变了 → `invalidateAll` + `refreshAll()` 全量重跑；
- 语义的权威描述在 `packages/contracts/src/rpc.ts:780-784`：*"A model picker opened: refetch
  a model manifest older than a few minutes and probe providers only when it changed. The other
  fields are ignored and the config stream carries the result."*
- 单测 `ProviderRegistry.test.ts:2600-2613` 验证："An opened model picker probes only when the
  manifest differs from what the last pass saw"——manifest 没变时 probe 次数不变；把 `updatedAt`
  改成 "2999-01-01" 后连续两次调用也只 probe 一次。
- `docs/internals/03_providers.md:77-79`：bundle manifest "enables offline startup while remote
  fetches from `main` update metadata between releases"；**"A bundled manifest outranks the cached
  remote copy by `updatedAt`, so bump `updatedAt` on every edit"**——版本号即缓存有效性判据。
- **TTL**（`apps/server/src/provider/ModelManifest.ts:31-37,239-249,286`）：常规 refresh 1 小时；
  on-demand（打开 picker 用）5 分钟（注释 "GitHub's raw CDN caches about this long"）；
  失败退避 5 分钟；网络失败返回旧 manifest，`updatedAt` 倒退被拒绝。

### 结果如何到客户端（config stream，不是 RPC 直接返回）

`ws.ts:2600-2606` 的 handler 调完 `refreshModelCatalog` 后**返回空 providers 数组**——
结果靠 config stream 下发：`ProviderRegistry.ts:672` `PubSub.publish(changesPubSub, providersRef)`
→ `subscribeServerConfig` 的 `providerStatuses` 事件（`ws.ts:3593-3633`，带 `changesWith` 去重 +
debounce）→ 客户端 `serverConfigProjection.ts:136-152` 更新 atom → UI 重渲染。
客户端还用 `reuseUnchanged`（`serverConfigProjection.ts:27-66`）做**深比较引用复用**——
这是让 memoized UI 跳过未变 provider 的重渲染，**不是内容 diff**。

### `refreshInBackground` 不是定时刷新

`ModelCatalog` 接口在 `packages/provider-core/src/server/ModelCatalog.ts:29-38`（不是
`apps/server/src/provider/ModelCatalog.ts`）。`refreshInBackground` 的实现在
`apps/server/src/provider/ModelManifest.ts:287`，只是把 TTL 门控的 refresh fork 到后台；
它没有 interval，而是在 driver 的 `checkProvider` 时被顺带 kick off
（`ClaudeDriver.ts:278`、`CodexDriver.ts:273-275`、`AntigravityDriver.ts:544`），
注释明确"慢/挂住的 fetch 不阻塞 provider check"。而且它**只更新 manifest，不直接应用或
下发快照**——driver 在同一次 check 里仍用内存中的旧 manifest 分类，新 manifest 要等下一次
probe / refreshAll / 打开 picker 才生效。

## 3. UI 更新链路

```
打开 picker → refreshProviders(modelCatalogOnly)   [RPC 返回空 providers]
  → server refreshOnDemand 拉远端 manifest（on-demand TTL 5min）
  → updatedAt 比较：没变就返回；变了 invalidateAll + refreshAll（重跑 probe）
  → providersRef 更新 + changesPubSub
  → config stream 的 providerStatuses 事件（changesWith 去重 + debounce）
  → 客户端 serverConfigProjection 更新 atom（reuseUnchanged 引用复用）
  → modelOptionsByInstance 重算 → picker 列表更新
```

`apps/web/src/components/chat/useComposerProviderModel.ts:55-87` 显示模型列表读的是
`providerStatuses[].models`（服务端推来的快照），`ChatComposer.tsx:1062-1072`
用 `getAppModelOptionsForInstance` 同步重算 `modelOptionsByInstance`——所以"先显示旧快照、
后台刷新、收到新快照后替换"在**效果上**类似 SWR，但机制完全不同（见下一节）。

**切换 tab 不触发任何请求**：`ModelPickerSidebar.tsx:50-234` 确实是垂直 provider tabs
（Favorites + provider 图标，`aria-pressed`），但 `ModelPickerContent.tsx:499-506`
的 `handleSelectInstance` 只做 `setSelectedInstanceId` + 聚焦搜索框；模型列表来自 props
的 `modelOptionsByInstance` map，按 `selectedInstanceId` 本地过滤（`:719-730`）。
有个 `useProviderWorkspaceSnapshotRefresh`（`ModelPickerContent.tsx:466-470`）是 tab 相关
的刷新，但它刷的是 **workspace snapshot / skills 扫描**，不是 model catalog（影响
"Searching project models..." 文案，`ModelPickerContent.tsx:1249-1251`）。

## 4. 和 TanStack Query 的本质区别

| | T3 Code 机制 | TanStack Query SWR |
|---|---|---|
| 缓存位置 | 服务端 provider 快照 + 客户端连接状态 | 客户端 query cache |
| 失效判据 | 服务端 manifest `updatedAt` | 客户端 `staleTime` |
| 触发方式 | 显式 RPC（打开 picker） | `refetchOnMount` / 自动 |
| 更新推送 | config stream `providerStatuses` 事件 + `reuseUnchanged` | query 订阅者重渲染 |
| 粒度 | 全量 refreshAll（manifest 变了） | 按 query key |
| 刷新触发 | 打开 picker / 设置页挂载 | `refetchOnMount` / 自动 |

客户端确实有 TanStack Query 式的 atom，但用在别处：`cloud/cloudLinkState.ts:23`
`Atom.swr({ staleTime: 5_000, revalidateOnMount: true })` 是 cloud link 状态，
还有 `previewWebviewConfigState.ts`、`desktopSshHosts.ts` 等——**都不是模型目录**。
模型目录没有 `staleTime` / per-instance 重验证；`refreshProviders` 只有 `singleFlight`
去重（`client-runtime/src/server.ts:1830-1841`），没有 query cache 层。

**一句话定性**：这是"打开时按需 manifest 刷新（5min TTL）+ 版本变化才重新 probe
+ config stream 推送全量快照 + 客户端深比较去重"的架构，
**不是**按 tab / 按 key 的 stale-while-revalidate。

## 5. 缓存时效性的明确设计取舍

`docs/internals/03_providers.md:64-66`：

> **Health checks must stay passive.** Background status and model probes must never open a session
> that starts MCP servers, runs hooks, or launches a login flow. Reserve heavier probes for explicit
> refresh or setup.

即：后台探测必须 passive，**重的 probe 只在显式 refresh / setup 时做**。这是为什么刷新由
"打开 picker"显式触发，而不是定时后台跑——模型探测会开 session，代价高且有副作用。

## 6. 对 aacode 的启示

如果我们引入 provider 级模型目录（见 [model-selection-timing.md](model-selection-timing.md)），
缓存时效性方案可以直接借鉴这个形态，而不必引入 TanStack Query：

1. 模型列表作为 server 侧的 provider 快照，随连接推给客户端；
2. 客户端先显示快照（离线可用需要静态 manifest 兜底）；
3. 用户打开模型 picker 时发一个 `ModelCatalogRefresh` 命令（显式、轻量检查）；
4. server 用版本号（`updatedAt`）判断是否真的要重跑 probe，并加 TTL 门控
   （T3：on-demand 5min / 常规 1h / 失败退避 5min，网络失败返回旧 manifest）；
5. 有变化就通过连接的状态流推新快照（RPC 不直接返回 models），客户端替换显示；
   深比较去重保持引用稳定，让 memoized UI 跳过未变项。

要避免的：定时后台 probe（`docs/internals/03_providers.md:64-66` 明确反对 heavy background
probe）、为每个 agent tab 单独刷新（T3 是 picker 打开时一次覆盖全部）、
把 `refreshInBackground` 当成"刷新后立即可见"（它只更新 manifest，下次 probe 才生效）。

## 7. UX 权衡：打开 picker 刷新 vs 选 tab 刷新

一个自然的疑问是："选中 agent tab 时先显示缓存、再后台刷新"是不是比"打开 picker 时刷新"
体验更好？答案取决于时机顺序与刷新代价：

**时机顺序**：用户操作是 `打开 picker（早）→ 选 tab（晚）`。T3 在打开时刷新，
**已经比"选 tab 才刷新"更早**。用户点某个 tab 时，请求要么已发出、要么新快照已到达，
所以切 tab 是零等待的——这正是"提前触发"带来的体验收益。反过来，若把触发点改成
"选中 tab"，每次切换 tab 都会发一次刷新，切 5 个 tab 就 5 次请求；而且每个 tab 首次
选中都要等一次网络往返，体验反而更差。

**刷新代价**：T3 的刷新命中 `refreshAll()`——对所有 provider 重跑 probe（开临时 session）。
所以它刻意"一次覆盖全部"，而不是按 tab 精准刷——在"省资源"和"切 tab 零等待"之间
选了后者。对本地 PC、agent 数少的 aacode，按 tab 刷新的浪费不明显，但"切 tab 有延迟"
这个体验损失是确定的。

**真正还能更"提前"的地方**（比 T3 更进一步）：在用户点模型按钮**之前**预热，
例如连接 server 拿到 provider 快照后、或 hover 模型按钮时，就发一次TTL 门控的轻量
manifest 检查。这样打开 picker 时数据已就绪，连"显示旧值再替换"的过渡都不需要。
代价是可能在用户根本不用模型选择器时也发了请求——又回到"后台探测要 passive"的约束，
所以只能做**轻量 manifest 检查**（HTTP 拉元数据，5min TTL），不能做重 probe。

**结论**：T3 的"打开 picker 时一次刷新全部"在"切 tab 零等待"上已经是合理设计；
"选 tab 才刷新"是更晚、更差的触发点。若要再优化体验，正确方向是**更早的轻量预热**
（连接时/hover 时检查 manifest 版本号），而不是把触发点推迟到选 tab。

## 参考

- UI 触发：`apps/web/src/components/chat/ProviderModelPicker.tsx:136-150`、
  `apps/mobile/src/features/threads/ThreadSettingsSheet.tsx:1067-1083`
- tabs：`apps/web/src/components/chat/ModelPickerSidebar.tsx:50-234`、
  `ModelPickerContent.tsx:499-506,719-730`
- server：`apps/server/src/provider/ProviderRegistry.ts:1403-1412,672`、
  `apps/server/src/provider/ModelManifest.ts:31-37,239-249,286-287`、
  `apps/server/src/ws.ts:2600-2606,3593-3633`
- 客户端：`packages/client-runtime/src/state/serverConfigProjection.ts:27-66,136-152`、
  `packages/contracts/src/rpc.ts:780-784`
- 文档：`docs/internals/03_providers.md:64-82`、`docs/user/updating.md:185-188,206-208`
- 相关：[model-selection-timing.md](model-selection-timing.md)
