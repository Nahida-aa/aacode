//! 设置界面：模态浮层（对应 Zed 独立设置窗口）。
//!
//! 第一版只有一个真实设置项：`title_bar.button_layout`。左侧分类列表 +
//! 右侧设置项，改动即时生效并写回 settings.jsonc。

use iced::widget::Widget;
use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{
    Button, ContextMenu, Divider, Icon, IconButton, IconButtonShape, IconSize, KeybindingHint,
    Label, LabelSize, Scrollable, SettingItem, SettingsInputField, SettingsSectionHeader,
    SettingsSubSection, TitleBar, TreeViewItem, WindowButtonLayout, WindowControl, theme_picker,
};
use iced::widget::{container, text_input};
use iced::{Alignment, Element, Fill};

/// 设置界面的分类（左侧列表）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Category {
    #[default]
    General,
    Appearance,
    /// agent 相关：provider 列表与线程（Zed 把它们放在 Agent 分组下）。
    Agents,
    /// 连接与环境（Zed 的 Network → Environments / Network → Proxy）。
    Connections,
}

/// 设置页「Environments」里的一行（来自连接目录 + 当前连接状态）。
#[derive(Debug, Clone)]
pub struct ServerEntry {
    pub environment_id: String,
    pub label: String,
    pub host: String,
    /// 设备类型（server / desktop / laptop / mac-mini…），用来选图标。
    pub machine: Option<String>,
    /// 上次连上时 server 的版本号。
    pub version: Option<String>,
    /// 是否就是当前已连接的 server。
    pub connected: bool,
}

/// 导航当前选中的是哪一条（Zed `navbar_entry` 是单个索引，不是按页高亮）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectedNav {
    Root(Category),
    /// 分类下的某个 section（用下标区分，Connections 有 Environments / Network 两个）。
    Section(Category, usize),
}

/// 内置主题名（aa_theme_iced 只有 Catppuccin 深浅两套）。
pub const THEMES: [&str; 2] = ["Catppuccin Latte", "Catppuccin Macchiato"];

/// 左栏顺序：分类名 + 该页的 SectionHeader（也就是它的子项）。数组顺序即界面顺序。
const NAV: [(Category, &str, &[&str]); 4] = [
    (Category::General, "General", &["General Settings"]),
    (Category::Appearance, "Appearance", &["Theme"]),
    (Category::Agents, "Agents", &["Providers", "Threads"]),
    (
        Category::Connections,
        "Connections",
        &["Environments", "Sharing & Access", "Network"],
    ),
];

/// 设置界面自己的应用状态（窗口开没开由宿主的 settings_window id 决定）。
///
/// 主题设置与窗口按钮布局都不在这里存：它们分别归
/// [`crate::theme::ThemeSettings`] 与 [`crate::chrome::Chrome`]，这里只读。
#[derive(Debug)]
pub struct SettingsUi {
    pub category: Category,
    /// Theme Mode 下拉菜单（Zed render_dropdown）。
    pub theme_menu: Option<ContextMenu<Message>>,
    /// dynamic 下的 Mode 菜单。
    pub appearance_menu: Option<ContextMenu<Message>>,
    /// static 下的 Theme Name 选择器菜单。
    pub theme_name_menu: Option<ContextMenu<Message>>,
    /// dynamic 下的 Light Theme 选择器菜单。
    pub light_theme_menu: Option<ContextMenu<Message>>,
    /// dynamic 下的 Dark Theme 选择器菜单。
    pub dark_theme_menu: Option<ContextMenu<Message>>,
    selected_nav: SelectedNav,
    /// 根分类的展开态（子项 = 该页的 SectionHeader）。
    pub expanded: [bool; 4],
    /// 导航栏搜索框（Zed 设置窗口顶部同款）。
    pub search: String,
    /// 当前按钮布局字符串（platform_default / standard / 自定义 GNOME 字符串）。
    pub button_layout_value: String,
    /// 顶层 `proxy`（空串 = 跟随环境变量）。
    pub proxy_value: String,
    /// 已配对的客户端（server 的 `ClientList` 应答；撤销后整份替换）。
    pub clients: Vec<aacode_contracts::ClientSummary>,
}

impl SettingsUi {
    /// 该分类是否展开（搜索时 Zed 强制展开所有）。
    pub fn is_expanded(&self, category: Category) -> bool {
        !self.search.is_empty() || self.expanded[category as usize]
    }

