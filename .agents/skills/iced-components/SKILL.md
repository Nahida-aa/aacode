---
name: iced-components
description: 在 aacode 桌面端定义/新增 iced 组件时读：什么时候用自由函数、什么时候用 struct builder、什么时候用「应用状态 + Message enum + view 函数」、什么时候实现 Widget trait；为什么不用 Component trait；业务状态与非业务（技术性）状态分别归谁持有。基于 iced 0.14/0.15-dev 与 iced-kit 源码事实，每条带 ref 标记。
---

# iced 组件定义方式（函数 vs 结构体 vs Widget）

> **维护状态**：核对日期 **2026-12-01**。每条事实都带来源标记 —— 本项目不锁定发布版，也可能用 fork，
> 所以 `[0.15-dev]` 与 `[kit]` 的 master 事实同样有效，但不能冒充 `[0.14]` 的事实。
>
> | 标记 | 来源 | 核对时的 ref |
> |---|---|---|
> | `[0.14]` | 本地 iced 官方仓库 `/home/aa/repos/ui_ls/learn_ls/iced`，tag `0.14.0` | `3997291f3`（2025-12-07）；发布包 `iced_widget` 0.14.2 中路径为 `src/lazy/component.rs` |
> | `[0.15-dev]` | 同一仓库的 `master` | `98bd48fe0`（2026-11-19），`Cargo.toml` 为 `0.15.0-dev` |
> | `[kit]` | `/home/aa/repos/ui_ls/learn_ls/iced-kit` | `master` `73de004`（2026-09-27），另有 tag `v0.1.0` |
> | `[ours]` | `aa-stack/packages/ui/aa_ui_iced` 与 aacode 桌面端 | 当前工作树 |
>
> `git describe` 在这些仓库的 master 上显示 `0.4.2-4969-...`：0.14.0 tag 不在 master 的祖先链上（发版从分支切），
> describe 退回最近可达 tag 0.4.2。**不代表 0.14.0 没发布** —— crates.io 上 `iced` 0.14.0（2025-12-07）、
> `iced_widget` 0.14.2（2025-12-11）都已发布。换 ref / fork 后按表更新对应行的 commit。
>
> 这份技能会过时。每次新增组件前核对；发现写错/过时立刻改，并在末尾「更新记录」追加一行。

## 一句话结论

**没有「只能用函数」或「只能用结构体」的规矩，按状态归属选：**

| 场景 | 用什么 | 例子 |
|---|---|---|
| 纯展示、无状态、参数少 | 自由函数返回 `Element` | `divider()`、`controls_group()`、`toast_overlay()`、`button(...)` |
| 纯展示、参数多/要链式配置 | struct builder + `into_element()`，并配同名自由函数 | `Divider::horizontal()`、`PopoverMenu`、`ThreadItem`、`Avatar`/`ColorPicker` |
| 有应用语义状态 + 自己的消息 | **应用状态 struct + Message enum + `view` 函数**，父级 `Element::map` | `ThreadSidebar`、`RightSidebar`、`SettingsUi`、`AgentPanel` |
| 真正自定义绘制/交互 | 实现 `Widget` trait + 同名工厂函数 | `Circle`、`CarouselViewport`、`Shimmer` |

**永远不要**用 `Component` trait（0.13 起 deprecated）。

## 为什么不用 `Component` trait

`[0.14]` 发布包 `iced_widget-0.14.2/src/lazy/component.rs:38-44`：

> components introduce encapsulated state and hamper the use of a single source of truth.
> Instead, leverage the Elm Architecture directly, or implement a custom widget.

即：它把状态封在组件里，破坏单一事实来源。`[0.15-dev]` master 的 `examples/component/` 是新增的；`[0.14]` tag 里没有，别把它的写法当 0.14 事实。

## iced 官方示例事实（tag 与 master 分开看）

- `[0.14]` `examples/todos/src/main.rs`（0.14.0 tag）：
  - 自由函数 helper：`view_controls()`（:387）、`loading_message()`（:443）、`empty_message()`（:447）、`icon()`（:461）。
  - 带自己消息的单元：`struct Task`（:279）+ `enum TaskMessage` + `Task::view(&self, i)`（:339），父视图 `task.view(i).map(Message::TaskMessage.with(i))`（:227 附近）。这就是「迷你 Elm 应用」模式。
- `[0.14]` `examples/custom_widget/src/main.rs`（0.14.0 tag）：`struct Circle` + `pub fn circle(radius) -> Circle` + `impl Widget for Circle` + `impl From<Circle> for Element`。
- `[0.15-dev]` master 新增 `examples/component/`（0.14 tag 没有）—— 用 `Component` trait，我们**不跟**（见上一节）。
- 结论：函数负责「画」，struct 负责「持有状态/承载消息」，`Widget` 负责「自定义布局与绘制」。

