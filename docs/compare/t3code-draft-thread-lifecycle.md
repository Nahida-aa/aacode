# T3 Code 的草稿线程：Add Project、侧边栏可见性、客户端持久化

> 只记事实，不做取舍。
> 调研对象：`/home/aa/repos/ade_ls/learn_ls/t3code`（本地工作树，行号以 2026-12-02 为准）
> 关联：[`new-thread-creation-t3-vs-zed.md`](new-thread-creation-t3-vs-zed.md)（草稿延后 spawn）、
> [`../decisions/0008-draft-thread-client-side-with-zed-timing.md`](../decisions/0008-draft-thread-client-side-with-zed-timing.md)
> （aacode 采用纯客户端草稿 + Zed 删除时机）

## 结论速览

| 观察点 | T3 Code 事实 |
|---|---|
| Add Project 选中目录后 | 先在 server 建 project（目录可选自动创建），再导航到 `/draft/$draftId`，显示空 composer |
| 草稿有服务端记录吗 | 没有。`draftId` 和预分配 `threadId` 都是客户端生成，草稿阶段不建 thread/session（首个 prompt 才建；附件上传等其它 RPC 除外） |
| 草稿会持久化吗 | 会。zustand `persist` 写到 localStorage，key `t3code:composer-drafts:v1`（version 9，300ms 防抖） |
| 侧边栏什么时候出现草稿行 | 有用户内容或挂着终端，**并且它不是当前打开的那个草稿**（当前打开的行用进入时的冻结快照） |
| 打开的草稿 | 行内容冻结：进入时有内容就显示冻结预览（编辑不更新）；进入时为空则整行不出现，打字也不出现 |
| 发送时 | 首条消息带 `bootstrap.createThread` 建 server thread；草稿行消失、thread 行在原地出现 |
| 空项目在侧边栏 | 默认（非 folder 模式）没有项目行；没有任何 thread 时列表区只显示空状态 `No threads yet` |

## 1. Add Project 之后的链路

两个入口：

- 命令面板的 `Add project` 动作：`apps/web/src/components/CommandPalette.tsx:1725-1754`；
- 侧边栏项目 scope 下拉里的 `Add project`：`apps/web/src/components/Sidebar.tsx:3175-3177`
  （`openAddProjectCommandPalette`）。

共同处理函数 `handleAddProjectForEnvironment`（`CommandPalette.tsx:2059-2209`）：

1. 路径校验（Windows 风格路径、无 active project 时的相对路径）后，按
   `environmentId + cwd` 查是否已有项目；
2. **已有项目**：归档的顺带取消归档；若从某个草稿的项目选择器进入
   （`addProjectDraftId`，`:595-598`），把该草稿 move 到该项目；然后打开该项目最近一个
   未 settled 的 thread，没有就新建草稿（`:2110-2156`）；
3. **新项目**：`createProject({ projectId, title, workspaceRoot,
   createWorkspaceRootIfMissing: true, defaultModelSelection: null })`（`:2169-2179`）——
   project 是 server 侧记录；只有「从某个草稿的项目选择器添加」时才 `waitForProject`
   （3 秒）等它同步到本地 store（`:652-660`）；
4. 成功后 `openAddedProject`（`:2194-2196`）→ `openSyncedProject`（`:641-651`）→
   `handleNewThread(projectRef)`。

导航的两个条件：

- 只有用户还停留在提交时的页面才导航（`openSyncedProject` 比较
  `router.latestLocation.pathname`，`:646-650`）；期间用户已经离开，就不把他拽回来；
- 从 draft 的项目选择器添加时，目标是「原来的 draft 换到新项目」而不是新开草稿：
  `moveDraftToAddedProject` + 重新导航到 `/draft/$draftId`（`:629-640, 652-660`）。

`handleNewThread`（`apps/web/src/hooks/useHandleNewThread.ts:399-431`）只做客户端动作：
生成 `draftId` 和预分配 `threadId`，写 draft store，`router.navigate` 到
`/draft/$draftId`。没有建 thread / session 的 RPC。同一逻辑项目已有可复用的空草稿时
直接复用（`:284-368`）。

结果：project 已在 server 存在，但客户端只有一条临时草稿；默认侧边栏看不到项目行
（见 §3.4）。

## 2. 草稿的数据与持久化

### 2.1 store 与写盘配置