    pub fn select_root(&mut self, category: Category) {
        self.category = category;
        self.selected_nav = SelectedNav::Root(category);
    }

    pub fn select_section(&mut self, category: Category, index: usize) {
        self.category = category;
        self.selected_nav = SelectedNav::Section(category, index);
    }

    pub fn toggle_expanded(&mut self, category: Category) {
        self.expanded[category as usize] = !self.expanded[category as usize];
    }

    pub fn new(button_layout_value: String, proxy_value: String) -> Self {
        Self {
            category: Category::General,
            theme_menu: None,
            appearance_menu: None,
            theme_name_menu: None,
            light_theme_menu: None,
            dark_theme_menu: None,
            selected_nav: SelectedNav::Root(Category::General),
            expanded: [false; 4],
            search: String::new(),
            button_layout_value,
            proxy_value,
            clients: Vec::new(),
        }
    }
}

/// 设置界面的消息（宿主再包一层进 App 的 Message）。
#[derive(Debug, Clone)]
pub enum Message {
    Open,
    SelectCategory(Category),
    SelectSection(Category, usize),
    ToggleCategory(Category),
    SearchInput(String),
    ButtonLayoutInput(String),
    ThemeMode(String),
    ThemeSelection(String),
    ThemeName(String),
    /// dynamic 下的浅色主题名。
    ThemeLight(String),
    /// dynamic 下的深色主题名。
    ThemeDark(String),
    OpenThemeMenu,
    OpenAppearanceMenu,
    OpenThemeNameMenu,
    OpenLightThemeMenu,
    OpenDarkThemeMenu,
    CloseThemeMenu,
    /// 顶层 proxy 输入。
    ProxyInput(String),
    /// 连接目录里的某个 server（参数是 environment_id）。
    ServerConnect(String),
    /// 从连接目录里移除某个 server（参数是 environment_id）。
    ServerRemove(String),
    /// 撤销某个已配对客户端的凭据（参数是 client_id）。
    ClientRevoke(String),
    /// 移除结果（目录与凭据都删完才成功）。
    ServerRemoved(Result<(), String>),
    /// 设置窗口标题栏消息（带窗口 id 由宿主处理）。
    WindowControl(WindowControl),
    DragWindow,
    ToggleMaximize,
    UsePreset(String),
}

/// 搜索框的 widget id（打开设置窗口时自动聚焦）。
pub fn search_input_id() -> iced::widget::Id {
    iced::widget::Id::from("settings-search")
}

/// 独立设置窗口的内容（窗口本身有系统标题栏；对齐 Zed 的 nav + page 两栏）。
pub fn window_view<'a>(
    state: &'a SettingsUi,
    theme_settings: &'a aacode_local_api::ThemeSettings,
    palette: &'a AppTheme,
    // 按值传入：行内容（label/host/environment_id）会克隆进 widget，返回值不借用它。
    servers: Vec<ServerEntry>,
    // agent provider 列表由 server 配置流投影持有，这里只读。
    agents: &'a [acp_types::AgentProvider],
    button_layout: WindowButtonLayout,
    focused: bool,
) -> Element<'a, Message> {
    let colors = palette.colors();

    let nav = container(
        iced::widget::column![
            search_box(state, palette),
            iced::widget::Space::new().height(12.0), // Zed mb_3
            Scrollable::new(category_list(state, palette)).into_element(palette).boxed(),
            Divider::horizontal().faded().into_element(palette).boxed(),
            nav_footer(palette),
        ]
        .spacing(0),
    )
    .width(225.0) // Zed SIDEBAR_WIDTH 226 含 border_r_1；这里 225 + 下面 1px 竖线
    .height(Fill)
    .padding(10.0) // Zed p_2p5
    .style(move |_| container::Style {
        background: Some(iced::Background::Color(colors.panel_background)),
        ..container::Style::default()
    });

    // Zed `.border_r_1()` 只有右侧一条线，不能用 container 的四边 border。
    let nav_border = Divider::vertical()
        .color(colors.border)
        .into_element(palette).boxed();

    let page = container(settings_page(
        state,
        theme_settings,
        &servers,
        agents,
        palette,
    ))
    .width(Fill)
    .height(Fill)
    .padding(iced::Padding {
        top: 24.0, // Zed pt_6
        // Zed 的页内容项各自 px_8（32px），页面容器本身不再左右留白。
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    })
    .style(move |_| container::Style {
        // Zed render_page 用 editor_background（外层窗口才用 background）。
        background: Some(iced::Background::Color(colors.editor_background)),
        ..container::Style::default()
    });

    // Zed 设置窗口（非 macOS）用自绘 PlatformTitleBar：除了窗口按钮没有别的
    // （菜单/标题文本都不加），且按钮布局走全局 title_bar.button_layout。
    let title_bar = TitleBar::new(palette)
        .focused(focused)
        .window_controls(true)
        .button_layout(button_layout)
        .on_drag(Message::DragWindow)
        .on_double_click(Message::ToggleMaximize)
        .on_window_control(Message::WindowControl)
        .into_element();

    let content: Element<'a, Message> = iced::widget::column![
        title_bar,
        iced::widget::row![nav, nav_border, page].height(Fill)
    ]
    .spacing(0)
    .width(Fill)
    .height(Fill)
    .boxed();
    let mut layers: Vec<Element<'a, Message>> = vec![content];
    for menu in [
        &state.theme_menu,
        &state.appearance_menu,
        &state.theme_name_menu,
        &state.light_theme_menu,
        &state.dark_theme_menu,
    ]
    .into_iter()
    .flatten()
    {
        layers.push(menu.overlay(palette, Message::CloseThemeMenu));
    }
    if layers.len() == 1 {
        layers.pop().unwrap()
    } else {
        iced::widget::Stack::with_children(layers).boxed()
    }
}