## iced-kit 的事实

`[kit]` `/home/aa/repos/ui_ls/learn_ls/iced-kit` master `73de004`：

- `src/widgets/mod.rs:1-12` 模块文档：组件同时以「同名自由函数」和「同名模块」提供，和 `iced::widget` 一致；`:55-147` 每个模块 re-export 一对（`avatar, Avatar`、`number_input, NumberInput`…）。
- 全仓库 `impl Component<` 数量为 **0**。
- 无状态包装：`switch()` / `spinner()` 返回 `Element`（`toggle.rs:20`、`spinner.rs:34`）。
- struct builder：`Avatar::new(...).diameter(...).into_element()`（`avatar.rs:58/97`）；`ColorPicker` 所有字段由调用方每帧传入（`color_picker.rs:183/237`）。
- 有应用语义状态时**调用方持有**：`CarouselState`（`carousel.rs:73`）、`MessageScrollerState`、`TableState`、`VirtualListState`。
- 纯技术性内部状态放 `tree.state.downcast_mut/ref::<State>()`（`carousel.rs:788/854`）或 `canvas::Program::State`（`spinner.rs:54-80`），不是应用数据。
  （这只是其中一种，完整分类见下一节。）

## 非业务（技术性）状态归谁持有 —— 不止 Tree / canvas

判断顺序：先问「这是业务数据吗？」—— 是：App state + Message enum + 自由 `view`；不是：按最窄的持有者选下表。
**不要**因为「技术状态」就一律塞 `tree.state`：全局资产缓存、跨分支共享态、Id/Task 都不是 Tree 能自然承载的。

| 持有者 | 事实（带来源标记） | 适合什么 |
|---|---|---|
| widget Tree / `canvas::Program::State` | `[kit]` `carousel.rs:788/854` `tree.state.downcast_mut::<ViewportState>()`、`spinner.rs:54-80` `Program::State`；`[0.14]` `examples/the_matrix/src/main.rs:47` `type State = RefCell<Vec<canvas::Cache>>` | 滚动位置、动画时钟、几何缓存 |
| widget struct 内的 `RefCell` / `Cell` | `[0.14]` `widget/src/markdown.rs:258` `last_styled_spans`、`qr_code.rs:392` `last_style`、`text_editor.rs:384/530/531` `Content(RefCell<_>)` / `last_theme` / `highlighter`、`widget/src/combo_box.rs:346` `inner: RefCell<_>`；`[0.15-dev]` `widget/src/combo_box.rs:329` `static VERSION: AtomicU64` | 重算昂贵、只在本 widget 内用的缓存；不进 App state |
| 模块全局 `LazyLock` / `OnceLock` | `[0.14]` `examples/gallery/src/civitai.rs:9` `static CLIENT: LazyLock<reqwest::Client>`；`[kit]` `dock/widget/tab_strip.rs:37` `static CLOSE_ICON: LazyLock<Handle>`、`motion.rs:63` `static REDUCE_MOTION: AtomicBool`；`[ours]` `icon.rs:102` 光栅缓存、`label.rs:94` 字体 | 一次构造、进程级共享或不可变的资产/连接池/开关；写注释说明为何不进 App |
| 调用方持有的 `Rc<RefCell<_>>` | `[kit]` `dock/widget/dock.rs:49-50` `dock_state` / `resolved_theme`、`tab_strip.rs:84` `overflow_ui` | 跨 widget 分支共享、但不属于业务数据的技术态 |
| 静态 `Id` 工厂 + `Task` | `[kit]` `setting/panel.rs:600` `scroll_to_group() -> Task<Message>`、`:618/627` `content_id()` / `group_id()`；`[ours]` `message_editor.rs:13` `id`、`settings_ui.rs:152` 等 Id 工厂 | 聚焦/滚动等命令式操作；Id 是 iced API 强制的技术身份 |

`[ours]` 的修正实例：`ListHeader` 原先收 `hovered: bool` builder 参数，调用方用 `on_enter`/`on_exit`
消息把它绕回 App state；现已改成整行一个 `button`，hover 底色由 `button::Status` 给出
（`list_header.rs::into_element`），与 `ThreadItem` / iced-kit list row 同款。这正是「技术态别当 builder
参数、别进 App state」的落地方式。相比之下 `ThreadItem.focused` / `TitleBar.focused` 是业务态
（选中 / 窗口焦点），不算技术态。

## 我们项目的对应写法

### 1. 无状态组件

```rust
// 简单 helper：自由函数
pub fn divider<'a, M: Clone + 'a>(theme: &'a AppTheme) -> Element<'a, M> { ... }

// 参数多、要链式配置：builder + into_element + 同名函数（iced-kit 风格）
let item = ThreadItem::new(theme, "")   // builder
    .title(title)
    .meta(meta)
    .padding(padding)
    .on_click(...);
```

