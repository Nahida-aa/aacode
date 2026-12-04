# 0010 — 侧边栏数据：渲染时纯派生，不物化

## 状态

已实施（2026-12-04，经二次修正）。

## 背景

t3code 的侧边栏分组/行数据（`pinned` / `active` / `working` / `settled`、`projectFolders`）不是持久化字段，而是组件渲染时用一个纯函数从 atom 读到的 `threads` 现算（[Sidebar.tsx:580](/home/aa/repos/ade_ls/learn_ls/t3code/apps/web/src/components/Sidebar.tsx:580)），配合 atom 的结构共享避免无谓重渲染。

aacode 早期把这份数据物化成 `ThreadSidebar.groups`，由散落 12 处的 `rebuild_thread_groups()` 手动同步——这是多次「item 闪烁 / 标题闪一帧 / 先消失再出现」bug 的根源。另有 `apply_agent_capabilities` 把共享模型数据扇出到每个 `ThreadPanel`（新线程 panel 菜单为空），以及 `draft_text` 双份靠 `update_draft_text` 手动同步。

## 决策

**派生是渲染时的纯函数，不物化成组件字段，不在 update 里手动同步。**

- `Sidebar` trait 加关联类型 `ViewData`，`view` 方法接收 `&Self::ViewData`；`MultiWorkspace::sidebar_views` 把宿主传入的数据转发给两侧（`ThreadSidebar` = `Vec<ProjectGroupInfo>`，`RightSidebar` = `()`）
- `sidebar_view::derive_groups(&App) -> Vec<ProjectGroupInfo>` 是纯函数，`App::view` 渲染时调用一次，把结果传给 `sidebar_views`
- 删除 `ThreadSidebar.groups` / `set_groups()` / `groups()`，删除 `rebuild_thread_groups()` 及其 12 处调用
- `draft_text` 单一源在 `ThreadPanel.draft`；`derive_groups` 读一次写入行数据，删除 `update_draft_text` 同步补丁
- 面板共享模型数据集中到 `Connection::sync_panel_catalog()`，由 `App::update` 末尾调用（这是副作用，不放进纯派生）；删除 `apply_settings` / `refresh_model_groups` / `apply_agent_capabilities` 的扇出循环与 `open_thread` 的填充补丁
- 草稿转正对齐 t3code 两阶段：`pending_promoting_draft` 标记 → `ThreadCreated` finalize → 请求失败时恢复草稿为前台可编辑

## 取舍

- **中间过程**：曾引入 `ViewState` 字段 + `App::derive_view_model()`（update 末尾派生后写回 sidebar）。这是多余抽象——多一次 clone、并非 t3code atom 的等价物、view 从未读它。已删除。
- **每帧派生 O(n)**：`derive_groups` 在 `view` 里调用，n=线程数（小）。iced 的 `view(&self)` 本就是每帧纯函数，这正匹配 t3code「渲染时纯计算」；不做细粒度缓存/Lazy 版本号。
- **Element 生命周期**：`view_with_groups` 的 `groups: &[ProjectGroupInfo]` 用独立生命周期（不绑定返回的 `Element<'a>`）；内部只 clone 出 owned widget，不把 groups 引用留进 Element。这是之前误判为「iced 不支持」的点。
- **无法 1:1 复制 t3code atom 的依赖追踪**：iced 没有依赖追踪/失效传播，也不做结构共享；折中为整体重绘。

## 验证

每个迁移阶段 `cargo test --offline --workspace` 全绿（101 passed）。GUI 检查清单：侧栏分组/状态/草稿标题、模型菜单跨线程一致性、新线程发送失败回退、切项目/连接后无陈旧数据、无闪烁。
