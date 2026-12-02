# iced 0.15 迁移研究：改了什么 / 为什么 / 最佳实践

> 日期：2026-12-02
> 依据：本地 iced master 克隆 `/home/aa/.cargo/git/checkouts/iced-afb60379ad2cceb9/98bd48f`（rev `98bd48fe0`，version 0.15.0-dev）
> 目的：不通过「逐个消除编译错误」的试错，而是按 0.15 的设计意图一次性迁到正统写法。

## 1. 0.15 改了什么（源码事实）

### 1.1 `Element` / `Widget` 从 2 参数变 4 参数

- `iced::Element<'a, Message, Theme = crate::Theme, Renderer = crate::Renderer>`
  （`src/lib.rs:623`、`widget/src/lib.rs:176`）
- 便利 trait `iced::widget::Widget<Message, Theme = crate::Theme, Renderer = crate::Renderer>`
  扩展 core `Widget`，带默认 Theme/Renderer（`widget/src/lib.rs:186`）
- 官方所有示例的 `view()` 返回 `impl Widget<Message>`（`examples/*/src/main.rs`），
  而非 `Element`

### 1.2 helper 的 Theme 是泛型参数、无默认值

```rust
pub fn button<'a, Message, W, Theme>(content: W) -> Button<'a, Message, W, Theme>
where Theme: button::Catalog + 'a
```
（`widget/src/helpers.rs:639`）。同类：`container`（:240）、`text`（:744）、
`scrollable`（:586）、`text_input`（:1026）、`rule::horizontal<'a, Theme>`（`rule.rs:28`）。

但 `Button` struct 本身有默认：`Button<'a, Message, W = Element, Theme = crate::Theme>`
（`button.rs:71`）。官方 helper 包装示例 `padded_button` 返回 `Button<'_, Message, &str>`
（只写 3 个参数，Theme 走默认）——`examples/tour/src/main.rs:555`。

### 1.3 `Widget` trait 重构（`core/src/widget.rs:40`）

- `children()` / `size_hint()` 移除；`diff()` 直接建 `tree.children`
- `layout()` 不再返回 `layout::Node`，改为写入 `tree.size` / `tree.children[i].translation`
- `layout::Node` 被 `Layout` 取代（`core/src/layout.rs`）
- `Overlay::layout()` 移除；布局在 `Widget::overlay()` 里做，
  `overlay()` 返回 `Vec<overlay::Element>` 且多 `window: Size` 参数
- `Overlay::draw()` 去掉 `layout` 参数
- `Clipboard` 从 `Widget::update` 移除
- `Event` 改为按引用传（`CHANGELOG` "Mutable Widget Methods" #3038）

### 1.4 Catalog 体系

每个 widget 的样式由 `Catalog` trait 提供（如 `button::Catalog`，`button.rs:565`
`impl Catalog for Theme`）。`.style(closure)` 通过
`Theme::Class<'a>: From<StyleFn<'a, Theme>>` 工作（button.rs:190）。

### 1.5 Renderer type-driven fallback

`iced::Renderer = iced_renderer::Renderer`，随 feature 变成
`fallback::Renderer<iced_wgpu::Renderer, iced_vello_cpu::Renderer>`
（`renderer/src/lib.rs:24-28`，#2351）。

## 2. 为什么这么改

- **Theme/Renderer 泛型化**：让 iced 本身不绑定具体主题和渲染器。库使用者可以
  自定义 Theme（实现各 widget 的 Catalog）在编译期获得类型安全；渲染器由 feature
  组合静态决定（type-driven fallback），避免运行时 vtable。
- **Widget trait 可变方法**：把 `layout`/`diff` 改成写 tree，使布局结果进入 widget state，
  便于增量布局、lazy widget、overlay 统一测量（正是 `popover`/`tooltip` 需要的真实 bounds）。