/// 搜索框：Zed `render_search` 是手搓的 h_flex（放大镜 + editor + 清除按钮），
/// 没有专门的组件；这里按它的尺寸/底色/边框复刻。
fn search_box<'a>(state: &'a SettingsUi, theme: &'a AppTheme) -> Element<'a, Message> {
    let colors = theme.colors();
    let mut content = iced::widget::row![
        Icon::new(aa_icons::IconName::MagnifyingGlass)
            .size(IconSize::Small)
            .color(colors.text_muted)
            .into_element(theme),
        text_input("Search settings…", &state.search)
            .id(search_input_id())
            .on_input(Message::SearchInput)
            .padding(0)
            .style(move |_, _| iced::widget::text_input::Style {
                background: iced::Background::Color(iced::Color::TRANSPARENT),
                border: iced::Border::default(),
                placeholder: colors.text_placeholder,
                value: colors.text,
                selection: colors.element_selection_background,
            }),
    ]
    .spacing(6) // Zed gap_1p5
    .align_y(Alignment::Center);
    if !state.search.is_empty() {
        content = content.push(
            IconButton::new(
                aa_icons::IconName::GenericClose,
                Some(Message::SearchInput(String::new())),
            )
            .icon_size(IconSize::Small)
            .into_element(theme),
        );
    }
    container(content)
        .height(28.0) // Zed h_7
        .padding(iced::Padding {
            top: 4.0,   // py_1
            right: 2.0, // pr_0p5
            bottom: 4.0,
            left: 6.0, // pl_1p5
        })
        .style(move |_| container::Style {
            // Zed render_search 用 editor_background，不是普通 background。
            background: Some(iced::Background::Color(colors.editor_background)),
            border: iced::Border {
                color: colors.border,
                width: 1.0,
                radius: 4.0.into(), // rounded_sm
            },
            ..container::Style::default()
        })
        .boxed()
}

/// 导航底部快捷键提示栏（Zed `settings_ui.rs:3290`：h_8、p_2/pb_0p5、上边框）。
fn nav_footer(theme: &AppTheme) -> Element<'_, Message> {
    container(KeybindingHint::new("Focus Navbar").into_element(theme))
        .width(Fill)
        .height(32.0)
        .padding(iced::Padding {
            top: 8.0,
            right: 8.0,
            bottom: 2.0,
            left: 8.0,
        })
        .boxed()
}

