---
name: iced
description: iced 0.14 的实际 API 与本项目惯例。写或改 aacode 桌面端的 iced 代码前必读：Application 是函数式构建器（不是 trait）、boot/update/view/subscription 签名、Task/Subscription、组件化（struct+Message+view 函数）、Element::map、flow layout 限制、侧边栏拖拽与字体注册。参考本地 aa-term 实例。
---

# iced 0.14（本项目桌面端）

> **维护状态**：iced `0.14.0`，核对日期 **2026-11-29**，来源：本地 iced 源码
> `~/.cargo/registry/src/*/iced-0.14.0/src/application.rs` + `aa-term` 实例。
>
> **这个技能会过时。每次用它之前都要核对，发现错或版本变了立刻改本文件，并在「更新记录」追加一行（日期 + 改了什么 + 依据）。**

## 维护规则（必读）

1. **写 iced 代码前**：先核对本文件的「精确签名」与本地 iced 源码一致；不一致以源码为准，并更新本文件。
2. **每次踩坑/纠正**：只要发现本文件写错或过时，立刻改，不要只在心里记住。
3. **版本变化**：iced 升级时，整份重核一遍；`application.rs` 是最权威的来源。
4. **来源优先顺序**：本地 iced crate 源码 > aa-term 能编译的代码 > 本文件 > 记忆。
5. **不确定的写「未验证」**，不要猜。猜错比留空更贵。

## 最重要的纠正（记录过的错误）

- ❌ 曾认为 `iced::Application` 是 trait，aa-term 里是 `impl iced::Application for App`。
- ✅ iced 0.14 **没有这个 trait**。入口是函数式构建器：
  `iced::application(App::boot, App::update, App::view)`，再 `.subscription(...)` 等。
  aa-term 实际写法在 `packages/aa_term/src/main.rs:276`。

## 核心模型（Elm 架构）

```text
state (App struct)
   │  view(&self) -> Element<Message>       纯函数，从 state 声明式构造 UI
   ▼
Message ──update(&mut self, msg)→ Task<Message>   唯一的状态变更入口
   ▲                                  │
   │                                  └─ 异步执行完，结果变成新 Message 回送
   │
Subscription ── 持续事件源（键鼠/窗口/定时器/channel）→ Message
```

**所有状态变更都必须经过 Message**。不要在 `view` 里改状态，不要在 widget 回调里直接写 state。

## 精确签名（已核对 iced 0.14 源码）

```rust
fn main() -> iced::Result {
    iced::application(App::boot, App::update, App::view)
        .title("...")
        .window(window_settings)
        .subscription(App::subscription)
        .default_font(ui_font())
        .run()
}

impl App {
    fn boot() -> (Self, Task<Message>)                       // application.rs:535 BootFn
    fn update(&mut self, message: Message) -> Task<Message>  // :598 UpdateFn
    fn view(&self) -> iced::Element<'_, Message>             // :623 ViewFn
    fn subscription(&self) -> Subscription<Message>          // 由 .subscription() 注册
}
```

- `Message` 必须 `Send + 'static`（`application.rs:79`）。
- `boot` 返回 `(State, Task<Message>)`，可以 `Task::none()`。
- `update` 返回 `Task<Message>`；不需要副作用时 `Task::none()`。
- `view` 返回 `Element<'a, Message>`（默认 Theme/Renderer 可省略泛型参数）。

## 把异步事件变成 Message

两种工具，别搞混：

| | 用途 | 生命周期 |
|---|---|---|
| `Task<Message>` | 一次性副作用：`update` 里 spawn，完成后回送一个 Message | 有限 |
| `Subscription<Message>` | 持续事件源：键盘、窗口、定时器、channel 收消息 | 长期，直到断开 |

aa-term 的 `subscription`（`main.rs:1221`）：

```rust
Subscription::batch([
    pty_events(),
    iced::event::listen_with(on_window_event),
    iced::event::listen_with(on_key_event),
    iced::event::listen_with(on_mouse_event),
    iced::time::every(CURSOR_BLINK).map(|_| Message::BlinkTick),
])
```

**外部异步流（如 ACP entry channel）的标准接法**：写一个自定义 subscription，从 `mpsc::UnboundedReceiver` 收消息并 `.map(Message::AcpEntry)`；不要在 `view` 或 widget 回调里直接 `try_recv`。

## 子 UI 的消息映射

iced 没有穿透式事件冒泡。子组件的 `Message` 用 `Element::map` 转成父消息：

```rust
// aa-term workspace/multi_workspace/mod.rs:235
pub fn layout<'a, Message: Clone + 'a>(
    &'a self,
    theme: &'a AppTheme,
    main: Element<'a, Message>,
    main_background: iced::Color,
    on_resize_start: Message,
    on_reset_width: Message,
    map: impl Fn(S::Message) -> Message + 'a,
) -> Element<'a, Message>
```

侧边栏自己 `view` 出 `Sidebar::Message`，`MultiWorkspace::layout` 用 `map` 并进宿主的 `Message`。

## 组件化：struct（状态）+ Message enum + view 函数

> 更完整的「函数 / struct builder / 应用状态组件 / Widget trait 怎么选」对照见
> `.agents/skills/iced-components/SKILL.md`（含 iced 0.14 示例与 iced-kit 事实）。

aa-term 的实际做法（`packages/sidebar/src/lib.rs`），可直接照抄：

```rust
// 1. 组件自己的状态放组件 struct，不放 App
pub struct Sidebar {
    width: f32,
    default_width: f32,
    contents: SidebarContents,
    renaming: Option<RenamingEntry>,  // 行内重命名：字符串 + id
}

// 2. 组件抛出的消息单独成 enum
pub enum SidebarMessage {
    CreateNewThread, ActivateEntry(ThreadId), ShowContextMenu(ThreadId),
    RenameInput(String), RenameCommit, RenameCancel,
}

// 3. 渲染是自由函数：state + theme + 消息映射 → Element
pub fn view<'a, Message: Clone + 'a>(
    state: &'a Sidebar,
    theme: &'a AppTheme,
    on_message: impl Fn(SidebarMessage) -> Message + 'a,
) -> Element<'a, Message>
```

要点：

- **状态归属按「谁的知识」判**：宽度上下限是侧边栏的知识 → 放 `Sidebar`；主题归 app 所有 → 显式传参，组件不持有。
- **组件只报意图，不自己决策**：右键行时组件只发 `ShowContextMenu(ThreadId)`；菜单内容、鼠标位置都归宿主（源码注释 `:307`）。这样组件不依赖 store / 其他面板。
- **`on_message` 可能要 `Clone`**：每个按钮都要一份闭包，而 `Fn` 不一定 `Clone`；aa-term 用 `Rc<dyn Fn(SidebarMessage) -> Message>` 共享一份（`sidebar/src/lib.rs:323`）。
- **契约用 trait 时带关联 Message 类型**：`workspace::Sidebar { type Message; fn view(&self, theme) -> Element<Self::Message>; fn width/set_width/side() }`（`multi_workspace/mod.rs:86`）。宿主用 `MultiWorkspace<S: Sidebar>` 泛型，**不是** `Box<dyn Sidebar>`——iced 没有 Entity 那层间接，且宿主需要在 trait 之外驱动组件自己的操作（如新建线程）。
- 无绝对定位，所以组件不能自己贴边/浮层；位置由父布局决定。
- **拖拽手柄：用 `Stack` overlay，不占布局空间、不画背景**（gpui 是 sidebar 的
  `absolute().right(-3px)` child）。iced 没有 absolute，`Stack` 是等价物：
  底层放 `[sidebar, main, right]`，上层叠一个**透明** `mouse_area(width=6px)` 到
  sidebar 边缘，只捕获鼠标 + `interaction(ResizingHorizontally)` 光标。
  竖线由 sidebar 自己画（`border_r_1` 等价的 1px `rule`），手柄盖在上面但不挡视线。
  **不要**把手柄当真实布局空间再用色块模拟两侧背景——分割线两侧背景本就不同
  （sidebar `surface_background`、主区 `background`、主区顶部 `title_bar_background`），
  同一侧不同高度还不同，色块模拟永远对不齐。透明 overlay 让下面的真实背景直接透出来。
  按下只发消息，之后由全局指针事件（`event::listen_with`）驱动——iced 手柄控件只在
  指针位于命中区时收事件，拖快会丢。双击复位宽度。宽度在组件 `set_width` 里 clamp
  到 `THREADS_LIST_MIN/MAX_WIDTH`（200/800，Zed 同值）。
