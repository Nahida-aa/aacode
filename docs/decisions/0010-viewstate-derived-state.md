# 0010 — ViewState：iced 下 t3code atom 的等价物

## 状态

已实施（2026-12-04）。

## 背景

t3code 用 `effect/reactivity` 的 atom 从 server snapshot 派生视图数据：单点真相源、依赖追踪、手写结构共享，组件用 `useAtomValue` 读。aacode 早期没有等价机制，导致：

- `rebuild_thread_groups()` 散落 12 处手动调用，每次都全量重建侧边栏视图模型，是多次「item 闪烁 / 标题闪一帧 / 先消失再出现」bug 的根源
- `apply_agent_capabilities` 把共享的模型数据扇出到每个 `ThreadPanel`，新线程 panel 创建时模型菜单为空
- `draft_text` 双份（`ThreadPanel.draft` + `ThreadMetaView.draft_text`），靠 `update_draft_text` 手动同步

## 决策

iced 的 `view(&self) -> Element<'a>` 是每帧重建的纯函数，无依赖追踪、无失效传播、`Element` 生命周期借用受限，无法实现 atom store / `Rc<RefCell>` 自动重绘 / 外部触发 `Component::State` 重建。

采用 **Elm 单向流 + 集中派生**：

- 唯一真相源是 `App` 的 server 快照字段（`projection.shell()` / `server_config()` / `Threads` 中的会话真相字段）
- `App::derive_view_model()` 是唯一派生入口，在 `App::update` 末尾（及 boot 缓存恢复后）调用一次，生成只读 `ViewState`
- `view` 只读 `ViewState`，零派生
- `rebuild_thread_groups()` 的 12 处调用删除，侧边栏 `groups` 由 `derive_view_model` 写回（唯一写入点）
- 面板共享模型数据集中到 `Connection::sync_panel_catalog()`，由 `derive_view_model` 调用；删除 `apply_settings` / `refresh_model_groups` / `apply_agent_capabilities` 的扇出循环与 `open_thread` 的填充补丁
- `draft_text` 单一源在 `ThreadPanel.draft`，`derive_view_model` 读一次写入 `ViewState.groups`，删除 `update_draft_text`

草稿转正对齐 t3code 两阶段：`pending_promoting_draft` 标记 → `ThreadCreated` finalize → 请求失败时恢复草稿为前台可编辑。

## 取舍

- **无依赖追踪**：改为 update 末尾全量派生 O(n)，n=线程数（小），可接受
- **不做 Lazy 版本号**：避免维护版本号的心智负担；若将来性能瓶颈再引入
- **无法 1:1 复制 t3code 细粒度重渲染**：iced 下折中为整体重绘
- **`ViewState` 必须存于 `App` 字段**：`view` 借 `&self`，不能返回借用局部状态的 Element

## 验证

每个迁移阶段 `cargo test --offline --workspace` 全绿（P0-P4 均 101 passed）。GUI 检查清单：侧栏分组/状态/草稿标题、模型菜单跨线程一致性、新线程发送失败回退、切项目/连接后无陈旧数据、无闪烁。