/// 左侧分类列表：Zed 用 `TreeViewItem`，子项就是各页的 SectionHeader
/// （`settings_ui.rs:2140-2151`），根项展开或搜索有内容时才显示。
fn category_list<'a>(state: &'a SettingsUi, theme: &'a AppTheme) -> Element<'a, Message> {
    let query = state.search.to_lowercase();
    // Zed uniform_list 行与行紧挨着，没有 gap。
    let mut items = iced::widget::column![].spacing(0);
    for &(category, label, sections) in &NAV {
        if !query.is_empty()
            && !label.to_lowercase().contains(&query)
            && !sections
                .iter()
                .any(|section| section.to_lowercase().contains(&query))
        {
            continue;
        }
        items = items.push(
            TreeViewItem::new(label)
                .expanded(state.is_expanded(category))
                .selected(state.selected_nav == SelectedNav::Root(category))
                .on_toggle(Message::ToggleCategory(category))
                .on_press(Message::SelectCategory(category))
                .into_element(theme),
        );
        if state.is_expanded(category) {
            for (index, section) in sections.iter().enumerate() {
                items = items.push(
                    TreeViewItem::new(*section)
                        .indent(1)
                        .selected(state.selected_nav == SelectedNav::Section(category, index))
                        .on_press(Message::SelectSection(category, index))
                        .into_element(theme),
                );
            }
        }
    }
    container(items).width(Fill).boxed()
}

/// 设置页里的一行灰字说明（空列表 / 暂无可配置项），与 Environments 空态同款留白。
fn muted_line<'a>(
    text: &'a str,
    colors: &aa_theme_iced::Colors,
    palette: &'a AppTheme,
) -> Element<'a, Message> {
    container(
        Label::new(text.to_owned())
            .size(LabelSize::Small)
            .color(colors.text_muted)
            .into_element(palette).boxed(),
    )
    .width(Fill)
    .padding(iced::Padding {
        top: 16.0,
        right: 32.0,
        bottom: 40.0,
        left: 32.0,
    })
    .boxed()
}

/// provider 状态的展示文案（`AgentStatus` 只有「能不能启动」这一层）。
fn agent_status_label(status: acp_types::AgentStatus) -> &'static str {
    match status {
        acp_types::AgentStatus::Ready => "Ready",
        acp_types::AgentStatus::NotFound => "Not found",
        acp_types::AgentStatus::MissingRunner => "Missing runner",
        acp_types::AgentStatus::Unprepared => "Not prepared",
    }
}