- **两侧类型可以不同**：aacode 的 `MultiWorkspace<L, R>` 用两个泛型，左侧真实线程列表、
  右侧占位。`layout(theme, main, map_left, map_right)` 分别映射两种 `Sidebar::Message`；
  两个 `Fn` 都不能 `Clone`，各用一份 `Rc` 共享（与 aa-term 单侧同款）。

不要做的事：给每个组件都建一个 `Entity` 式的全局 id（iced 没有）；把菜单/权限决策塞进组件；让组件直接读 app 全局状态。

## 布局限制（与 gpui 的关键差别）

- **只有 flow 布局**：`row` / `column` / `container` 嵌套，**没有绝对定位 / overlay**。
- 后果：Zed 那种浮在内容边缘的侧边栏手柄，iced 摆不进布局。aa-term 的做法是把 6px 手柄做成**真实布局空间**，并用主区底色填缝（`multi_workspace/mod.rs:235` 的 `main_background` 注释）。
- **拖拽要用全局指针事件**：手柄控件只在指针位于命中区时才收到事件，拖快会丢。aa-term 按下时只发一条消息，之后由全局指针事件驱动（`main.rs` 的 `sidebar_resize`）。
- 没有 `rem`：尺寸按字号算（如 `title_bar_height()`）。

## 项目实例（aa-term，路径 `/home/aa/repos/ide_ls/aa-term`）

| 关注点 | 位置 |
|---|---|
| 入口 / boot / 窗口 / 字体 | `packages/aa_term/src/main.rs:273` |
| `App` 状态 | `main.rs:108` |
| `Message` 枚举 | `main.rs:206` |
| `update` | `main.rs:458` |
| `subscription` | `main.rs:1221` |
| `view` | `main.rs:1232` |
| 侧边栏布局 + 手柄 | `packages/workspace/src/multi_workspace/mod.rs:235` |
| `Sidebar` trait（泛型，不是 `Box<dyn>`） | 同文件 `:86` |

aa-term 已改为依赖 aa-stack 的 `aa_ui_iced` / `aa_theme_iced` / `aa_ui_core` / `aa_theme_core`（本地 path），**不再依赖 gpui_learn**。

## 自绘标题栏（CSD）必须关系统装饰

`aa_ui_iced::TitleBar` 是**自绘窗口框架**，不是系统标题栏。用了它就必须：

```rust
.window(window::Settings { decorations: false, ..Default::default() })
```

否则窗口管理器画一层系统标题栏 + 我们画一层，变成**双重标题栏**。
aa-term `main.rs:1745` 同款，并有测试断言 `!window_settings().decorations`。

窗口按钮位置**不要硬编码** `WindowButtonLayout::linux_default()`：
`aa_ui_iced::WindowButtonLayout::read_from_system()` 会读 KDE `~/.config/kwinrc` 的
`ButtonsOnLeft/Right`、GNOME `org.gnome.desktop.wm.preferences button-layout`，
兜底才是 `linux_default()`（全在右）。
- 只在 `boot` 读一次存进 App，别在 `view` 里每帧读（要起子进程 `gsettings`）。
- iced/winit 没有 Zed 的 xdg-desktop-portal 实时订阅管道：系统设置改了要重启应用。
- 全屏时 `TitleBar::fullscreen(true)` 会让窗口按钮整体不渲染。

## 字体（踩过的坑）

- `Font` 只是 family/weight/style 的**描述**，字体文件要另行注册。
- 等宽字体**必须注册整套字族**，只给 Regular 会让 cosmic-text 合成假粗体，列对不齐（aa-term `main.rs:285` 注释）。
- 主题色走 `aa_theme_iced::Theme`（zed 语义令牌），不要直接用 iced 内置配色。
- `iced::Padding` **不接受 `[f32; 4]` 字面量**：写 `iced::Padding { top, right, bottom, left }`，
  否则编译不过（踩过）。
- **图标必须内嵌才能用**：`aa_icons::svg_bytes()` 只内嵌了 iced 侧用到的少数图标
  （窗口控制、Menu、ChevronDown、GitBranch、侧栏切换、MagnifyingGlass）。用新图标前
  先确认它在 `svg_bytes()` 里；否则运行时 panic「图标未随 aa_icons 内嵌」
  （`icon.rs:112`）。加图标 = 在 `svg_bytes()` 补一条 `include_bytes!`。

## 状态分两类（别混）

| | 应用状态（Application State） | 组件内部状态（Widget State） |
|---|---|---|
| 在哪 | `App` struct（`boot` 建、`update` 改、`view` 读） | 每个 widget 的 `iced_core::widget::Tree`（`state: State::{None, Some(Box<dyn Any>)}`，`tree.rs:12/212`） |
| 谁管 | 我们 | iced 框架，reconciliation 时按 tag 复用 |
| 例子 | 会话 entries、composer 文本、侧边栏开关 | 滚动偏移、文本输入光标、hover |
| 参与业务决策 | 是 | 否（视图机械状态） |

**iced 不要求所有状态都在 App 内**——组件状态由框架管，`view()` 每次返回全新 `Element`，旧 widget 的 Tree 被复用。
但**业务/领域状态必须在 App 内**：只有它能被 `update` 改、被 `view` 读、参与消息决策。

我们说的「iced 状态」= **应用状态**，不是组件状态。写注释时明确写「应用状态」，不要只写「iced 状态」。

## 命名：状态类型不加 `State` 后缀（项目决定）

iced 里应用状态就是 `App` struct 的字段，类型名用**名词**即可。不要给状态加 `State` 后缀，
不要制造 `ComposerState` / `Composer` 这种成对命名。要说明时用**文档注释**并写明「应用状态」：

```rust
/// 应用状态：ACP 会话的运行时数据。经 `Message::AcpEntry` → `update` 迁移，
/// 不在 `view` 里改。
struct AcpSession { .. }

/// 应用根状态：持有所有窗口级状态与组件。`view(&self)` 从它构造 UI。
struct App { .. }
```

区分「根组件」和「根状态」时不要套 Zed 的说法：
- Zed 有两个根——全局服务根 `AppState`（`Arc` + `set_global`，`main.rs:656`）、
  窗口 UI 根 `MultiWorkspace`（`Entity`，`workspace/src/workspace.rs:2428`）；状态分散在多个 Entity。
- iced 没有 Global/Entity，两者合成一个 `App` struct。所以「Zed 根状态 = MultiWorkspace」是错的。

## 常见错误清单

- ❌ 用 `impl iced::Application for App` → 0.14 没有这个 trait。
- ❌ 给状态类型加 `State` 后缀 → 项目决定不加，用文档注释说明「这是应用状态」。
- ❌ 把「iced 状态」理解成组件状态 → 应用状态在 `App` struct；组件状态在 widget `Tree`，由框架管。
- ❌ 在 `view` 里改状态 / 收 channel → 违反 Elm 架构。
- ❌ 把 `--env` 之类的 CLI 选项逻辑塞进 `view` → `view` 只构造 UI。
- ❌ `Message` 没 `Send + 'static` → 编译不过。
- ❌ 依赖 `gpui_learn` 的 iced 组件 → 已改用 aa-stack。
- ❌ 用了 `aa_ui_iced::TitleBar` 却没设 `decorations: false` → 双重标题栏。
- ❌ 硬编码 `WindowButtonLayout::linux_default()` → 应 `read_from_system()` 跟随系统设置。

## 侧边栏顶部别自作主张

aacode 的侧边栏顶部**还没设计**——不要编造 "Threads" 标题、搜索框之类的内容。
当前只占 `platform_title_bar_height` 高度、用侧边栏背景色留空。
搜索是**图标按钮**，放在标题栏左侧切换按钮的右边，**仅侧边栏打开时显示**
（`row_with_optional` 把两个按钮并进 TitleBar 的 left 插槽）。

切换按钮必须在标题栏两端且点击有效——曾经在「整体」重构里被误删，
只剩一个空的 `SidebarMessage::Close` 分支，点了没反应。

## Add Project popover 三段结构

Zed 的 Add Project 弹的是 `SidebarRecentProjects::popover()`（**每次点击才异步查 DB**，
不是启动时缓存），内容不是静态菜单，所以 aa_ui_iced 补了 `PopoverMenu`（装任意 Element，
区别于只装静态条目的 `ContextMenu`）。结构（**两条分隔线，别漏**）：

定位也和 Zed 对齐：`.anchor(BottomRight)` + 默认 `attach=TopRight` + `offset(-2,-2)`，
按钮在窗口顶部 → 垂直翻转 → 浮层 **TopRight** 贴在按钮 **BottomRight** 的 `(-4,+4)`。
所以不是「光标当左上角」：aacode 用 `last_cursor + (11,11)` 算出按钮右下角，
`PopoverMenu::anchor(TopRight).offset(-4,4)` + `viewport` snap 回窗口（8px 边距）。
iced 没有 absolute，用「align + 单侧 padding」定位目标角，不用预知浮层尺寸。