| 项 | 事实 | 证据 |
|---|---|---|
| store | zustand + `persist` | `apps/web/src/composerDraftStore.ts:2846-2861, 4598-4629` |
| key / version | `t3code:composer-drafts:v1` / `9` | `composerDraftStore.ts:119-120` |
| 存储介质 | `localStorage`；没有则退回内存 storage | `:133-134` |
| 写入节奏 | 300ms 防抖 | `:127, 218-234` |
| 版本处理 | 主 persist 路径带 `migrate`（旧字段名归一化，`normalizeCurrentPersistedComposerDraftStoreState`）；多标签合并读回时 version 不一致就当空 | `:146-156, 4602` |
| 多标签页 | 写前读回已存内容，与本标签上次写入的 baseline 做差量合并，避免互相覆盖 | `:173-216` |

### 2.2 持久化内容

`partializeComposerDraftStoreState`（`composerDraftStore.ts:2407-2547`）保留：

- `draftThreadsByThreadKey`：草稿会话，包括客户端 `threadId`、`projectId`、
  `environmentId`、branch / worktreePath / envMode / startFromOrigin、
  `runtimeMode`、`interactionMode`、`createdAt`、`promotedTo`、`worktreeRepositories`；
- `draftsByThreadKey`：prompt、attachments、files、terminalContexts、
  previewAnnotations、reviewComments、threadContexts、environmentContexts、replyTo、
  `modelSelectionByProvider`、`activeProvider`、`modelSelectionExplicit`、
  `runtimeMode`、`interactionMode`；
- `logicalProjectDraftThreadKeyByLogicalProjectKey`：逻辑项目 → 当前草稿，刷新后能回到
  同一条草稿；
- 全局 sticky 模型偏好（`stickyModelSelectionByProvider` 等）。

图片以 dataURL 直接进 localStorage（`PersistedComposerImageAttachment.dataUrl`，
`:254-261`）；单图进入草稿前会按预算压缩（`MAX_STASH_IMAGE_DATA_URL_CHARS = 1_300_000`，
`apps/web/src/lib/imageCompression.ts:28`）。

### 2.3 哪些草稿不落盘

- 会话条目只在满足任一条件时保留（`keptSessionKeys`，`:2413-2422`）：
  是该逻辑项目的「当前」草稿、正在 promotion、有用户内容、或有打开的 preview；
- composer 条目在「prompt/附件/上下文/模型/runtime 全空」时不写（`:2434-2451`）；
- 空草稿上遗留的模型种子会被剥掉（`stripLegacyModelSeedsFromEmptyDraftSessions`，
  `:2369-2392`）。

所以刚 Add Project 打开的空白草稿基本不产生持久化内容，但「项目 → 当前草稿」的映射会
保留，重开该项目时复用同一个 draftId/threadId。

### 2.4 生命周期

- 丢弃：`discardComposerDraft`（`apps/web/src/lib/discardComposerDraft.ts:18-44`）清
  draft/session，带 undo；
- 发送：`bootstrap.createThread` 的首条消息建 thread
  （`apps/web/src/components/chat/useComposerSend.ts:1587-1617`），
  成功后 finalize（`:1706-1713`）→ `finalizePromotedDraftThread` 删除草稿并记录
  redirect（`composerDraftStore.ts:3238-3255`）；
- 发送失败：`restoreFailedDraftThread` 把 `promotedTo` 置回 `null`，`threadId` 不变
  （`:4849-4865`）；
- promotion 监听：`subscribeDraftThreadPromotion`（`:4912` 起）等 server shell 到达后
  标记 promoting，hero 过渡结束后 finalize。

## 3. 侧边栏可见性

### 3.1 列表规则

- 草稿行由 `SidebarDraftBlock` 渲染在线程列表最上方（`Sidebar.tsx:3687-3700`）；
- `useSidebarDrafts`（`apps/web/src/components/sidebar/SidebarDraftBlock.tsx:219-261`）
  只列 `promotedTo == null` 且满足以下之一的条目，按 `createdAt` 倒序：
  - 有终端 label（`:249-254`），或
  - `composerDraftHasUserContent` 为真（`:253`）；
- 有用户内容的判定（`composerDraftStore.ts:487-505`）：prompt 非空、图片、files、
  persistedAttachments、terminalContexts、previewAnnotations、reviewComments、
  threadContexts、environmentContexts、replyTo 任一非空；
- 线程搜索激活时草稿全部隐藏（`Sidebar.tsx:1506`）；
- 行内展示：`SquarePen` 图标 + 项目 favicon + 项目名 + 预览
  （prompt 首行 → 附件数 → 终端 label），无障碍标签含 `Unsent draft`
  （`SidebarDraftBlock.tsx:69-207`）；
