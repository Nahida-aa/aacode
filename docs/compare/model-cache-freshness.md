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
- `docs/internals/03_providers.md:77-79`：bundle manifest "enables offline startup while remote
  fetches from `main` update metadata between releases"；**"A bundled manifest outranks the cached
  remote copy by `updatedAt`, so bump `updatedAt` on every edit"**——版本号即缓存有效性判据。
- `ProviderRegistry.ts:672` `PubSub.publish(changesPubSub, providersRef)`——刷新后的 provider 快照
  通过 PubSub 广播给所有 WS 客户端。

## 3. UI 更新链路

```
打开 picker → refreshProviders(modelCatalogOnly)
  → server refreshOnDemand 拉远端 manifest
  → updatedAt 比较：没变就返回；变了 invalidateAll + refreshAll（重跑 probe）
  → providersRef 更新 + PubSub 广播
  → 客户端收到新 provider 快照 → modelOptionsByInstance 重算 → picker 列表更新
```

`apps/web/src/components/chat/useComposerProviderModel.ts:55-87` 显示模型列表读的是
`providerStatuses[].models`（服务端推来的快照），`ChatComposer.tsx:1062-1072`
用 `getAppModelOptionsForInstance` 同步重算 `modelOptionsByInstance`——所以"先显示旧快照、
后台刷新、收到新快照后替换"在效果上就是 SWR。

## 4. 和 TanStack Query 的本质区别

| | T3 Code 机制 | TanStack Query SWR |
|---|---|---|
| 缓存位置 | 服务端 provider 快照 + 客户端连接状态 | 客户端 query cache |
| 失效判据 | 服务端 manifest `updatedAt` | 客户端 `staleTime` |
| 触发方式 | 显式 RPC（打开 picker） | `refetchOnMount` / 自动 |
| 更新推送 | server PubSub 广播快照 | query 订阅者重渲染 |
| 粒度 | 全量 refreshAll（manifest 变了） | 按 query key |

客户端确实有 TanStack Query 式的 atom，但用 elsewhere：`cloud/cloudLinkState.ts:23`
`Atom.swr({ staleTime: 5_000, revalidateOnMount: true })` 是 cloud link 状态，**不是模型目录**。
模型目录没有 `staleTime` / per-instance 重验证。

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
4. server 用版本号（manifest `updatedAt`）判断是否真的要重跑 probe；
5. 有变化就广播新快照，客户端替换显示。

要避免的：定时后台 probe（`docs/internals/03_providers.md:64-66` 明确反对 heavy background probe）、
为每个 agent tab 单独刷新（T3 是 picker 打开时一次覆盖全部）。

## 参考

- `apps/web/src/components/chat/ProviderModelPicker.tsx:136-150`
- `apps/server/src/provider/ProviderRegistry.ts:1403-1412,672`
- `docs/internals/03_providers.md:64-82`
- `packages/provider-acp-registry/src/server/driver.ts:316,350-374`
- 相关：[model-selection-timing.md](model-selection-timing.md)
