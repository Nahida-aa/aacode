---
name: iced
description: iced 0.14 的实际 API 与本项目惯例。写或改 aacode 桌面端的 iced 代码前必读：Application 是函数式构建器（不是 trait）、boot/update/view/subscription 签名、Task/Subscription、组件化（struct+Message+view 函数）、Element::map、flow layout 限制、侧边栏拖拽与字体注册。参考本地 aa-term 实例。
---

# iced 0.14（本项目桌面端）

> **维护状态**：iced `0.14.0`，核对日期 **2026-11-29**，来源：本地 iced 源码
> `~/.cargo/registry/src/*/iced-0.14.0/src/application.rs` + `aa-term` 实例。
>
> **这个技能会过时。每次用它之前都要核对，发现错或版本变了立刻改本文件，并在「更新记录」追加一行（日期 + 改了什么 + 依据）。**
>
> Zed/gpui 对照与 Zed 式 UI 细节在 `.agents/skills/iced-zed-gpui/SKILL.md`；组件定义方式在 `.agents/skills/iced-components/SKILL.md`。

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
| 2026-12-01 | 设置分类 Network → Connections；Proxy 所在 "Network" 标题成为 Connections 下第二个子项 | 用户要求；aacode 本次 |
| 2026-12-01 | 线程侧边栏无项目时渲染 ProjectEmptyState（Open Project），有项目无线程仍是 No threads yet | Zed `sidebar.rs:7577/2714`；iced_test 验证；aacode 本次 |
| 2026-12-01 | 两侧空 UI 抽成 aa_ui_iced::ProjectEmptyState（Zed `ui/src/components/project_empty_state.rs` 同款） | Zed 单一组件 + label 参数；aa-stack/aacode 本次 |
| 2026-12-01 | ProjectEmptyState 样式逐项对齐 Zed：p_4=16 / w_48=192 / gap_1=4 / Small+mb_2 / full_width / XSmall or / Border 分隔线 / id=empty-state-{label}；功能差异：无键位提示/focus tracking、Clone Repository 未实现（不放假按钮） | Zed `project_empty_state.rs:47-105`；aa-stack 本次 |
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
| 2026-12-01 | Zed/gpui 对照与 Zed UI 细节迁出到 `iced-zed-gpui`；本技能只保留 iced API 与项目惯例 | 用户要求按主题拆分 |
