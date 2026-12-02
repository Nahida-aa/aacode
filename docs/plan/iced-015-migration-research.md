# iced 0.15 迁移研究：改了什么 / 为什么 / 最佳实践

> 日期：2026-12-02
> 依据：本地 iced master 克隆 `/home/aa/.cargo/git/checkouts/iced-afb60379ad2cceb9/98bd48f`（rev `98bd48fe0`，version 0.15.0-dev）
> 目的：不通过「逐个消除编译错误」的试错，而是按 0.15 的设计意图一次性迁到正统写法。

## 1. 0.15 改了什么（源码事实）

### 1.1 `Element` 的 4 参数默认值没变；0.15 新增带默认值的 `Widget` 便利 trait

- `iced::Element<'a, Message, Theme = crate::Theme, Renderer = crate::Renderer>`
  （`widget/src/lib.rs:178`；`iced::Element` 在 `src/lib.rs:670` re-export）。
  0.14 已经是这 4 个参数 + 默认值，不是 0.15 新增的。
- 0.15 新增便利 trait `iced::widget::Widget<Message, Theme = crate::Theme, Renderer = crate::Renderer>`，
  扩展 core `Widget`（core 的 `Widget<Message, Theme, Renderer>` 仍无默认值）
  （`widget/src/lib.rs:186`）。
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
- 每个 widget 的 `From<W> for Element` impl 被移除（0.14 的 `Row`/`Column`/`Container`
  等都有，见 `iced_widget-0.14.2/src/row.rs:346`）；擦成 `Element` 统一改用
  `Widget::boxed()`（`core/src/widget.rs:152`、`widget/src/lib.rs:337`）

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
5. 具体 widget 擦成 `Element` 用 `.boxed()`；0.15 已移除每个 widget 的
   `From<W> for Element`，`.into()` 不再可用（不是 Theme 推断问题）。

## 4. 我们当前的问题（根因，不是症状列表）

- aa_ui_iced 用 `aa_theme_iced::Theme`（独立 struct）**只作取色参数**，
  而 `Element` 的 Theme 是 `iced::Theme`。这不是推断问题：`Element` 的默认 Theme
  本来就是 `iced::Theme`，迁移前 `git grep` 也确认没有任何
  `Element<..., aa_theme_iced::Theme>`。需要解决的只是设计问题：明确选
  `iced::Theme` 作为唯一 Widget Theme。
- 迁移时大量 `.into()` 报 `From<Row<Container<...>>>` 不满足，**主因是 0.15
  移除了每个 widget 的 `From<W> for Element` impl**（§1.3），与 Theme 推断无关；
  即使 Theme/W/Renderer 全部具体，`.into()` 也会失败。修法是 `.boxed()`。
- 次因才是某些中间表达式（如未标注的 `let mut row = row![]`）的 W/Renderer
  仍是推断变量，需要给容器标注 `Row<Element<...>>` 或尽早 `.boxed()`。
- 我此前的尝试（Element 别名、helper 包装、显式泛型、iced_core 统一）都是
  「快速消错」；其中 Element 别名尤其没必要——0.15 的 `Element` 已经默认
  `Theme = iced::Theme`，再写一遍不提供任何额外推断锚点。

## 5. 一次性正统迁移方案

**选定方案：以 `iced::Theme` 作为唯一 Widget Theme；`aa_theme_iced::Theme` 退化为取色器**

理由：aa_theme 本质是一张语义颜色表（`colors()` 返回 `text_muted` 等），
不是一套需要被 widget 查询的样式 catalog；让它实现十几个 Catalog 是把取色器硬塞成主题系统，
成本高且无收益。全部统一用 `iced::Theme` 后，`Element` / `Widget` 的默认参数与
组件签名里的具体类型就能给 helper 的 Theme 提供唯一锚点。

步骤（按依赖顺序，不按错误列表）：
1. **类型层**：直接使用 `iced::Element<'a, Message>`（0.15 已默认
   `Theme = iced::Theme`），crate 根最多 `pub use iced::Element;`；
   不要再声明一个重复 Theme 的本地别名。
2. **自定义 Widget**（已完成 3 个）：按 §1.3 重写 impl；将其 Theme 参数固定为 `iced::Theme`
   以与 Element 一致；overlay 在 `Widget::overlay()` 里 layout 后构造 `Layout`。
3. **helper 调用**：按 §3.4 给helper 包装函数返回类型写出 `Button<'_, M, W>` /
   `Text<'a>` / `Container<'_, W>`（Theme 走默认），组件改用这些包装（而非裸 `iced::widget::*`），
   使推断有锚点。
4. **容器变量**：`row![]` / `column![]` 的 W 推断不出来时，给变量标注
   `Row<Element<'a, Message>>` / `Column<Element<'a, Message>>`（Element 就是 Widget，满足 W: Meta）；
   不同 widget 类型擦成 `Element` 用 `.boxed()`，不要再用 `.into()`。
5. **style 闭包**：`.style(move |_, status| ...)` 的返回类型写 `button::Style`，
   Theme 由 helper 默认参数提供；`text_input::Style` 的 `icon` 字段已移除，对照 0.15 Style 定义改。
6. **验证**：`cargo check -p aa_ui_iced` → `cargo check -p acp_ui`（aacode）→ 全 workspace test。

## 6. 不做的事

- 不让 `aa_theme_iced::Theme` 实现 Catalog（它只是取色器，不是主题系统）。
- 不引入 iced-kit（Theme 类型不同、定位更粗）。
- 不回退 git 源（用户要求 git 源 + 未来 fork）。