- **Catalog**：把样式从「闭包直接画」升级为「主题可替换的 class 系统」，支持
  `class(Box<dyn StyleFn>)`、`Class` 命名样式、样式复用与主题切换（如 `Themer` widget）。

## 3. 最佳实践（官方写法）

1. 组件函数返回 `impl Widget<Message>`（`Widget` 便利 trait 带默认 Theme/Renderer），
   让 helper 的泛型从返回类型推断；或返回 `Element<'a, Message>`（同样带默认）。
2. 自定义 Widget 实现 core `Widget`，Theme/Renderer 用泛型参数，由调用点决定。
3. 自定义 Theme 要实现所用 widget 的 `Catalog` trait（`impl button::Catalog for MyTheme` 等）。
4. helper 包装示例：`fn padded_button<M>(label: &str) -> Button<'_, M, &str>`（只写 W，Theme 默认）。

## 4. 我们当前的问题（根因，不是症状列表）

- aa_ui_iced 用 `aa_theme_iced::Theme`（独立 struct）**只作取色参数**，
  而 `Element` 的 Theme 是 `iced::Theme`——处于「半吊子」：既没让 AppTheme 实现 Catalog，
  也没完全依赖 iced::Theme 的默认推断。
- 大量 `.into()` 到 `Element<'a, Message>` 时，helper 的 Theme/W/Renderer 泛型
  无法从 context 推断（尤其 `Row<W>` 的 W 是推断变量、`Container<Element>` 的 Renderer），
  报 `From<Row<Container<...>>>` 不满足。
- 我此前的尝试（Element 别名、helper 包装、显式泛型、iced_core 统一）都是
  「快速消错」，没有解决「Theme 到底是谁」这个设计问题，所以错误数在 140–153 波动。

## 5. 一次性正统迁移方案

**选定方案：以 `iced::Theme` 作为唯一 Widget Theme；`aa_theme_iced::Theme` 退化为取色器**

理由：aa_theme 本质是一张语义颜色表（`colors()` 返回 `text_muted` 等），
不是一套需要被 widget 查询的样式 catalog；让它实现十几个 Catalog 是把取色器硬塞成主题系统，
成本高且无收益。全部统一用 `iced::Theme` 后，helper 的默认 Theme 生效，泛型推断恢复正常。

步骤（按依赖顺序，不按错误列表）：
1. **类型层**：crate 根 `pub type Element<'a, Message> = iced::Element<'a, Message, iced::Theme>`
   （已做）；所有组件函数签名统一用它（已做）。
2. **自定义 Widget**（已完成 3 个）：按 §1.3 重写 impl；将其 Theme 参数固定为 `iced::Theme`
   以与 Element 一致；overlay 在 `Widget::overlay()` 里 layout 后构造 `Layout`。
3. **helper 调用**：按 §3.4 给helper 包装函数返回类型写出 `Button<'_, M, W>` /
   `Text<'a>` / `Container<'_, W>`（Theme 走默认），组件改用这些包装（而非裸 `iced::widget::*`），
   使推断有锚点。
4. **容器变量**：`row![]` / `column![]` 的 W 推断不出来时，给变量标注
   `Row<Element<'a, Message>>` / `Column<Element<'a, Message>>`（Element 就是 Widget，满足 W: Meta）。
5. **style 闭包**：`.style(move |_, status| ...)` 的返回类型写 `button::Style`，
   Theme 由 helper 默认参数提供；`text_input::Style` 的 `icon` 字段已移除，对照 0.15 Style 定义改。
6. **验证**：`cargo check -p aa_ui_iced` → `cargo check -p acp_ui`（aacode）→ 全 workspace test。

## 6. 不做的事

- 不让 `aa_theme_iced::Theme` 实现 Catalog（它只是取色器，不是主题系统）。
- 不引入 iced-kit（Theme 类型不同、定位更粗）。
- 不回退 git 源（用户要求 git 源 + 未来 fork）。
