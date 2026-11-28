---
name: iced-vs-gpui
description: 把 Zed 的 gpui 写法翻译成 iced 0.14 的对照表。设计 aacode 桌面端 UI、移植 Zed Thread/AcpThread/Workspace 概念、或纠结「iced 有没有 gpui 那个能力」时读。含 aa-term 已解决的现实问题（无绝对定位、侧边栏手柄、全局指针）。基于事实对照，不写取舍。
---

# iced vs gpui（把 Zed 经验翻译成 iced）

> **维护状态**：核对日期 **2026-11-29**。来源：Zed 本地克隆
> `/home/aa/repos/ide_ls/learn_ls/zed`、aa-term `/home/aa/repos/ide_ls/aa-term`、iced 0.14 源码。
>
> **这份对照会过时。每次移植 Zed 写法前核对；发现写错/过时立刻改，并在「更新记录」追加一行。**

## 维护规则

1. 写法拿不准时，先看 aa-term 的对应实现（它能编译），再回到本文件。
2. Zed 的 API 以本地克隆为准，不靠记忆。
3. 发现 Zed 新版本改了形状、或 iced 升级，立刻更新本文件。
4. 不确定的标「未验证」。

## 核心对照表

| 概念 | gpui（Zed） | iced 0.14 |
|---|---|---|
| 应用入口 | `gpui::Application::new().run(...)` | `iced::application(boot, update, view).subscription(...).run()` |
| 状态容器 | `Entity<T>` / `cx` / 全局 `Global` | 单个 `App` struct，无 Entity、无全局 context |
| 状态变更 | 任意处 `cx.update` / `cx.read` | **只能**经 `Message` → `update(&mut self, msg)` |
| 事件流 | `EventEmitter<T>` + `cx.subscribe` | `Subscription<Message>` + `Message` 枚举 |
| 异步 | `cx.spawn` 里直接改 entity | `update` 返回 `Task<Message>`，结果回送 |
| 视图 | `impl Render for T { fn render(...) }` | `fn view(&self) -> Element<'_, Message>` |
| 定位 | 绝对定位 / overlay / `anchor` | **只有 flow 布局**，无绝对定位 |
| 子组件通信 | `cx.emit` / `cx.subscribe` / Entity 共享 | `Element::map` 把子 Message 并进父 Message |
| 组件形态 | `Entity<T>` + `impl Render for T` + `cx` | struct（状态）+ Message enum + `view(state, theme, on_message)` 自由函数 |
| 组件状态 | 挂在 Entity 上，任何处 `cx.update` 可改 | 放组件 struct；`view(&self)` 只读，改必经 Message → 父 `update` |
| 组件复用 | Entity 共享 + `Box<dyn SidebarHandle>` | 泛型 `MultiWorkspace<S: Sidebar>`（无 Entity 间接，宿主需驱动组件操作） |
| 窗口装饰 | Zed 平台层自己处理（CSD/SSD、实时读 portal） | iced 用 `window::Settings { decorations: false }` + `aa_ui_iced::TitleBar` 自绘；不关就是双重标题栏 |
| 窗口按钮布局 | xdg-desktop-portal 实时读系统设置 | `WindowButtonLayout::read_from_system()` 启动时读一次，无实时订阅 |
| 侧边栏竖线 | CSD 下 sidebar `top(0)` + `border_r_1`，竖线**贯穿窗口最顶部到底部** | sidebar 与「标题栏+主区」列并排、sidebar 占 `height(Fill)`，竖线用 sidebar 内的 1px `rule`（不需要 Stack overlay） |
| 标题栏覆盖范围 | **只覆盖主区**：sidebar 自己画一段 `platform_title_bar_height` 的 header，用 sidebar 背景 | `column![title_bar, main]` 放进 `MultiWorkspace::layout` 的 main 槽；sidebar 自己的 header 等高同背景 |
| 侧边栏切换按钮 | Zed 用**两个按钮**：打开时 sidebar 底边最外侧（`sidebar-close-toggle`），关闭时 status bar 最外侧（`toggle-workspace-sidebar`）——都贴同一边，看起来位置不变 | aacode 最终采用 Zed 的**整体**方案（见下），不是 Stack overlay 单按钮 |
| **整体按钮位置不变** | MultiWorkspace `h_flex()` = `[sidebar(全高), column[title_bar, workspace]]`——标题栏**不横跨全宽**，是 workspace 列的第一个 child。最顶部左侧是 sidebar 自己的等高 header（sidebar 背景），竖线从 top(0) 越过顶部。sidebar 打开时标题栏隐藏那一侧窗口按钮（`show_left/right_controls`），sidebar header 用同组按钮；`apply_title_bar_insets` 的 `-inset/+pt/+pl` 保证像素位置不变 | `TitleBar::hide_left/right_controls` + sidebar header `controls_group`；**未验证**：aa-ui-iced 没搬 `apply_title_bar_insets`，像素是否真对齐要在真实窗口看。不要用 Stack overlay 只固定单个按钮 |
| 焦点 | `FocusHandle` | widget 自己管理（无等价全局机制） |
| 根（全局服务） | `AppState`（`Arc` + `set_global`，`main.rs:656`） | 无 Global；合进 `App` struct |
| 根（窗口 UI） | `MultiWorkspace`（Entity，`workspace.rs:2428`） | `App` + `MultiWorkspace::layout` 摆位；无 Entity |
| 状态命名 | `RunState` 等状态机加后缀，`Thread` 等实体不加 | **项目决定：都不加**，用文档注释说明「这是 iced 状态」 |
| 主题 | `cx.theme()` 环境取色 | 主题由 App 持有，`view` 显式传进去 |