1. 搜索框——Zed picker 的 editor（在 `Start` 位置），无边框、透明底、坐在浮层背景上
2. **`Divider::horizontal()`**（`border_variant`）——`render_editor` 在 editor 后面自动接的，
   `picker/render.rs:124`；默认 `editor_position = Start`（`picker.rs:157`）
3. Recent Projects 列表——空态原文 `"Recently opened projects will show up here"`
   （`sidebar_recent_projects.rs:286`）
4. **`border_t_1 / border_variant`** 分隔线（`sidebar_recent_projects.rs:393`）
5. 两个按钮——`ButtonLike` 默认样式：透明底、文字左对齐、宽度撑满、hover 才显
   `ghost_element_hover`，**不是**实心按钮

## 设置界面

设置 UI 是**独立原生窗口**（`settings_ui.rs`，对应 Zed `Zed — Settings`）：
左侧分类列表 + 右侧设置项。Settings 图标按钮发 `SettingsMessage::Open` →
`window::open(settings_window_settings())`，复用已开的窗口不重复开；
`window::Event::Closed` 清掉 `settings_window` id。

窗口内布局对齐 Zed：左侧 nav 总宽 226px（`SIDEBAR_WIDTH`，其中 225 内容 + 1 竖线）、
10px padding（`p_2p5`）、**只有右侧** 1px 边框（`border_r_1`）、`panel_background` 底、
顶部搜索框；右侧内容区 `background` 底 + 16/20 padding。
iced 的 `container::Style.border` 是四边，不能用来表达 Zed 的单边框——
要用 1px `Divider::vertical()` 作为兄弟节点，否则一级 item 左边距多 1px、
还会多出上下横线。

Zed 设置搜索框**没有专门组件**：`render_search` 手搓 `h_flex`——放大镜 icon
（muted 色）+ editor + 有输入时的清除按钮，尺寸 h_7=28px、py_1/pl_1p5/pr_0p5、
gap_1p5=6px、rounded_sm=4px、`editor_background` 底 + 1px `border`，
下边距 mb_3=12px。我们复刻时用 `Icon::color()`（新加的，对应 Zed `Icon::color`）染 muted。

占位符用主题的 `text_placeholder` 令牌，不要用普通 text 色。
搜索框**底色**用 `editor_background`（Zed `render_search` 的 `bg(editor_background)`），
不是普通 `background`；aa_theme_iced 已补该 token（dark 0x24273a / light 0xeff1f5，
与 aa_theme_gpui 同值）。
设置页内容按 SectionHeader 分组（Zed `SettingsPageItem::SectionHeader`）：
General 页先放 `General Settings`（含 button_layout），Appearance 页先放 `Theme`。

Theme 页对齐 Zed `theme_section()`（`page_data.rs:557`）：`Theme Mode`（Static/Dynamic
在我们这版简化成 Dark/Light/System 三选项）。Zed 用的不是普通 `ContextMenu`，
而是 `EnumVariantDropdown`（`settings_ui/src/components/dropdown.rs`）——
`DropdownMenu` + `DropdownStyle::Outlined` + `ButtonSize::Medium` + 尾部箭头，
菜单里是 `toggleable_entry`（选中项末尾 ✓）。我们已在 aa_ui_iced 补了同名
`Dropdown`（outlined 触发器）并给 `ContextMenuEntry` 加 `.selected(bool)`，
所以下拉现在是同款组件组合，不是拿 ContextMenu 硬凑。
另有 `Theme Name`（按 Zed 做成 SettingItem：title 14px + description 12px muted +
控件显示主题名，不是裸 text）。字号对齐：SettingItem 标题用 Zed 默认
`TextSize::Default`=14px（aa_ui_iced 加了 `LabelSize::Medium`），描述 12px muted，
Dropdown trigger 用 ButtonSize::Medium → 14px。字体抽象已补：aa_ui_iced `set_buffer_font(Font)` / `Label::buffer_font()`，
`SettingsSectionHeader` 用它；aacode 启动时注册 `Font::DEFAULT`（暂无随包字体资源）。
Theme Mode 选项按 Zed 是 **Static / Dynamic**（不是 Dark/Light/System）：
- Static → `Theme Name` 输入框
- Dynamic → `Mode`（Light/Dark/System）+ `Light Theme` + `Dark Theme`
设置字段：`theme.selection` / `name` / `light` / `dark` / `mode`。
内容区（render_page）背景用 `editor_background`，**不是**外层窗口的 `background`
（`settings_ui.rs:4134` vs `:4731`）；padding 用 pt_6=24 / px_8=8。
Zed 打开设置窗口时焦点自动进搜索框：iced 给 text_input 设 `Id`，
`SettingsWindowOpened` 后发 `iced::widget::operation::focus(id)`。
**组件对照审计**（Zed settings_ui 用到的 → aa_ui_iced）：
`ContextMenu` ✅、`Divider` ✅、`DropdownMenu/EnumVariantDropdown` → `Dropdown` ✅、
`IconButton` / `Icon` ✅、`KeybindingHint` ✅、`PopoverMenu` ✅、`TreeViewItem` ✅、
`Label` ✅、`SettingsSectionHeader` ✅、`SettingItem`（`render_settings_item_layout`）✅。
上述「仍缺」项已全部补齐到 aa_ui_iced：`Tooltip`（含 `tooltip(theme, el, label)` helper、
list_header 依赖）、`Switch`、`Scrollable`（`WithScrollbar`）、`Banner`、`NumberField`、
`SettingsInputField`、`Picker` + `picker_menu` + `theme_picker`/`font_picker`/
`icon_theme_picker`/`ollama_model_picker`。当前页面已接上 `Scrollable`、`SettingsInputField`、
`theme_picker`。

分组标题不是裸 `text`：Zed 用 `SettingsSectionHeader`（`section_items.rs`）——
muted 小字 + 1px 横线（`DividerColor::BorderFaded`，iced 侧用 `border_variant`），
已移植到 aa_ui_iced。设置格式对齐 Zed：`theme.mode = dark|light|system`，
`system` 用 `iced::system::theme()` + `theme_changes()` 跟随系统明暗。
写回用 `aacode_settings::set_string(path, "theme", "mode", value)`——
section 感知的 JSONC 就地改写，`mode` 这种通用 key 不会改错 section。
左侧导航 Zed 用 `TreeViewItem`（`settings_ui.rs:3241`），已移植到 aa_ui_iced
（28px、箭头/缩进线、选中 `element_active`@0.5 + `border`@0.4、hover `element_hover`）。
页签标题按 Zed `page_data.rs:1686`：General / **Appearance**（不是 Title Bar）。
root 项要 `.expanded(true)` 才会画左侧 chevron——Zed 只给 root 项画展开箭头，
没有每页单独的图标。chevron 是 `Disclosure`（`tree_view_item.rs:92`）——
`IconButton`（IconSize::Small 14px + Default 尺寸左右各 `px_1` 4px = **总宽 22px**）
+ muted 色，不是裸 Icon（会让 label 左移 8px）。子项缩进线也是 **22px 盒子居中 1px**。
label 用 `TextSize::Default` = **14px**（`typography.rs:96`），不是 13px。
取整：label 起点（Zed）= pl_0p5(2) + 22 + gap_2(8) = 32px。
实测视觉对比后把按钮到行左边缘从 2px 调到 **4px**（Zed 源码是 2px，
按用户观察更宽才对齐），label 起点随之变成 34px。
Disclosure 的 IconButton **总尺寸 22×22**（icon 14 + px_1×2；高 `ButtonSize::Default`=22），
在 28px 行里垂直居中，**不是**撑满 28px。
nav 总宽 226px（SIDEBAR_WIDTH），p_2p5=10px + border_r_1=1px → item 内容宽 205px。
导航列表（`uniform_list`）行间**没有 gap**，不要用 `column.spacing(2)`。
Disclosure 的 hover 反馈来自它自己的 `IconButton` 样式（`ghost_element_hover`），
不能只套 `mouse_area` 而没有底色。
iced 的 `button` 背景画在 border 内侧——hover 时 border 透明会让高亮比 selected
（有可见 border）内缩一圈；hover 时把 border 颜色设成和 hover 底色相同，覆盖整块。
导航底部还有 32px 快捷键提示栏（`settings_ui.rs:3290`），上边框 1px `border_variant`。