已有实例：`aa_ui_iced::{Divider, PopoverMenu, ThreadItem, controls_group, toast_overlay}`。
这些组件**不持有应用状态**；主题、回调、数据都从参数传进来。

### 2. 有应用状态的组件（我们的主力模式）

```rust
// 组件自己的应用状态
pub struct ThreadSidebar { width: f32, groups: Vec<ProjectGroupInfo>, ... }

// 组件抛给宿主的意图，单独成 enum
pub enum Message { Toggle, ActivateThread(String), ... }

// 渲染是自由函数；on_message 把组件消息 map 成宿主消息
pub fn view<'a, M: Clone + 'a>(
    state: &'a ThreadSidebar,
    theme: &'a AppTheme,
    on_message: impl Fn(self::Message) -> M + 'a,
    ...
) -> Element<'a, M>
```

父级：`workspace.sidebar_views(..., |m| AppMessage::LeftSidebar(window_id, m), ...)`。
`on_message` 可能因每个按钮都要一份闭包而不 `Clone`，用 `Rc<dyn Fn(...)>` 共享。

已有实例：`ThreadSidebar`、`RightSidebar`、`SettingsUi`、`AgentPanel`。
`AgentPanel` 的 `&mut self.update()` 返回「要发送的文本」是允许的，等价于 todos 里的 `Task::update`；
面板实例本身由 `App` 的 `HashMap<session_id, AgentPanel>` 持有，状态所有权仍在应用层。

### 3. 什么时候实现 `Widget` trait

只有需要自定义 layout/draw（如叠加绘制、特殊命中区）时才做。技术性状态（滚动量、动画时钟、测量结果）按上一节的表格选持有者（`tree.state` 只是其一），**不要放业务数据**。我们的 `aa_ui_iced` 目前靠组合 iced 原生 widget 就够了，还没有自己实现 `Widget` 的组件。

## 判断清单（新增组件前过一遍）

1. 它需要业务状态吗？→ 需要：state struct + Message enum + 自由 `view`；不需要：自由函数或 builder。
2. 它要决定「点按钮之后干什么」吗？→ 组件只发意图，决策归宿主。
3. 它是否想用全局 store / Entity 藏**业务**数据？→ 不要；iced 没有那层间接。技术性全局资产/开关见上节，允许但要在代码里注明理由。
4. 是否想用 `Component` 把状态藏起来？→ 不要。
5. 参数超过 3~4 个且要链式配置？→ 用 builder + `into_element()`，顺手给个同名自由函数。
6. 纯技术状态（hover、滚动、动画、缓存、Id/Task）→ 按上节表格选持有者：Tree/canvas、widget `RefCell`、模块全局 `LazyLock`、`Rc<RefCell>` 或 Id 工厂；**不要**塞进业务 App 状态，也不要当 builder 参数从外部传进来。

## 更新记录

| 日期 | 改动 | 依据 |
|---|---|---|
| 2026-12-01 | 初版：iced 0.14 示例 / iced-kit / 本项目三套做法对照；明确不用 Component trait | iced 0.14.0 todos + custom_widget 示例；iced_widget component.rs:38；iced-kit widgets/mod.rs 与各组件；aacode 现有组件 |
| 2026-12-01 | 新增「非业务（技术性）状态归谁持有」五类；每条事实加 `[0.14]` / `[0.15-dev]` / `[kit]` / `[ours]` ref 标记；修正「技术态一律 Tree」的旧说法；清单第 3、6 条同步 | iced tag 0.14.0 (`3997291f3`) 与 master (`98bd48fe0`, 0.15.0-dev) 对照；iced-kit master `73de004`；crates.io `iced` 0.14.0 / `iced_widget` 0.14.2；aa_ui_iced 当前工作树 |
| 2026-12-01 | 把 `[ours]` 反例改写为已修正实例：`ListHeader` 的整行 hover 改由 `button::Status` 提供，删掉调用方 `ProjectHovered` 消息往返 | `aa_ui_iced/src/components/list_header.rs`；aacode `sidebar.rs` / `projects.rs` / `app.rs` |
| 2026-12-02 | 澄清「Zed 的 `ToastLayer` 技术状态在 iced 里归谁」：Zed `Entity<ToastLayer>` 的 `dismiss_timer`/`duration_remaining` 在 iced 里**等价物就是宿主 `update` 的 `Task::perform` + `Message::Dismiss(epoch)`**（见上表 Id/Task 一行），不是要把 `toast_overlay` 改成自定义 Widget 或把 timer 塞进 `tree.state`。`toast_overlay` 仍是无状态渲染函数，`ToastState` 仍属宿主技术状态；不要因为 Zed 有 layer 结构体就照搬 | Zed `toast_layer.rs:93-99/119/163/199`；iced 技能「核心模型」+ 本文件技术状态表；aacode `desktop/src/toast.rs` |
