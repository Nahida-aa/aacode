---
name: iced-components
description: 在 aacode 桌面端定义/新增 iced 0.14 组件时读：什么时候用自由函数、什么时候用 struct builder、什么时候用「应用状态 + Message enum + view 函数」、什么时候实现 Widget trait；为什么不用 Component trait。基于 iced 0.14 示例与 iced-kit 源码事实。
---

# iced 组件定义方式（函数 vs 结构体 vs Widget）

> **维护状态**：核对日期 **2026-12-01**。来源：iced 0.14.0 官方示例（本地 iced 仓库 `0.14.0` tag）、
> `iced_widget-0.14.2/src/lazy/component.rs`、`/home/aa/repos/ui_ls/learn_ls/iced-kit`、aacode/aa-term 实际代码。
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

`iced_widget-0.14.2/src/lazy/component.rs:38-44`：

> components introduce encapsulated state and hamper the use of a single source of truth.
> Instead, leverage the Elm Architecture directly, or implement a custom widget.

即：它把状态封在组件里，破坏单一事实来源。0.14 例子里 `examples/component/` 是 0.15 master 才有的，0.14 tag 里没有。

## iced 0.14 官方示例事实

- `examples/todos/src/main.rs`（0.14.0 tag）：
  - 自由函数 helper：`view_controls()`（:387）、`loading_message()`（:443）、`empty_message()`（:447）、`icon()`（:461）。
  - 带自己消息的单元：`struct Task`（:279）+ `enum TaskMessage` + `Task::view(&self, i)`（:339），父视图 `task.view(i).map(Message::TaskMessage.with(i))`（:227 附近）。这就是「迷你 Elm 应用」模式。
- `examples/custom_widget/src/main.rs`（0.14.0 tag）：`struct Circle` + `pub fn circle(radius) -> Circle` + `impl Widget for Circle` + `impl From<Circle> for Element`。
- 结论：函数负责「画」，struct 负责「持有状态/承载消息」，`Widget` 负责「自定义布局与绘制」。

## iced-kit 的事实

`/home/aa/repos/ui_ls/learn_ls/iced-kit`：

- `src/widgets/mod.rs:1-12` 模块文档：组件同时以「同名自由函数」和「同名模块」提供，和 `iced::widget` 一致；`:55-147` 每个模块 re-export 一对（`avatar, Avatar`、`number_input, NumberInput`…）。
- 全仓库 `impl Component<` 数量为 **0**。
- 无状态包装：`switch()` / `spinner()` 返回 `Element`（`toggle.rs:20`、`spinner.rs:34`）。
- struct builder：`Avatar::new(...).diameter(...).into_element()`（`avatar.rs:58/97`）；`ColorPicker` 所有字段由调用方每帧传入（`color_picker.rs:183/237`）。
- 有应用语义状态时**调用方持有**：`CarouselState`（`carousel.rs:73`）、`MessageScrollerState`、`TableState`、`VirtualListState`。
- 纯技术性内部状态放 `tree.state.downcast_mut/ref::<State>()`（`carousel.rs:788/854`）或 `canvas::Program::State`（`spinner.rs:54-80`），不是应用数据。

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

只有需要自定义 layout/draw（如叠加绘制、特殊命中区）时才做。技术性状态（滚动量、动画时钟、测量结果）放 `tree.state`，**不要放业务数据**。我们的 `aa_ui_iced` 目前靠组合 iced 原生 widget 就够了，还没有自己实现 `Widget` 的组件。

## 判断清单（新增组件前过一遍）

1. 它需要业务状态吗？→ 需要：state struct + Message enum + 自由 `view`；不需要：自由函数或 builder。
2. 它要决定「点按钮之后干什么」吗？→ 组件只发意图，决策归宿主。
3. 它是否用了全局/Entitiy/store？→ 不要用；iced 没有那层间接。
4. 是否想用 `Component` 把状态藏起来？→ 不要。
5. 参数超过 3~4 个且要链式配置？→ 用 builder + `into_element()`，顺手给个同名自由函数。
6. 纯技术状态（hover、滚动、动画）→ 交给 iced 的 widget Tree / canvas Program，不要塞进 App 状态。

## 更新记录

| 日期 | 改动 | 依据 |
|---|---|---|
| 2026-12-01 | 初版：iced 0.14 示例 / iced-kit / 本项目三套做法对照；明确不用 Component trait | iced 0.14.0 todos + custom_widget 示例；iced_widget component.rs:38；iced-kit widgets/mod.rs 与各组件；aacode 现有组件 |