## 现实问题：aa-term 怎么解决的

这些不是理论差异，是真实踩过的：

**1. 没有绝对定位**
Zed 的侧边栏手柄浮在内容边缘。iced 摆不进 flow 布局，aa-term 把 6px 手柄做成**真实布局空间**，并用主区底色涂掉，否则露出窗口底色成一条缝。
→ `packages/workspace/src/multi_workspace/mod.rs:235` 的 `layout(main_background, ...)`。

**2. 手柄拖拽丢事件**
iced 控件只在指针位于命中区时收事件，拖快就丢。aa-term 的做法：按下只发一条消息，之后由**全局指针事件**驱动。
→ `main.rs` 的 `sidebar_resize` 状态 + `on_window_event` / `on_mouse_event` subscription。

**3. 没有 `rem`**
标题栏高度按字号算：`title_bar_height()`（`main.rs:1772`）。

**4. 侧边栏类型**
Zed 用 `Box<dyn SidebarHandle>` + Entity 间接；aa-term 用泛型 `MultiWorkspace<S: Sidebar>`，因为 iced 没有 Entity 那层间接，且宿主需要在 trait 之外驱动侧边栏自己的操作（如「新建线程」）。
→ `multi_workspace/mod.rs` 模块头有逐条说明。

**5. 字体**
`Font` 只是描述，字体文件要单独注册；等宽字体必须注册整套字族，只给 Regular 会合成假粗体，终端列对不齐。
→ `main.rs:285`。

## 移植规则（Zed → aacode）

| Zed 的东西 | 我们怎么做 |
|---|---|
| `Thread` / `Thread.messages` | UI 不直接持有；只看 ACP `session/update` 投影出的 append-only `ThreadEntry` |
| `AcpThread.entries` | `acp_client::ThreadEntry`（我们的协议级条目，UI 唯一数据源） |
| `Workspace` / `MultiWorkspace` | 抄 aa-term 的 `workspace` crate（窗口壳 + 侧边栏布局） |
| `cx.emit(ThreadEvent::...)` | `Message::AcpEntry(ThreadEntry)`，由 subscription 从 channel 推来 |
| `impl Render for ThreadView` | `fn thread_view(&self, ...) -> Element<'_, Message>`，纯函数 |
| `Entity<Thread>` 跨处共享 | 不支持；状态放 `App` struct，经 Message 流转 |
| `prompt_id` / 迟到结果回写 | **不移植**。我们保持「已发请求不可变」，取消走协议级 `session/cancel` |

## 不要移植的东西（Zed 特有）

- `prompt_id` + 迟到工具结果写回冻结消息（我们选丢弃 + 协议级取消）
- ACP v1 legacy 兼容（`MessageIdentity::Legacy` 等）
- `Box<dyn SidebarHandle>` 那套 Entity 间接
- gpui 的全局 `cx` / `Global`（iced 里没有，硬仿会变成 god object）

## 与我们分层的对应

```text
Zed:  Thread ──→ AcpThread.entries ──→ UI
我们: acp_client ──→ ThreadEntry ──→ Message::AcpEntry ──→ App ──→ view
```

UI 永远只看 `ThreadEntry`（全量、append-only、压缩是标记），不看 agent 内部消息。这条对「自有 agent + 外部 agent」一视同仁很关键——和是不是 gpui 无关。

## 更新记录

| 日期 | 改动 | 依据 |
|---|---|---|
| 2026-11-29 | 初版；记录无绝对定位 / 手柄拖拽 / 字体等 5 个现实问题 | aa-term `main.rs` + `multi_workspace/mod.rs`；Zed 本地克隆 |
| 2026-11-29 | 补「两个根」对照；命名规则改为都不加 `State` 后缀 | Zed `main.rs:656` / `workspace.rs:2428`；项目决定 |
| 2026-11-29 | 补组件形态 / 组件状态 / 组件复用三行对照 | aa-term `sidebar/src/lib.rs`、`workspace/multi_workspace/mod.rs:86` |
| 2026-11-29 | 补窗口装饰 / 按钮布局两行对照 | aa-term `main.rs:1745`；aa-ui-iced `title_bar.rs` 模块头 |
| 2026-11-29 | 补侧边栏竖线对照（Zed CSD 贯穿 vs iced Stack 叠 rule） | Zed/aa-zed `sidebar.rs` 的 `Decorations::Client` + `border_r_1`；aacode `desktop/src/main.rs` |
| 2026-11-29 | **纠正**：标题栏只覆盖主区，sidebar 自画等高 header；删 Stack overlay 改 sidebar 内 rule | Zed `multi_workspace.rs:2178` + `sidebar.rs:7601/8250`；aa-zed `sidebar.rs:7947/7375` |
| 2026-11-29 | 补切换按钮对照：Zed 两个按钮 vs aacode 固定按钮（Stack overlay） | Zed `sidebar.rs:7715` + `status_bar.rs:253`；aacode `desktop/src/main.rs` |
| 2026-11-29 | **纠正**：Stack overlay 只固定单个按钮，不是 Zed 的整体方案。改为标题栏横跨全窗 + sidebar 打开时标题栏让位 + sidebar header 用同一 controls_group 画按钮，像素不变 | Zed `platform_title_bar.rs:36/351` + `sidebar.rs:7646`；aacode `c6e13a5` |
| 2026-11-29 | **再纠正**：标题栏并不横跨全窗——Workspace 自身 flex_col，title_bar 是其第一个 child；MultiWorkspace 把 sidebar 与 workspace 列并排。顶部左侧是 sidebar 等高 header，竖线越过顶部 | Zed `workspace.rs:10155` + `multi_workspace.rs:2249`；aacode `3adfa98` |