/// 右侧设置项。
fn settings_page<'a>(
    state: &'a SettingsUi,
    theme_settings: &'a aacode_local_api::ThemeSettings,
    servers: &[ServerEntry],
    agents: &'a [acp_types::AgentProvider],
    palette: &'a AppTheme,
) -> Element<'a, Message> {
    let colors = palette.colors();
    // Zed render_page：页标题 Large + mt_2（8）+ mb_3（12）+ px_8（32）；
    // 内容项各自带 px_8，列本身不再加间距。
    let mut column = iced::widget::column![].spacing(0);
    column = column.push(
        container(
            Label::new(match state.category {
                Category::General => "General",
                Category::Appearance => "Appearance",
                Category::Agents => "Agents",
                Category::Connections => "Connections",
            })
            .size(LabelSize::Large)
            .into_element(palette).boxed(),
        )
        .width(Fill)
        .padding(iced::Padding {
            top: 8.0,
            right: 32.0,
            bottom: 12.0,
            left: 32.0,
        })
        .boxed(),
    );

    match state.category {
        Category::General => {
            // Zed 设置页用 SectionHeader 分组；第一页先放 General Settings。
            let mut items = iced::widget::column![].spacing(0);
            items = items.push(SettingsSectionHeader::new("General Settings").into_element(palette).boxed());
            let control = iced::widget::column![
                iced::widget::row![
                    Button::new(
                        "Platform Default",
                        Some(Message::UsePreset("platform_default".into()))
                    )
                    .into_element(palette).boxed(),
                    Button::new("Standard", Some(Message::UsePreset("standard".into())))
                        .into_element(palette).boxed(),
                ]
                .spacing(8),
                SettingsInputField::new(
                    state.button_layout_value.clone(),
                    "close:minimize,maximize",
                    Message::ButtonLayoutInput,
                )
                .into_element(palette).boxed(),
            ]
            .spacing(8)
            .boxed();
            items = items.push(
                SettingItem::new(
                    "Window Button Layout",
                    "Choose the built-in layout or enter a GNOME-style string.",
                    control,
                )
                .last_in_section(true)
                .into_element(palette).boxed(),
            );
            column = column.push(items.boxed());
        }
        Category::Appearance => {
            let mut items = iced::widget::column![].spacing(0);
            items = items.push(SettingsSectionHeader::new("Theme").into_element(palette).boxed());
            let selection_label = if theme_settings.selection == "static" {
                "Static"
            } else {
                "Dynamic"
            };
            // Zed 的 Theme Mode 是 DynamicItem：判别项之后紧跟虚线框里的子字段
            // （static → Theme Name；dynamic → Mode / Light Theme / Dark Theme）。
            items = items.push(
                SettingItem::new(
                    "Theme Mode",
                    "Choose a static, fixed theme or dynamically select themes based on appearance and light/dark modes.",
                    theme_picker(selection_label, Message::OpenThemeMenu, palette),
                )
                .bottom_padding(32.0)
                .into_element(palette).boxed(),
            );

            let mut sub_section = SettingsSubSection::new();
            if theme_settings.selection == "static" {
                sub_section = sub_section.row(
                    SettingItem::new(
                        "Theme Name",
                        "The name of your selected theme.",
                        theme_picker(
                            theme_settings.name.clone(),
                            Message::OpenThemeNameMenu,
                            palette,
                        ),
                    )
                    .sub_field()
                    .into_element(palette).boxed(),
                );
            } else {
                let appearance = match theme_settings.mode.as_str() {
                    "light" => "Light",
                    "dark" => "Dark",
                    _ => "System",
                };
                sub_section = sub_section
                    .row(
                        SettingItem::new(
                            "Mode",
                            "Choose whether to use the selected light or dark theme or to follow your OS appearance configuration.",
                            theme_picker(appearance, Message::OpenAppearanceMenu, palette),
                        )
                        .sub_field()
                        .into_element(palette).boxed(),
                    )
                    .row(
                        SettingItem::new(
                            "Light Theme",
                            "The theme to use when mode is set to light, or when mode is set to system and it is in light mode.",
                            theme_picker(
                                theme_settings.light.clone(),
                                Message::OpenLightThemeMenu,
                                palette,
                            ),
                        )
                        .sub_field()
                        .into_element(palette).boxed(),
                    )
                    .row(
                        SettingItem::new(
                            "Dark Theme",
                            "The theme to use when mode is set to dark, or when mode is set to system and it is in dark mode.",
                            theme_picker(
                                theme_settings.dark.clone(),
                                Message::OpenDarkThemeMenu,
                                palette,
                            ),
                        )
                        .sub_field()
                        .into_element(palette).boxed(),
                    );
            }
            items = items.push(
                sub_section
                    .last_in_section(true)
                    .into_element(palette).boxed(),
            );
            column = column.push(items.boxed());
        }
        Category::Agents => {
            // Providers：server 配置流给的 agent provider 列表（只读，改配置在别处）。
            let mut items = iced::widget::column![].spacing(0);
            items = items.push(SettingsSectionHeader::new("Providers").into_element(palette).boxed());
            if agents.is_empty() {
                items = items.push(muted_line(
                    "No providers yet. The server this window is connected to has none configured.",
                    colors,
                    palette,
                ));
            } else {
                let last_index = agents.len() - 1;
                for (index, agent) in agents.iter().enumerate() {
                    // 标识 + 来源：启动命令只留在 server 内部，不下发客户端。
                    let mut description = agent.agent_id.clone();
                    if agent.discovered {
                        description = format!("{description}  ·  auto-discovered");
                    }
                    if let Some(detail) = &agent.status_detail {
                        description = format!("{description}  ·  {detail}");
                    }
                    let mut item = SettingItem::new(
                        agent.label.clone().unwrap_or_else(|| agent.agent_id.clone()),
                        description,
                        Label::new(agent_status_label(agent.status))
                            .size(LabelSize::Small)
                            .color(colors.text_muted)
                            .into_element(palette)
                            .boxed(),
                    )
                    // 单行布局（Zed `AiSettingItem` / 模型列表式）：图标与
                    // 「名字 + 命令行」同一行垂直居中，避免图标被挤到左上角。
                    .description_inline();
                    // registry agent（含自动发现）：已下载的真实 SVG 优先，未下载/失败
                    // 回退品牌或通用 glyph；用户自定义 ACP 一律通用 glyph。
                    item = if agent.source == acp_types::AgentSource::Registry
                        && let Some(bytes) = crate::acp_registry_icon::cached_icon_bytes(&agent.agent_id)
                    {
                        item.icon_svg(bytes)
                    } else {
                        item.icon(crate::thread_status::agent_descriptor_icon(agent))
                    };
                    items = items.push(
                        item.divider(index != last_index)
                            .last_in_section(index == last_index)
                            .into_element(palette)
                            .boxed(),
                    );
                }
            }
            column = column.push(items.boxed());

            // Threads：线程相关设置（目前还没有可配置项，先如实说明）。
            let mut thread_items = iced::widget::column![].spacing(0);
            thread_items =
                thread_items.push(SettingsSectionHeader::new("Threads").into_element(palette).boxed());
            thread_items = thread_items.push(muted_line(
                "No thread settings yet. Defaults come from the agent you start a thread with.",
                colors,
                palette,
            ));
            column = column.push(thread_items.boxed());
        }
        Category::Connections => {
            let mut items = iced::widget::column![].spacing(0);
            items =
                items.push(SettingsSectionHeader::new("Environments").into_element(palette).boxed());

            if servers.is_empty() {
                // 空列表：Zed 的项占位一样带 px_8 + pt_4 + pb_10。
                items = items.push(
                    container(
                        Label::new(
                            "No environments yet. Connect to a server to save it here.",
                        )
                        .size(LabelSize::Small)
                        .color(colors.text_muted)
                        .into_element(palette).boxed(),
                    )
                    .width(Fill)
                    .padding(iced::Padding {
                        top: 16.0,
                        right: 32.0,
                        bottom: 40.0,
                        left: 32.0,
                    })
                    .boxed(),
                );
            } else {
                let last_index = servers.len() - 1;
                for (index, server) in servers.iter().enumerate() {
                    let mut control = iced::widget::row![].spacing(8).align_y(Alignment::Center);
                    if server.connected {
                        control = control.push(
                            Label::new("Connected")
                                .size(LabelSize::Small)
                                .color(colors.text_muted)
                                .into_element(palette).boxed(),
                        );
                    } else {
                        control = control.push(
                            Button::new(
                                "Connect",
                                Some(Message::ServerConnect(server.environment_id.clone())),
                            )
                            .into_element(palette).boxed(),
                        );
                    }
                    control = control.push(
                        IconButton::new(
                            aa_icons::IconName::GenericClose,
                            Some(Message::ServerRemove(server.environment_id.clone())),
                        )
                        .icon_size(IconSize::Small)
                        .icon_color(colors.text_muted)
                        .shape(IconButtonShape::Square)
                        .into_element(palette).boxed(),
                    );

                    // 第二行：host + 上次连上时的 server 版本号（对齐线程行的环境信息）。
                    let description = match &server.version {
                        Some(version) => format!("{}  ·  v{version}", server.host),
                        None => server.host.clone(),
                    };
                    items = items.push(
                        SettingItem::new(server.label.clone(), description, control.boxed())
                            .icon(crate::thread_status::server_icon(
                                server.machine.as_deref(),
                            ))
                            .divider(index != last_index)
                            .last_in_section(index == last_index)
                            .into_element(palette).boxed(),
                    );
                }
            }
            column = column.push(items.boxed());

            // Sharing & access：这台 server 上「谁连过 / 谁还能连」。
            // 数据来自 `ClientList`，撤销走 `ClientRevoke`（server 随后断开该客户端）。
            // 与 Environments 同一种行样式：标题 + 描述 + 行尾操作。
            let mut sharing_items = iced::widget::column![].spacing(0);
            sharing_items = sharing_items
                .push(SettingsSectionHeader::new("Sharing & Access").into_element(palette).boxed());
            if state.clients.is_empty() {
                sharing_items = sharing_items.push(muted_line(
                    "No paired clients yet. Pair a device with the server's pairing code.",
                    colors,
                    palette,
                ));
            } else {
                let last_index = state.clients.len() - 1;
                for (index, client) in state.clients.iter().enumerate() {
                    let control: Element<'_, Message> = match &client.revoked_at {
                        // 已撤销的仍列出来（看得出「谁曾经连过」），但不再给操作。
                        Some(_) => Label::new("Revoked")
                            .size(LabelSize::Small)
                            .color(colors.text_muted)
                            .into_element(palette).boxed(),
                        None => Button::new(
                            "Revoke",
                            Some(Message::ClientRevoke(client.client_id.clone())),
                        )
                        .into_element(palette).boxed(),
                    };
                    let mut description = format!("{} · v{}", client.kind.label(), client.version);
                    if !client.peer.is_empty() {
                        description.push_str(&format!(" · {}", client.peer));
                    }
                    if !client.last_seen_at.is_empty() {
                        description.push_str(&format!(" · last seen {}", client.last_seen_at));
                    }
                    sharing_items = sharing_items.push(
                        SettingItem::new(client.label.clone(), description, control)
                            .divider(index != last_index)
                            .last_in_section(index == last_index)
                            .into_element(palette).boxed(),
                    );
                }
            }
            column = column.push(sharing_items.boxed());

            // Zed network_page 的 Network 分组：Proxy（顶层 `proxy` 设置）。
            // 这个标题同时是 Connections 左侧树里的第三个子项。
            let mut network_items = iced::widget::column![].spacing(0);
            network_items =
                network_items.push(SettingsSectionHeader::new("Network").into_element(palette).boxed());
            network_items = network_items.push(
                SettingItem::new(
                    "Proxy",
                    "The proxy to use for network requests.",
                    SettingsInputField::new(
                        state.proxy_value.clone(),
                        "http://127.0.0.1:8080",
                        Message::ProxyInput,
                    )
                    .into_element(palette).boxed(),
                )
                .last_in_section(true)
                .into_element(palette).boxed(),
            );
            column = column.push(network_items.boxed());
        }
    }

    Scrollable::new(column.boxed()).into_element(palette).boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Connections 的子项顺序：Environments → Sharing & Access → Network。
    #[test]
    fn connections_lists_sharing_between_environments_and_network() {
        assert_eq!(
            NAV[3].2,
            ["Environments", "Sharing & Access", "Network"]
        );
    }

    #[test]
    fn nav_places_agents_between_appearance_and_connections() {
        let labels: Vec<&str> = NAV.iter().map(|(_, label, _)| *label).collect();
        assert_eq!(labels, ["General", "Appearance", "Agents", "Connections"]);
        assert_eq!(NAV[2].0, Category::Agents);
        assert_eq!(NAV[2].2, ["Providers", "Threads"]);
        // 每个分类都占 `expanded` 的一个槽位。
        assert_eq!(NAV.len(), SettingsUi::new("standard".to_owned(), String::new()).expanded.len());
    }

    #[test]
    fn toggle_category_expands_and_search_forces_expanded() {
        let mut ui = SettingsUi::new("standard".to_owned(), String::new());
        assert!(!ui.is_expanded(Category::General));
        ui.toggle_expanded(Category::General);
        assert!(ui.is_expanded(Category::General));
        ui.toggle_expanded(Category::General);
        assert!(!ui.is_expanded(Category::General));
        ui.search = "Theme".to_owned();
        assert!(ui.is_expanded(Category::Appearance));
    }

    #[test]
    fn connections_category_uses_its_own_nav_slot() {
        let mut ui = SettingsUi::new("standard".to_owned(), String::new());
        ui.select_section(Category::Connections, 1);
        assert_eq!(ui.category, Category::Connections);
        assert!(matches!(
            ui.selected_nav,
            SelectedNav::Section(Category::Connections, 1)
        ));
        assert!(!ui.is_expanded(Category::Connections));
        ui.toggle_expanded(Category::Connections);
        assert!(ui.is_expanded(Category::Connections));
        assert!(!ui.is_expanded(Category::General));
    }

    #[test]
    fn selecting_section_does_not_select_root() {
        let mut ui = SettingsUi::new("standard".to_owned(), String::new());
        ui.select_section(Category::Appearance, 0);
        assert_eq!(ui.category, Category::Appearance);
        assert!(matches!(
            ui.selected_nav,
            SelectedNav::Section(Category::Appearance, 0)
        ));
        assert!(matches!(ui.selected_nav, SelectedNav::Root(_)) == false);
        ui.select_root(Category::General);
        assert!(matches!(
            ui.selected_nav,
            SelectedNav::Root(Category::General)
        ));
    }
}