导航子项 = 各页的 **SectionHeader**（Zed `build_navbar`，`settings_ui.rs:2140-2151`），
不是单独的页图标：General → `General Settings`，Appearance → `Theme`。
根项 `expanded` 或搜索有内容时才显示子项（`visible_navbar_entries`）；
子项用 `TreeViewItem::indent(1)` 画缩进竖线。
选中态是**单个条目**（Zed `navbar_entry`，`settings_ui.rs:4301`），不是按页高亮：
选子项时 root 不亮。hover 用 `element_hover`、选中用 `element_active`@0.5 +
`border`@0.4，两者不同且 hover 会覆盖选中底色（Zed `tree_view_item.rs:178-181`）。
**坑**：gpui `Color::opacity(0.5)` 是乘 alpha，iced 里必须写
`a: colors.element_active.a * 0.5`；直接写 `a: 0.5` 会覆盖掉 0.30 的原有 alpha，
选中色和 `element_hover` 几乎一样，看起来「悬停=选中」。
Zed 设置窗口（非 macOS）用自绘 `PlatformTitleBar`：标题栏**除了窗口按钮没有别的**
（无菜单/标题文本），按钮布局走全局 `cx.button_layout()`。我们对应：
`decorations: false` + `TitleBar.button_layout(app.button_layout)`，不画标题文本。

窗口尺寸对齐 Zed `DEFAULT_ADDITIONAL_WINDOW_SIZE` = **900×750**（6:5），
最小 626×240（nav 226 + 内容 400）。

Zed 重复打开设置窗口时会 `activate_window()` 提到前台；iced 侧对应
`window::gain_focus`（winit `Window::focus_window`，X11/Windows/macOS 有效）。
Wayland 下 `focus_window` 是空实现（协议禁止客户端直接抢焦点），改用
`window::request_user_attention` 触发 `xdg_activation_v1`，compositor 决定是否置前。

iced 0.14 函数式 `application` 的 `view` **拿不到 window id**（`ViewFn` 只有 `&State`），
多窗口必须自己 `impl iced::Program` + `iced_winit::run(AacodeProgram)`：
`view(state, window_id)` 按 id 分发主窗口 / 设置窗口，`title` 同理。
Program 的 `Theme` 必须是 `iced::Theme`（aa 主题不实现 `iced::theme::Base`）。

第一版只有 `title_bar.button_layout`：预设按钮 + 自定义 text_input。改动即时生效
（标题栏 + 两侧 sidebar 共用同一份），并写回 `settings.jsonc`。

写回用 `aacode_settings::set_button_layout(path, value)`：**就地替换字符串字段的值、
保留注释和其它字段**；找不到字段就明确报错，不静默降级、不重建整个文件。
无效布局值不应用也不写盘。

## 项目文件树面板

Add Project 选完目录 → `FolderPicked` 设 `project_path`、自动打开右侧栏，
然后 `tokio::task::spawn_blocking` 里 `load_entries()` 读目录（深度上限 3、目录在前、
名字不区分大小写排序）→ `ProjectEntriesLoaded` 注入 `RightSidebar::set_project`。
对应 Zed `starts_open()`：有 worktree 就自动展开面板、不等完整扫描。
点击文件树行发 `SidebarMessage::ToggleEntry(path)` 展开/收起。

## agent 对话区背景

用户最终确认：agent 面板根背景**和侧边栏同色**（`surface_background` / panel 一档），
只有输入框、编辑器、终端才是 `editor_background`（base `0x24273a`，与
`terminal.background` 同值）。我们的主对话区用 `surface_background`，
输入框用 `editor_background`。Zed `agent_panel.rs:6737` 的那处 `panel_background`
是面板里某个覆盖层，别按它改根背景。

**agent 面板架构**（Zed `ConversationView` 同款）：`acp_ui::AgentPanel` 是
**每会话一个实例**（聊天记录、草稿 `text_editor::Content`、editor `Id`、补全菜单
都在实例里），App 只持有 `HashMap<session_id, AgentPanel>` + 一个 fallback 实例；
切会话就是切实例，不是切换同一个编辑器的 Content。`AgentPanel::update()` 返回
`Some(text)` 表示宿主应发送，`view()` 只画当前实例。

**agent 面板整体外观**（Zed 风格）：标题在主窗口标题栏**左对齐**（`TitleBar::left()`，
在切换按钮之后），文字是当前 Thread 的 title；**标题还没定（title=None）时显示
"New Thread"**——不是 "Agent"，也不把内部 id（s1）当用户标题。侧栏 Thread 行同款
回退。面板 header 只留
会话名/连接状态那行也已删除（用户要求：标题栏有会话 id 后下面不再重复显示
"s1" 和 "会话 N 个"）。根背景 surface_background（同侧边栏）；
顶部细 header（标题 + 会话 + 状态 + 下边框）；消息气泡——用户右对齐带
`element_background`，助手左对齐透明带 1px 边框。
底部**消息编辑器**不是圆角盒子（Zed `render_message_editor:5655`）：整条 strip
背景 `editor_background` + 上方 1px 边框，内部 [编辑器行, 动作行]；编辑器本身
透明无边框、**没有 placeholder 文字**；`agent.max_content_width` 是 `Option<usize>`，
**默认空 = 不限宽**（用户不想给 Markdown 限宽），strip 铺满主区、内层左右 padding 8px；
显式设了才限宽居中。折行行数按限宽/视口的较小值估算。编辑器行右上角有展开按钮。
Tooltip 出现在元素**上方**
（Zed 默认；iced 默认是下方，已改）。动作行**左下角是 `+` 号 Add Context 按钮**
（Zed `render_add_context_button:6944`，IconName::Plus、Small、muted），
右下是**发送图标按钮**（IconName::Send、Filled；空草稿禁用变灰），
不是文字按钮也不是 `@` 图标。Zed Filled 底色是 `element_background`（不是 accent），
图标用默认文字色。展开按钮是 Subtle/默认样式 + muted 图标，可点切换 Maximize/Minimize。
Tooltip 位置：Zed 原点是**鼠标位置 + (1px,1px)**，即指针右下方
（`gpui/window.rs:4253`）；`pl_2/pt_2p5` 只是容器内部 padding。
容器尺寸：按用户实际观察去掉外层 pl_2/pt_2p5 造成的左上空白，
气泡内部对称留白（上下 8 / 左右 12），文字不贴边框；标题 14px；
meta 是普通 12px muted 文字（**不画键帽框**）；气泡与锚点 gap(6) 小空隙。
`+` 按钮是正常 muted；**发送与展开默认要比 `+` 暗**：
发送空草稿是 disabled + Muted（Zed `render_send_button:6889`），用 text_muted@0.5；
展开按钮外层有 `.opacity(0.5).hover(|s| s.opacity(1.0))`（`render_message_editor:5698`），
默认 text_muted@0.5，hover 时恢复 a=1.0（mouse_area on_enter/on_exit 切状态）；
发送有内容时才 `Color::Accent`。

**坑（别绕路）**：aa_ui_iced 的 `image_handle` 以前把 icon color 的 alpha 丢掉，
导致 `a:0.5` 无效。已修：缓存 key 加 alpha，光栅化后按 byte 缩放 RGBA 的 alpha 通道
（非预乘），等价于 gpui `Icon::color(Color::Muted.opacity(0.5))`。
不要用「和底色混出暗色」的 workaround。
aa-stack 随附字体在 `assets/fonts`：Lilex（等宽，Zed Mono 同源）/ IBM Plex Sans。
iced 要 `font::load(include_bytes!)` 按 family name 注册；aa_ui_iced::load_fonts() 封装，
aacode 在 boot 里 batch 加载。编辑器用 `Font::with_name("Lilex")`。

关于「展开按钮撑高编辑器行」：我说错了——编辑器最少 4 行(80px) >> 按钮 22px，
按钮不会撑高行。Zed 确实有 `pt_1`(4px)。行间距 8→4 是按你视觉观察的经验调整。

