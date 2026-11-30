---
name: iced-zed-gpui
description: 把 Zed 的 gpui 写法与 Zed 式 UI 细节翻译成 iced 0.14/aacode 的对照与实现记录。设计 aacode 桌面端 UI、移植 Zed Thread/AcpThread/Workspace 概念、或纠结「iced 有没有 gpui 那个能力」时读。含 aa-term 已解决的现实问题（无绝对定位、侧边栏手柄、全局指针）。基于事实对照，不写取舍。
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


## 从 iced 技能迁入的 Zed UI 细节

以下内容原先散在 `iced` 技能里，2026-12-01 按主题迁到本技能。
注意：早期的「手柄做成真实布局空间」已被后面的 **Stack 透明 overlay** 方案取代，以靠后的修正为准。

## 布局限制（与 gpui 的关键差别）

- **只有 flow 布局**：`row` / `column` / `container` 嵌套，**没有绝对定位 / overlay**。
- 后果：Zed 那种浮在内容边缘的侧边栏手柄，iced 摆不进布局。aa-term 的做法是把 6px 手柄做成**真实布局空间**，并用主区底色填缝（`multi_workspace/mod.rs:235` 的 `main_background` 注释）。
- **拖拽要用全局指针事件**：手柄控件只在指针位于命中区时才收到事件，拖快会丢。aa-term 按下时只发一条消息，之后由全局指针事件驱动（`main.rs` 的 `sidebar_resize`）。
- 没有 `rem`：尺寸按字号算（如 `title_bar_height()`）。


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

**2026-12-01 更正**：早期记录说「根背景用 `surface_background`，`panel_background` 是覆盖层」是错的。
查 Zed 源码后，agent 面板根、ConversationView 根、dock 都是 `panel_background`；
sidebar 根是 `background.blend(panel_background)`，默认主题下解析成同一颜色。
我们已在 commit `34e2807` 把**侧边栏根和 agent 面板根都改成 `panel_background`**，
只有输入区 strip 用 `editor_background`（base `0x24273a`，与 `terminal.background` 同值）。
半透明主题下 Zed 会强制合成到 `background`，我们目前直接用 `panel_background`，这点仍有差异。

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
| 2026-11-29 | 初版；记录无绝对定位 / 手柄拖拽 / 字体等 5 个现实问题 | aa-term `main.rs` + `multi_workspace/mod.rs`；Zed 本地克隆 |
| 2026-11-29 | 补「两个根」对照；命名规则改为都不加 `State` 后缀 | Zed `main.rs:656` / `workspace.rs:2428`；项目决定 |
| 2026-11-29 | 补组件形态 / 组件状态 / 组件复用三行对照 | aa-term `sidebar/src/lib.rs`、`workspace/multi_workspace/mod.rs:86` |
| 2026-11-29 | 补窗口装饰 / 按钮布局两行对照 | aa-term `main.rs:1745`；aa-ui-iced `title_bar.rs` 模块头 |
| 2026-11-29 | 补侧边栏竖线对照（Zed CSD 贯穿 vs iced Stack 叠 rule） | Zed/aa-zed `sidebar.rs` 的 `Decorations::Client` + `border_r_1`；aacode `desktop/src/main.rs` |
| 2026-11-29 | **纠正**：标题栏只覆盖主区，sidebar 自画等高 header；删 Stack overlay 改 sidebar 内 rule | Zed `multi_workspace.rs:2178` + `sidebar.rs:7601/8250`；aa-zed `sidebar.rs:7947/7375` |
| 2026-11-29 | 补切换按钮对照：Zed 两个按钮 vs aacode 固定按钮（Stack overlay） | Zed `sidebar.rs:7715` + `status_bar.rs:253`；aacode `desktop/src/main.rs` |
| 2026-11-29 | **纠正**：Stack overlay 只固定单个按钮，不是 Zed 的整体方案。改为标题栏横跨全窗 + sidebar 打开时标题栏让位 + sidebar header 用同一 controls_group 画按钮，像素不变 | Zed `platform_title_bar.rs:36/351` + `sidebar.rs:7646`；aacode `c6e13a5` |
| 2026-11-29 | **再纠正**：标题栏并不横跨全窗——Workspace 自身 flex_col，title_bar 是其第一个 child；MultiWorkspace 把 sidebar 与 workspace 列并排。顶部左侧是 sidebar 等高 header，竖线越过顶部 | Zed `workspace.rs:10155` + `multi_workspace.rs:2249`；aacode `3adfa98` |
| 2026-12-01 | 从 `iced` 技能迁入「布局限制」及全部 Zed UI 细节章节；技能改名 `iced-zed-gpui` | 用户要求按主题拆分；iced/SKILL.md 原内容 |
| 2026-12-01 | 更正背景色旧结论：侧边栏与 agent 面板根都是 `panel_background` | Zed `agent_panel.rs:6731` / `sidebar.rs:8249`；aacode `34e2807` |