- 空状态判定用的也是实时内容（`Sidebar.tsx:1246-1263, 3497-3505`）。

### 3.2 打开的草稿用冻结快照（关键）

`useSidebarDrafts` 只在 `routeDraftId` 变化时采样一次当前草稿的 composer
（`SidebarDraftBlock.tsx:228-236`），之后：

- 当前 route 上的草稿用这份**冻结值**判断是否列出（`:251-252`）；
- 其它草稿才用实时 store（`:253`）。

设计意图写在注释里（`:219-222`）：

> Unsent drafts listed above the threads, newest first. The open draft keeps the row
> it had on arrival (frozen content), so its row and jump number stay put.

直接后果：

- 空草稿打开着 → 开始打字也不会出现行；切到别的 thread / 草稿 / 页面后才出现；
- 进入时已有内容的草稿 → 一打开就在列表里，但预览冻结；继续编辑（甚至清空）不更新，
  直到离开它；
- 例外是终端 label：实时读取，空草稿只要挂着终端就立即显示
  （`SidebarDraftBlock.tsx:249-254`；测试
  `SidebarDraftBlock.browser.test.tsx:107-144`）。

### 3.3 发送时原地替换

- promotion 时写入 `promotedTo`（`composerDraftStore.ts:3212-3237`）；
- 草稿行跳过 promoting 的 session（`SidebarDraftBlock.tsx:241`）；
- server thread shell 到达后，thread 行以 launching 状态出现
  （`Sidebar.tsx:1158-1166`、`usePromotingDraftThreadKeys`，
  `composerDraftStore.ts:4827-4835`）；
- 位置不变：注释与逻辑见 `Sidebar.tsx:1172-1175`（`routeKeyInPlace`）。

### 3.4 空项目与项目分组

- 项目分组来自 server project 记录（`apps/web/src/hooks/useSidebarProjectGroups.ts:14-48`），
  与 thread 数量无关；
- 但默认（`boringSidebarEnabled = false`，`packages/contracts/src/settings.ts:555`）是扁平行
  模式，列表里没有项目行，只有 thread 行；folder 模式才画项目文件夹，且
  `keepEmptyFolders` 只在「有 scope 过滤」或「pinned」时为真
  （`Sidebar.tsx:1416-1417`）；
- 所以刚 Add Project、草稿为空时，侧边栏不会出现该项目的行，也不会出现草稿行；若列表本
  来就没有任何 thread，空状态显示 `No threads yet`（`Sidebar.tsx:3497-3546`）。项目本身
  仍出现在项目 scope 下拉和命令面板里。

## 4. 与 New Thread 的关系

New Thread 和 Add Project 之后的新建草稿走同一条路径：`handleNewThread` →
`/draft/$draftId`（`useHandleNewThread.ts:399-431`）。首条消息才 create + spawn，见
[`new-thread-creation-t3-vs-zed.md`](new-thread-creation-t3-vs-zed.md)。

## 5. aacode 现状（对照）

- [`0008`](../decisions/0008-draft-thread-client-side-with-zed-timing.md) 已决定：草稿纯客户端、
  预分配 `threadId`、首条消息 create + spawn、失败回滚 `promotedTo`、删除时机照搬 Zed；
- 截至 2026-12-02，桌面端仍走 `ClientMethod::ThreadNew`
  （`packages/apps/desktop/src/threads.rs:211-234`），输入框草稿还只是文本；
  server 侧 `ThreadStore::create()` 现在只登记 `ThreadMetadata`（不 spawn、
  不建会话，`packages/apps/server/src/thread_store.rs:388-411`），会话在首次交互时
  懒打开；
  > 核实订正（2026-12-02）：本文与 [`0008`](../decisions/0008-draft-thread-client-side-with-zed-timing.md)
  > 早前写的「server 侧 `ThreadSlot::Pending` 仍在」**已被推翻**——全仓已无
  > `ThreadSlot` 类型，`thread_store.rs` 只剩 `ThreadHandle` / `ThreadSession` /
  > `ThreadMetadata` 与 `meta` 表；新建线程不再插入 pending 槽位。
- 也就是说：**T3 的 draft store / 侧边栏行 / promotion 三段都还没有对应实现**。

## 6. 未跟踪的边界

- localStorage 写入失败 / 总量 quota 的处理未见显式逻辑（只看到单图压缩预算），
  多图草稿的体积上限未核实；
- 本文事实只覆盖 `apps/web`（React 客户端）；desktop / mobile 是否复用同一 renderer
  未核实，不据此推断。