真正的 message editor 是 `crates/agent_ui/src/message_editor.rs:2122`（**不是**
`inline_prompt_editor`，那是内联补全）：用 `agent_buffer_font_size`(12px) +
`buffer_line_height` comfortable(1.618) → 20px/行 + 等宽 buffer font；
iced 要显式 `.line_height(Relative(1.618))`，否则默认行距更紧。
编辑器行与动作行（+ 按钮那行）Zed 是 `.gap_2()` = 8px，但我们的编辑器行还含
`pt_1`(4) 与展开按钮撑出的高度，叠加后视觉间距偏大；按用户观察收到 **4px**。
第一行到 strip 顶部 = strip `py_2`(8) + 编辑器 `.pt_1()`(4) = **12px**。
展开按钮是 `absolute().top_0()`，贴在编辑器行顶部（y=650），**不受 pt_1 影响**；
所以 pt_1 要加在编辑器列自身，不能加在整行（否则展开按钮会低 4px）。
message_editor 自身没有上下 padding（左右 4/8），别从 `inline_prompt_editor` 抄 p_2。
初始 4 行 ≈ 80px + strip 上下 8px ≈ 96px。引错文件导致中间改成 15/13px 是错的。
编辑器折行要显式 `.wrapping(Wrapping::WordOrGlyph)`（默认 Word 不拆超长词/URL，
表现为「长行不换行、继续单行」）；需要 iced 的 `advanced` feature。
编辑器行数从设置读 `agent.message_editor_min_lines`（默认 4，max = min×2），
高度 = clamp(折行后行数, min, max) × 20px——超过 min 就长高、到 max 封顶。
**行数要用 `split('\n')` 而不是 `str::lines()`**：后者不算末尾换行产生的空行，
会导致「在最后一行按换行」后高度不长、要等输入字符才长。
编辑器所在列必须 `width(Fill)`；**同一行里不能再有第二个 `Space(Fill)`**——
iced 会把 Fill 宽度平分给多个子节点，编辑器只剩一半，右侧字符就像被覆盖。
输入区默认**不限宽**：外层 strip 铺满（`width(Fill)`），内层 `.px_2()`=8，
所以编辑器到主区左边缘恒为 8px（无论窗口宽窄）。`agent.max_content_width`
保留为 `Option<usize>`，默认 `null`/缺省=不限宽；显式填像素值时才限宽居中。
折行行数按 `min(限宽, viewport_width)` 估算。
**Enter 发送，Shift/Ctrl/Cmd+Enter 换行**。
展开按钮 `IconSize::Small`(14px)，发送按钮默认 `Medium`(16px)——**两者大小不同**。
Zed `+` 右边还有 **Follow agent** 按钮（`IconName::Crosshair`、Small、muted、
toggle 态用 agent 光标色高亮，tooltip Follow/Stop Following）；我们也加了。
两者之间属于动作行左组，`.gap_0p5()` = **2px**（bounds 实测 + 右边缘到 Follow
左边缘 = 2）；不能和外层的 8px 混用，左组要单独包一层 `spacing(2)`。
发送按钮左边还有**模型选择按钮**（Zed `active-model`：文字 + Small +
尾部 `ChevronDown`，点击弹模型菜单）；tooltip 是 **"Change Model"**，未选模型时
显示 **"Select a Model"**，选中后显示模型名。它与发送之间是 Zed 右组 `.gap_1()` = 4px。
展开按钮与发送按钮**右边缘对齐**（Zed 也是这样）；之前误加 pr_2p5 让展开左移
10px 是错的，已去掉。用户说的间距是两者的**上下间距**（编辑器行与动作行之间），
已加大。
用户实际观察：状态栏在窗口底部，tooltip 向下越界后 y 翻到上方——
**左侧按钮提示在右上方，右侧按钮提示在左上方**（不是单纯左右）。
iced / iced-kit 都**没有「右上/左上」组合方向**（iced-kit 也只是包
`iced::widget::tooltip` 的 Top/Bottom/Left/Right + gap 6 + delay 400ms）。
用户决定先只用单方向：三个按钮都用 aa_ui_iced `Tooltip`（默认 `Top`），
去掉自定义 Stack 坐标气泡（TipKind / hover_tip）。组合方向以后需要再补。
`@` 菜单外观对齐 Zed AddContextMenu 的分类列表
（Files & Directories / Symbols / Threads / Image / Selection / Branch Diff，各带图标）。

agent 输入区组件（Zed `inline_prompt_editor.rs`）：
- `IconButtonShape::{Wide,Square}`、`Button` ✅
- `ContextChip`（@ mention 芯片）✅ 已补，aa_ui_iced `context_chip.rs`
- `Tooltip::with_meta`（标题 + 键帽）✅ 已补 `Tooltip.meta()` + `keycaps()`
- `KeybindingHint` 键帽样式 ✅ 已补
- 模型选择器：通用 `Picker` 可覆盖，专门封装待接真实模型列表
- 多行 editor：已做第一版——aa_ui_iced `prompt_editor()`（iced `text_editor`，
  样式用 editor_background），App 状态用 `text_editor::Content`；
  **Enter 发送、Ctrl/Cmd+Enter 换行**（编辑器自带 Enter action 忽略，
  统一由全局键盘事件处理，并按 window id 过滤设置窗口）。
  @ mention 补第一版：输入 `@` 异步列出当前项目根目录条目（最多 20 个），
  输入 `/` 弹静态斜杠命令菜单，选中后 `Edit::Paste` 插回编辑器；
  菜单用 `ContextMenu` 叠在主视图 Stack 上，位置取 `last_cursor`。
  仍缺：按已输入前缀实时过滤、文件图标、键盘上下选择。

## 底部 toast（ToastLayer）

Zed `ToastLayer`（`workspace/src/toast_layer.rs`）：底部居中的临时通知，
自动消失、hover 暂停、中键关闭。iced 侧浮层在 aa_ui_iced `toast.rs`
（`Toast` 数据 + `toast_overlay`），叠在 Stack 最上层。
计时/epoch 在 App：`ShowToast` 起 4s 计时，`ToastHovered(true)` 暂停、
`false` 后 2s 重排；epoch 防止旧计时器清掉新 toast。

**复制按钮在应用层，不在 ToastLayer**：Zed `MessageNotification` 按 `copy_text`
条件渲染 `CopyButton`（tooltip "Copy Message"），普通 `Toast::new` 不设它。
我们的 `Toast` 加了 `ToastKind::{Info,Error}` + `copy_text`：`Toast::error(msg)`
自动带原文，渲染时补 `CopyButton` + XCircle 图标。宿主 `CopyText(String)` →
`iced::clipboard::write`。断开连接 / HostMessage::Error 都发错误 toast。

## 打开本地项目（暂不持久化）

Zed 点 `Open Local Folders` **不直接写库**：`open_local_project` 只弹系统目录框，
项目加载成功后 `project::Event::WorktreeAdded` → `serialize_workspace()`（200ms 节流）
→ `db.save_workspace()` 才写入并刷新 `timestamp`。取消选择不会改当前项目。

aacode 现在用 `rfd::AsyncFileDialog::pick_folder()`（`Task::perform` 里跑），
选中目录存 `App::project_path`（**仅内存，不持久化**），取消则保持不变。
主区显示当前项目路径等到接了项目系统再替换。

## Pane（对话与右侧边栏之间的独立区域）

布局是 `[左侧栏] [Agent 主区] [Pane] [右侧边栏]`——**Pane 和右侧边栏是两个区域**：
右侧边栏默认显示**项目面板**；Pane 默认**没有内容**（`is_empty()`、`width()==0`、不渲染），
位置在主区和右侧边栏之间。概念来自 Delta 的 "pane"：文件、diff、子会话是"在对话旁边
打开的标签页"，可 split；第一版只提供区域与打开/关闭状态（`Tab::Files` / `Tab::Changes`），
不要往里塞未经确认的 UI 内容。实现在 `packages/apps/desktop/src/pane.rs`，
App 持有 `pane: pane::Pane`，`view()` 在 `base.push(main)` 之后、`sidebars.right` 之前插入。

## 右侧边栏

右侧栏和左侧栏对称：打开时切换按钮画在 sidebar header（标题栏等高处），
关闭时由标题栏右端画。图标左右不同：开=`ThreadsSidebarRightOpen`、关=`ThreadsSidebarRightClosed`。
**Changes / Project 两个面板按钮**：侧边栏打开时必须至少有一个高亮——默认 `Project`
（不再有 Placeholder 空态），点另一个切换；`IconButton::toggle_state` + `selected_icon_color(colors.text_accent)`
——高亮是**强调色**（用户纠正，不是普通底色）。
**切换右侧 dock 不判断 worktree 是否存在**：Zed `toggle_dock` 直接 `set_open`，
`ProjectPanel::enabled()` 是默认实现恒 true；没有项目时 Panel 自己渲染
`ProjectEmptyState`（`project_panel.rs:8178`）：提示文案 + Open Project / Clone Repository。
我们也在无 `root` 时渲染空状态 + Open Project（接 `projects::OpenLocalFolder`），
Clone Repository 暂未实现，不要伪造。
**空目录也要渲染**：项目根目录本身是一条树节点，不是「（空目录）」占位文本；
Zed 有文件夹图标时空目录**隐藏 chevron**（`project_panel.rs:7159` `empty_dir_ids`），
所以我们的树行 = [chevron(仅非空目录)] + [文件夹图标] + [名字]，空目录显示文件夹图标无箭头。
iced_test 截图 + `Id("aacode-project-root")` 的 `visible_bounds()` 验证根节点确实有布局。
窗口按钮让位时由 header 画 `button_layout.right` 那一组，标题栏隐藏之。
右侧栏竖线在**左边缘**（`border_l_1`），所以拖拽手柄定位在 `viewport.width - right_width`
处而不是窗口最右边；左右两侧消息都走 `SidebarMessage`，Toggle/WindowControl 通用处理。

侧边栏 header 顶部用 `mouse_area(...).on_press(SidebarMessage::DragWindow)` 包起来，
和标题栏一样可拖窗口；里面的按钮会自己吃掉按下事件，不会误触发拖拽。
双击标题栏/header 空白处切换最大化（Zed Linux `zoom_window()`）：TitleBar 加
`.on_double_click(...)`，sidebar header 复用 `SidebarMessage::WindowControl(Maximize)`。

**拖拽不能在 `on_press` 里直接 `window::drag`**：双击第二次按下会先启动 pointer grab，
再处理 maximize，结果只是「变大」。Zed 的做法（`platform_title_bar.rs:250-270`）是
按下只标记 `should_move`，**第一次 `CursorMoved` 才** `start_window_move()`，
`MouseUp` 清标记。我们对应 `pending_window_drag` 状态。

右侧栏 header 从左到右：Changes Panel（`IconName::Diff` 上加号/下减号）→
Project Panel（`IconName::FileTree`，Zed `project_panel.rs:8302` 同款）→
切换按钮 → Settings（`IconName::Settings`）。iced 侧图标必须加进
`aa_icons::svg_bytes()` 内嵌列表，否则运行时 panic。

**按钮相对切换按钮的位置决定要不要两侧都画**：Settings 在切换按钮**右侧**，
必须和切换按钮作为整体——侧边栏关闭时标题栏右槽也要画 [切换按钮, Settings]，
否则开关侧边栏时切换按钮会横跳一个图标宽度。Changes / Project 在切换按钮**左侧**、
由 Fill 推着，不影响切换按钮位置，可以只留在 sidebar header。

两侧的边缘间距还要真相等：`TitleBar` 的 `content.padding.right` 必须恒为 0——
Zed 外层标题栏没有右 padding，右缘 4px 只来自右侧内容槽的 `pr_1`（我们
`RIGHT_SLOT_PADDING`）。之前无按钮组时 content 再补 4px，导致关闭态 8px、
打开态 4px，Settings 横跳。改完两侧都是 4px。

窗口焦点要跟踪：`on_event` 把 `window::Event::Focused/Unfocused` 映射成
`Message::FocusChanged(bool, window::Id)`，按窗口 id 分别存 `main_focused` /
`settings_focused`，再各自传给 `TitleBar::focused()`。
Zed `title_bar_color`（`platform_title_bar.rs:113`）：`is_window_active() && !should_move`
→ `title_bar_background`，否则 `title_bar_inactive_background`；我们的 `if focused`
语义一致。**多窗口不能共用一个 bool**——设置窗口的焦点事件会改掉主窗口标题栏，
且设置窗口必须自己传 `focused`，否则永远显示活跃色。
失焦时顺手收掉浮层（popover），免得切回来看到上次的菜单。

**布局必须同源**：`button_layout` 只能在 `App::boot` 里从设置解析一次，再注入两侧 sidebar。
sidebar 里各自 `read_from_system()` 会导致「标题栏隐藏了右按钮组、sidebar 却没画」——
表现为右侧栏只剩切换按钮（设置 `standard` 时踩过）。

**设计：sidebar header = Zed 底部栏搬到顶部**，所以间距全部按底部栏算：
左右各 `p_1` = 4px（`sidebar.rs:7769`），图标按钮之间 `gap_1` = 4px，
上边 1px border（我们的 `header_rule`）。**不要**套 Zed 顶部 header 的
`pl/pr_1p5` = 6px，那是另一个位置。（之前按 6px 算出 3.5px 单边 padding，已废弃。）

**有窗口按钮组的那一侧，容器 padding 归 0**：按钮组自己的 12px 顶上，
窗口按钮到窗口边缘就是 12px，与侧边栏关闭（标题栏画按钮）时一致。
没按钮组的一侧才保留 4px（`p_1`）。对应 Zed `apply_title_bar_insets` 的
`.when(left_window_controls, |h| h.pl(inset))`——有按钮组不额外加 inset。
图标按钮之间（toggle↔搜索）由 header 的 `row.spacing(4.0)` 提供，不再塞独立 Space。

**窗口三按钮 ↔ 图标按钮 = 12px（主动审美修改，Zed 原为 16px）**：
Zed 是按钮组 `px_3`(12) + 父容器 `gap_1`(4) = 16px；用户要求改成 12。做法是
`controls_group_with_padding` 把**靠按钮那一侧**设为 8px（贴窗口边仍是 12px），
加 header `gap_1`(4) = 12px；标题栏右侧则是靠内容侧 8px + 右槽 `pr_1`(4) = 12px。
这两个 8px 常量分别在 `sidebar_header.rs` 和 aa-ui-iced `title_bar.rs`，
注释里标了「主动审美修改」，不要当 bug 改回去。
窗口按钮**彼此之间**仍是 `CAPTION_GROUP_SPACING` = 12px（Zed `gap_3`）。

## 更新记录

| 日期 | 改动 | 依据 |
|---|---|---|
| 2026-11-29 | 初版；纠正「`Application` 是 trait」的错误 | iced 0.14 `application.rs:535/598/623` + aa-term `main.rs:276` |
| 2026-11-29 | 新增命名规则：状态不加 `State` 后缀、用文档注释说明；澄清 Zed 的两个根 | Zed `main.rs:656`（AppState）+ `workspace.rs:2428`（MultiWorkspace）；项目决定 |
| 2026-11-29 | 区分「应用状态」与「组件内部状态」；修正注释措辞 | `iced_core/src/widget/tree.rs:12/212`（Tree/State） |
| 2026-11-29 | 补组件化章节（struct+Message+view、状态归属、组件只报意图、Rc 共享闭包、泛型 trait） | aa-term `sidebar/src/lib.rs:105-130,300-340`、`workspace/multi_workspace/mod.rs:86` |
| 2026-11-29 | 补 CSD 必须关装饰、窗口按钮布局 read_from_system 两个坑 | aa-term `main.rs:1745`；aa-ui-iced `title_bar.rs` 模块头 |
| 2026-11-29 | 补「两侧泛型不同 + 分别 map + Rc 共享」实证 | aacode `workspace/multi_workspace/mod.rs`、`desktop/src/sidebar.rs` |
| 2026-11-29 | 侧边栏顶部留空、搜索按钮条件显示；切换按钮必须可点 | aacode `f60e198` |
| 2026-11-29 | 图标必须内嵌才能用，否则运行时 panic；MagnifyingGlass 已补 | aa-stack `c813ee6`；aa-ui-iced `icon.rs:112` |
| 2026-11-29 | 侧边栏拖拽手柄：全局指针事件驱动 + clamp + 双击复位 | aacode `ad38656`；aa-term 同款做法 |
| 2026-11-29 | **纠正**手柄用 Stack overlay 透明命中区，不占布局不画背景；色块模拟方案废弃 | gpui `multi_workspace.rs:2210`；aacode `8ee9c69` |
| 2026-11-29 | 补 PopoverMenu 组件；Add Project 三段结构 + 两条分隔线；纠正「搜索框下无线」 | Zed `picker/render.rs:96/124`、`sidebar_recent_projects.rs:393`；aacode `e22aa2b` |
| 2026-11-29 | PopoverMenu 改为锚点+角定位，对齐 Zed Add Project 落点；不是光标左上角 | Zed `sidebar.rs:6986`、`popover_menu.rs:246/376`；aacode 本次 |
| 2026-11-29 | Open Local Folders 接 rfd 原生目录框，选中路径仅存内存、不持久化；取消不改当前项目 | Zed `recent_projects.rs:1999`、`workspace.rs:1843/7980`；aacode 本次 |
| 2026-11-29 | 右侧栏组件：header 内切换按钮与标题栏等高；修右手柄定位到 sidebar 左边缘 | Zed `sidebar.rs:7715/8331`；aacode 本次 |
| 2026-11-29 | 修 sidebar 各自读系统布局导致标题栏让位后按钮消失；改为 boot 解析一次注入两侧 | aacode 本次 |
| 2026-11-29 | 图标按钮间距统一为 Zed 状态栏 gap_1=4px（左 toggle↔搜索、右 toggle↔窗口按钮） | Zed `status_bar.rs:195/214/280`；aacode 本次 |
| 2026-11-29 | header 按「底部栏搬到顶部」处理：左右 padding 各 4px（p_1），废弃 3.5px/6px 算法 | Zed `sidebar.rs:7769`；aacode 本次 |
| 2026-11-29 | 窗口按钮↔图标按钮改回 Zed 两段式 12+4=16px；header 统一 spacing(4) | Zed `platform_linux.rs:49`、`sidebar.rs:7647`；aacode 本次 |
| 2026-11-29 | 只有窗口按钮那一侧容器 padding 归 0（另一侧保持 4），使按钮到窗口边缘恒为 12px | Zed `apply_title_bar_insets`；aacode 本次 |
| 2026-11-29 | 侧边栏 header 可拖窗口；右侧栏切换按钮左侧加 Project Panel（FileTree）图标按钮 | Zed `project_panel.rs:8302`；aacode 本次 |
| 2026-11-29 | Changes Panel（Diff 正负号图标）按钮放在 Project Panel 左边；Diff 已内嵌 | aacode 本次 |
| 2026-11-29 | 标题栏/sidebar header 双击空白处切换最大化（Zed Linux zoom_window） | Zed `platform_title_bar.rs:283`；aacode 本次 |
| 2026-11-29 | 修双击只「变大」：拖窗口改成按下标记、首次移动才 drag（Zed should_move） | Zed `platform_title_bar.rs:250-270`；aacode 本次 |
| 2026-11-29 | 跟踪窗口焦点，失焦标题栏换 inactive 背景并收掉浮层 | aa-term `main.rs:829/1257/1735`；aacode 本次 |
| 2026-11-29 | Add Project 后自动打开右侧栏并异步加载项目文件树（可展开/收起） | Zed `starts_open()`；aacode 本次 |
| 2026-11-29 | 右侧栏切换按钮右侧加 Settings 图标按钮；Settings 图标已内嵌 | aacode 本次 |
| 2026-11-29 | Settings 作为切换按钮整体：侧边栏关闭时标题栏右槽也画，避免切换按钮跳位 | aacode 本次 |
| 2026-11-29 | TitleBar content.padding.right 恒为 0；右缘 4px 只来自右槽 pr_1，对齐 Zed | Zed `title_bar.rs:399`；aa-stack 本次 |
| 2026-11-29 | 设置界面：模态浮层 + 分类列表；button_layout 即时生效并写回 JSONC（保注释） | aacode 本次 |
| 2026-11-29 | 纠正：设置改成独立原生窗口；多窗口需自实现 Program + iced_winit::run | Zed `settings_ui.rs:850`；iced `application.rs:623`；aacode 本次 |
| 2026-11-29 | 设置窗口 UI 对齐 Zed：226px nav + 搜索框 + panel_background，内容区 background | Zed `settings_ui.rs:75/3212`；aacode 本次 |
| 2026-11-29 | 搜索框按 Zed render_search 手搓复刻；aa_ui_iced Icon 加 color() | Zed `settings_ui.rs:3026`；aacode 本次 |
| 2026-11-29 | 设置窗口改自绘标题栏；左侧导航用 TreeViewItem；占位符用 text_placeholder | Zed `settings_ui.rs:1984/3241`；aa-stack `e4a4fc9` |
| 2026-11-29 | 第二个页签改 Appearance；root 导航项 expanded 显示 chevron；TreeViewItem 补 hover/选中边框 | Zed `page_data.rs:1686`、`settings_ui.rs:3241`；aacode `e8e6458` |
| 2026-11-29 | 设置窗口按钮布局走全局设置、标题栏不加多余内容；尺寸 900×750 / 最小 626×240 | Zed `window.rs:93`、`platform_title_bar.rs:136`；aacode 本次 |
| 2026-11-29 | 导航 chevron 改 Small+muted；补底部 32px 快捷键提示栏 | Zed `tree_view_item.rs:92`、`settings_ui.rs:3290`；aacode 本次 |
| 2026-11-29 | 导航子项 = 各页 SectionHeader，根项展开/搜索时显示（TreeViewItem indent(1)） | Zed `settings_ui.rs:2140`；aacode 本次 |
| 2026-11-29 | 选中态改为单条目：选子项不高亮父项；hover/selected 取色分离 | Zed `settings_ui.rs:4301`、`tree_view_item.rs:178`；aacode 本次 |
| 2026-11-29 | 修选中底色：gpui opacity 乘 alpha，iced 不能覆盖 a（否则 hover/selected 同色） | aa-ui-iced `tree_view_item.rs` |
| 2026-11-29 | Theme 设置页：Theme Mode 下拉 + Theme Name；theme.mode 持久化 + 系统明暗跟随 | Zed `page_data.rs:557`、`settings/default.json:9`；aacode 本次 |
| 2026-11-29 | 下拉改用同款组件：aa_ui_iced Dropdown + ContextMenuEntry.selected（Zed EnumVariantDropdown） | Zed `settings_ui/components/dropdown.rs`；aa-stack 本次 |
| 2026-11-29 | 分组标题改用 SettingsSectionHeader（muted 小字 + 横线），不是裸 text | Zed `section_items.rs`；aa-stack/aacode 本次 |
| 2026-11-29 | 组件审计：补 Label/Divider/SettingItem/KeybindingHint；当前页面所需组件已同款 | Zed settings_ui imports；aa-stack `90a2991` |
| 2026-11-29 | 剩余组件全补齐：Tooltip/Switch/Scrollable/Banner/NumberField/SettingsInputField/Picker 系列 | Zed settings_ui imports；aacode 本次 |
| 2026-11-29 | nav 边框改成单侧竖线（Zed border_r_1），一级 item 左右间距对齐 | Zed `settings_ui.rs:3219`；aacode 本次 |
| 2026-11-29 | 补 ToastLayer 底部 toast 浮层（计时/epoch/hover 暂停/中键关闭） | Zed `toast_layer.rs`；aa-stack/aacode 本次 |
| 2026-11-29 | 错误 toast 带 CopyButton + copy_text；断连/HostError 走错误通知 | Zed `notifications.rs:1056`；aa-stack/aacode 本次 |
| 2026-11-29 | TreeViewItem 对齐：箭头 22px（IconButton padding）、缩进线 22px 盒、label 14px | Zed `tree_view_item.rs:134/187`、`typography.rs:96`；aacode 本次 |
| 2026-11-29 | 焦点按窗口 id 分开跟踪；设置窗口 TitleBar 也传 focused | Zed `platform_title_bar.rs:113`；aacode 本次 |
| 2026-11-29 | TreeViewItem：导航行无竖直 gap；Disclosure 箭头有自身 hover 底色 | Zed `tree_view_item.rs`、`settings_ui.rs:3233`；aa-stack/aacode 本次 |
| 2026-11-29 | Disclosure 按钮尺寸 22×22（不是 28）；item 内容宽 205 | Zed `icon.rs:63`、`button_like.rs:467/818`；aa-stack 本次 |
| 2026-11-29 | 搜索框底色改 editor_background；TreeViewItem 显式 28px 行高 | Zed `render_search:3049`；aa-stack/aacode 本次 |
| 2026-11-29 | hover 边框同底色，消除「hover 比 selected 小一圈」 | iced button 背景在 border 内侧；aa-stack 本次 |
| 2026-11-29 | 内容区背景改 editor_background + pt_6/px_8；开窗聚焦搜索框 | Zed `settings_ui.rs:4134`；aacode 本次 |
| 2026-11-29 | TreeViewItem 按钮到行左边缘 2→4px（按视觉对比） | 用户观察；aa-stack 本次 |
| 2026-11-29 | Theme 区字号对齐：SettingItem 标题/Dropdown 14px，Theme Name 做成 SettingItem | Zed `button.rs:516`、`typography.rs:96`；aa-stack/aacode 本次 |
| 2026-11-29 | Theme Mode 改回 Static/Dynamic + 对应字段；补 buffer_font 抽象并注册 | Zed `page_data.rs:557`、`section_items.rs:37`；aa-stack/aacode 本次 |
| 2026-11-29 | agent 对话区背景用 editor_background（与 editor/terminal 同色）；纠正误用 panel_background | Zed `editor.rs:13415`、`terminal.rs:3627`；aacode `39ba506` |
| 2026-11-29 | 最终确认：agent 面板根背景同侧边栏（surface），仅输入框 editor_background | 用户观察；aacode 本次 |
| 2026-11-29 | 补 agent 输入区组件：ContextChip、Tooltip.meta(keycaps)、KeybindingHint 键帽 | Zed `inline_prompt_editor.rs`；aa-stack/aacode 本次 |
| 2026-11-29 | 多行编辑器第一版（text_editor）；Enter 发送 / Ctrl+Cmd+Enter 换行 | iced-kit composer；Zed prompt editor；aa-stack/aacode 本次 |
| 2026-11-29 | @ mention 补全（项目目录条目）+ / 斜杠命令菜单 | Zed inline_prompt_editor；aacode 本次 |
| 2026-11-29 | agent 面板整体 UI：header + 气泡 + 底部输入容器；@ 菜单分类外观 | Zed agent panel / AddContextMenu；aa-stack/aacode 本次 |
| 2026-11-29 | 抽到 acp_ui crate，按 Zed ConversationView 做成每会话一个 AgentPanel 实例 | Zed draft_prompt_store / ConversationView；aacode 本次 |
| 2026-11-29 | 消息编辑器改成 Zed 式 strip（editor_background + 顶边框 + 透明编辑器） | Zed `render_message_editor:5655`；aa-stack/aacode 本次 |
| 2026-11-29 | 左下角改 `+` Add Context，右侧发送改图标按钮（Filled）；IconButton 补 icon_color | Zed `render_add_context_button:6944`/`render_send_button:6848`；aa-stack/aacode 本次 |
| 2026-11-29 | 编辑器整体对齐：无 placeholder、限宽居中、右上角展开按钮、tooltip 在上方 | Zed `render_message_editor:5606`；aa-stack/aacode 本次 |
| 2026-11-29 | Filled 底色 element_background；展开按钮可点 Subtle | Zed `button_like.rs:199`；aa-stack/aacode 本次 |
| 2026-11-29 | 纠正 tooltip：在鼠标右下方（mouse+1,1），pl_2/pt_2p5 只是容器内部 padding | Zed `gpui/window.rs:4253`、`tooltip.rs:215`；aa-stack 本次 |
| 2026-11-29 | 编辑器按钮提示改为自定义 Stack 气泡（iced/iced-kit 无组合方向） | iced-kit `overlay/tooltip.rs`；aacode 本次 |
| 2026-11-29 | 回退：先用单方向 Tooltip（Top），去掉自定义坐标气泡 | 用户决定；aacode 本次 |
| 2026-11-29 | tooltip 容器尺寸/字号、发送按钮 accent 图标、编辑器 14px 字号对齐 | Zed `tooltip.rs:208`、`render_send_button`、`inline_prompt_editor.rs:1172`；aa-stack/aacode 本次 |
| 2026-11-29 | 按观察纠正：编辑器 12px（agent_buffer_font_size），tooltip 去掉左上空白 | Zed `default.json:79` + 用户观察；aa-stack 本次 |
| 2026-11-29 | 纠正：展开/发送右边缘对齐；间距指上下（已加大） | 用户观察；aacode 本次 |
| 2026-11-29 | 设置窗口重开时激活：X11/Windows/macOS 用 `gain_focus`，Wayland 用 `request_user_attention` 走 xdg_activation | iced_runtime `window.rs`；aacode 本次 |
| 2026-11-29 | 多窗口输入路由：标题栏/侧边栏消息必须携带 `window_id`；`window::latest()` 在设置窗口打开后会把拖拽/双击作用到设置窗口 | iced `Program::view(window_id)`；aacode 本次 |
| 2026-11-29 | `decorations: false` 的窗口没有系统边框，必须自绘四边/四角热区并调 `window::drag_resize(id, Direction)`（Wayland 走 xdg_toplevel.resize） | iced_runtime `window.rs` + winit；aacode 本次 |
| 2026-11-29 | tooltip 内部对称留白（8/12），meta 不画键帽框 | 用户观察；aa-stack 本次 |
| 2026-11-29 | 编辑器默认 4 行高；Shift+Enter 换行 | Zed `default.json:1423`；aa-stack/aacode 本次 |
| 2026-11-29 | 行数改从 agent.message_editor_min_lines 读，max=min×2，动态长高 | Zed `agent_settings.rs:293`；aacode 本次 |
| 2026-11-29 | 编辑器列 width(Fill)，修复长行后半截被裁 | 用户观察；aacode 本次 |
| 2026-11-29 | 输入区限宽从 agent.max_content_width 读（默认 850，对齐 Zed 左边距） | Zed `default.json:1218`；aacode 本次 |
| 2026-11-30 | max_content_width 改为 Option<usize>，默认空=不限宽；显式填值才限宽 | 用户要求；aacode 本次 |
| 2026-11-30 | 右侧栏无项目时渲染 ProjectEmptyState（不再空白），不预判 worktree | Zed `toggle_dock`/`project_panel.rs:8178`；aacode 本次 |
| 2026-11-30 | 窗口按钮 ↔ 相邻按钮间距 16→12px（主动审美修改，偏离 Zed） | 用户要求；aa-stack/aacode 本次 |
| 2026-11-30 | 未定标题的 Thread 显示 New Thread（标题栏 + 侧栏） | 用户要求；aacode 本次 |
| 2026-11-30 | 面板按钮高亮用 text_accent；空目录显示文件夹图标且隐藏 chevron | Zed `project_panel.rs:7159`；iced_test 截图验证；aacode 本次 |
| 2026-11-29 | 编辑器行去掉多余 Space(Fill)，修复右半字符区被覆盖 | iced Fill 平分规则；aacode 本次 |
| 2026-11-29 | 长行不换行：显式 WordOrGlyph wrapping + iced advanced feature | iced Wrapping 默认值；aa-stack 本次 |
| 2026-11-29 | 纠正字号：message_editor.rs:2122 用 agent_buffer_font_size(12)+等宽 | 用户指出引错文件；aa-stack 本次 |
| 2026-11-29 | 行高显式 Relative(1.618)；编辑器行↔动作行 gap_2=8px | Zed `default.json:54`、`thread_view.rs:5681`；aa-stack/aacode 本次 |
| 2026-11-29 | 首行到顶部 12px（strip 8 + 编辑器行 pt_1 4），去掉编辑器上下 padding | Zed `thread_view.rs:5687`；aa-stack/aacode 本次 |
| 2026-11-29 | 最后行到 + 按钮视觉间距收至 4px（Zed 行间 8 + 我们的额外高度） | 用户观察；aacode 本次 |
| 2026-11-29 | 加载 aa-stack 的 Lilex/IBM Plex Sans；编辑器用 Lilex | `assets/fonts`；aa-stack/aacode 本次 |
| 2026-11-29 | `+` 右边加 Follow agent（Crosshair，toggle）；IconButton 补 toggle_state | Zed `render_follow_toggle:7131`；aa-stack/aacode 本次 |
| 2026-11-29 | 去掉外层多余的 8px 水平缩进，窄窗口编辑器左边距 8px（对齐 Zed） | iced_test 多宽度 bounds 实测；aacode 本次 |
| 2026-11-29 | `+` 与 Follow 间距改 2px（Zed gap_0p5），左组单独 spacing | bounds 实测；aacode 本次 |
| 2026-11-29 | 发送左侧加模型选择按钮（文字+ChevronDown），与发送间距 4px | Zed `language_model_selector.rs:643`；aacode 本次 |
| 2026-11-29 | 模型按钮 tooltip "Change Model"，未选显示 "Select a Model" | 用户纠正；aacode 本次 |
| 2026-11-29 | 发送/展开默认图标比 + 暗（alpha 0.5） | Zed `render_send_button:6889`、`render_message_editor:5698`；aacode 本次 |
| 2026-11-29 | 直接修 image_handle 保留 alpha，废弃混色 workaround | aa-ui-iced `icon.rs`；aa-stack 本次 |
| 2026-11-29 | pt_1 移到编辑器列自身，展开按钮贴行顶（Zed absolute top_0） | bounds 实测；aacode 本次 |
| 2026-11-29 | 展开按钮 hover 恢复不透明度（opacity 0.5→1.0） | Zed `render_message_editor:5698`；aacode `fe9d8a8` |
| 2026-11-29 | 标题改当前会话 id，左对齐放标题栏（不再居中、不再固定 "Agent"） | 用户要求；aacode 本次 |
| 2026-11-29 | 删除面板 header 的会话名/连接状态行（s1、会话 N 个） | 用户要求；aacode 本次 |
| 2026-11-29 | 新增 Pane 区域（主区与右侧边栏之间，默认空；项目面板仍在右侧边栏） | Delta "pane" 概念；aacode `pane.rs` |
| 2026-11-29 | 右侧栏默认项目面板高亮；Changes/Project 可切换；空目录渲染成根节点 | 用户要求；Zed `project_panel.rs:4751`；aacode 本次 |
| 2026-11-29 | 行数用 split('\n') 而非 lines()，末尾换行立即长高 | 用户观察；aacode 本次 |
