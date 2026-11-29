//! 设置界面：模态浮层（对应 Zed 独立设置窗口）。
//!
//! 第一版只有一个真实设置项：`title_bar.button_layout`。左侧分类列表 +
//! 右侧设置项，改动即时生效并写回 settings.jsonc。

use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{
    Button, ContextMenu, ContextMenuEntry, Dropdown, Icon, IconButton, IconSize,
    SettingsSectionHeader, TitleBar, TreeViewItem, WindowButtonLayout, WindowControl,
};
use iced::widget::{container, text, text_input};
use iced::{Alignment, Element, Fill};

/// 设置界面的分类（左侧列表）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Category {
    #[default]
    General,
    Appearance,
}

/// 导航当前选中的是哪一条（Zed `navbar_entry` 是单个索引，不是按页高亮）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectedNav {
    Root(Category),
    Section(Category),
}

/// 设置界面自己的应用状态（窗口开没开由宿主的 settings_window id 决定）。
#[derive(Debug)]
pub struct SettingsUi {
    pub category: Category,
    /// 当前主题模式（dark / light / system）。
    pub theme_mode: String,
    /// Theme Mode 下拉菜单（Zed render_dropdown）。
    pub theme_menu: Option<ContextMenu<Message>>,
    selected_nav: SelectedNav,
    /// 根分类的展开态（子项 = 该页的 SectionHeader）。
    pub expanded: [bool; 2],
    /// 导航栏搜索框（Zed 设置窗口顶部同款）。
    pub search: String,
    /// 当前按钮布局字符串（platform_default / standard / 自定义 GNOME 字符串）。
    pub button_layout_value: String,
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

    pub fn select_section(&mut self, category: Category) {
        self.category = category;
        self.selected_nav = SelectedNav::Section(category);
    }

    pub fn toggle_expanded(&mut self, category: Category) {
        self.expanded[category as usize] = !self.expanded[category as usize];
    }

    pub fn new(button_layout_value: String, theme_mode: String) -> Self {
        Self {
            category: Category::General,
            theme_mode,
            theme_menu: None,
            selected_nav: SelectedNav::Root(Category::General),
            expanded: [false, false],
            search: String::new(),
            button_layout_value,
        }
    }
}

/// 设置界面的消息（宿主再包一层进 App 的 Message）。
#[derive(Debug, Clone)]
pub enum Message {
    Open,
    Close,
    SelectCategory(Category),
    SelectSection(Category),
    ToggleCategory(Category),
    SearchInput(String),
    ButtonLayoutInput(String),
    ThemeMode(String),
    OpenThemeMenu,
    CloseThemeMenu,
    /// 设置窗口标题栏消息（带窗口 id 由宿主处理）。
    WindowControl(WindowControl),
    DragWindow,
    ToggleMaximize,
    UsePreset(String),
}

/// 独立设置窗口的内容（窗口本身有系统标题栏；对齐 Zed 的 nav + page 两栏）。
pub fn window_view<'a>(
    state: &'a SettingsUi,
    theme: &'a AppTheme,
    button_layout: WindowButtonLayout,
) -> Element<'a, Message> {
    let colors = theme.colors();

    let nav = container(
        iced::widget::column![
            search_box(state, theme),
            iced::widget::Space::new().height(12.0), // Zed mb_3
            container(category_list(state, theme)).height(Fill),
            iced::widget::rule::horizontal(1.0).style(move |_| iced::widget::rule::Style {
                color: colors.border_variant,
                radius: 0.0.into(),
                fill_mode: iced::widget::rule::FillMode::Full,
                snap: true,
            }),
            nav_footer(theme),
        ]
        .spacing(0)
    )
    .width(226.0) // Zed SIDEBAR_WIDTH
    .height(Fill)
    .padding(10.0) // Zed p_2p5
    .style(move |_| container::Style {
        background: Some(iced::Background::Color(colors.panel_background)),
        border: iced::Border {
            color: colors.border,
            width: 1.0,
            radius: 0.0.into(),
        },
        ..container::Style::default()
    });

    let page = container(settings_page(state, theme))
        .width(Fill)
        .height(Fill)
        .padding([16, 20])
        .style(move |_| container::Style {
            background: Some(iced::Background::Color(colors.background)),
            ..container::Style::default()
        });

    // Zed 设置窗口（非 macOS）用自绘 PlatformTitleBar：除了窗口按钮没有别的
    // （菜单/标题文本都不加），且按钮布局走全局 title_bar.button_layout。
    let title_bar = TitleBar::new(theme)
        .window_controls(true)
        .button_layout(button_layout)
        .on_drag(Message::DragWindow)
        .on_double_click(Message::ToggleMaximize)
        .on_window_control(Message::WindowControl)
        .into_element();

    let content: Element<'a, Message> =
        iced::widget::column![title_bar, iced::widget::row![nav, page].height(Fill)]
            .spacing(0)
            .width(Fill)
            .height(Fill)
            .into();
    if let Some(menu) = &state.theme_menu {
        iced::widget::stack![content, menu.overlay(theme, Message::CloseThemeMenu)].into()
    } else {
        content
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
            .on_input(Message::SearchInput)
            .padding(0)
            .style(move |_, _| iced::widget::text_input::Style {
                background: iced::Background::Color(iced::Color::TRANSPARENT),
                border: iced::Border::default(),
                icon: colors.text_muted,
                placeholder: colors.text_placeholder,
                value: colors.text,
                selection: colors.text_accent,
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
            left: 6.0,  // pl_1p5
        })
        .style(move |_| container::Style {
            background: Some(iced::Background::Color(colors.background)),
            border: iced::Border {
                color: colors.border,
                width: 1.0,
                radius: 4.0.into(), // rounded_sm
            },
            ..container::Style::default()
        })
        .into()
}

/// 导航底部快捷键提示栏（Zed `settings_ui.rs:3290`：h_8、p_2/pb_0p5、上边框）。
fn nav_footer(theme: &AppTheme) -> Element<'_, Message> {
    let colors = theme.colors();
    container(text("Focus Navbar").size(12.).color(colors.text_muted))
        .width(Fill)
        .height(32.0)
        .padding(iced::Padding {
            top: 8.0,
            right: 8.0,
            bottom: 2.0,
            left: 8.0,
        })
        .into()
}

/// 左侧分类列表：Zed 用 `TreeViewItem`，子项就是各页的 SectionHeader
/// （`settings_ui.rs:2140-2151`），根项展开或搜索有内容时才显示。
fn category_list<'a>(state: &'a SettingsUi, theme: &'a AppTheme) -> Element<'a, Message> {
    let query = state.search.to_lowercase();
    let mut items = iced::widget::column![].spacing(2);
    for (category, label, section) in [
        (Category::General, "General", "General Settings"),
        (Category::Appearance, "Appearance", "Theme"),
    ] {
        if !query.is_empty() && !label.to_lowercase().contains(&query)
            && !section.to_lowercase().contains(&query)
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
            items = items.push(
                TreeViewItem::new(section)
                    .indent(1)
                    .selected(state.selected_nav == SelectedNav::Section(category))
                    .on_press(Message::SelectSection(category))
                    .into_element(theme),
            );
        }
    }
    container(items).width(Fill).into()
}

/// 右侧设置项。
fn settings_page<'a>(state: &'a SettingsUi, theme: &'a AppTheme) -> Element<'a, Message> {
    let colors = theme.colors();
    let mut column = iced::widget::column![].spacing(12);
    column = column.push(
        text(match state.category {
            Category::General => "General",
            Category::Appearance => "Appearance",
        })
        .size(16.)
        .color(colors.text),
    );

    match state.category {
        Category::General => {
            // Zed 设置页用 SectionHeader 分组；第一页先放 General Settings。
            column = column.push(
                SettingsSectionHeader::new("General Settings").into_element(theme),
            );
            column = column.push(
                text("Window Button Layout").size(13.).color(colors.text),
            );
            column = column.push(
                text("Choose the built-in layout or enter a GNOME-style string.")
                    .size(12.)
                    .color(colors.text_muted),
            );
            let presets = iced::widget::row![
                Button::new(
                    "Platform Default",
                    Some(Message::UsePreset("platform_default".into()))
                )
                .into_element(theme),
                Button::new("Standard", Some(Message::UsePreset("standard".into())))
                    .into_element(theme),
            ]
            .spacing(8);
            column = column.push(presets);
            column = column.push(
                text_input("close:minimize,maximize", &state.button_layout_value)
                    .on_input(Message::ButtonLayoutInput)
                    .padding(8),
            );
        }
        Category::Appearance => {
            column = column.push(SettingsSectionHeader::new("Theme").into_element(theme));
            column = column.push(
                text("Theme Mode").size(13.).color(colors.text),
            );
            column = column.push(
                text("Choose a static, fixed theme or dynamically select themes based on appearance and light/dark modes.")
                    .size(12.)
                    .color(colors.text_muted),
            );
            let label = match state.theme_mode.as_str() {
                "light" => "Light",
                "dark" => "Dark",
                _ => "System",
            };
            column = column.push(
                Dropdown::new(format!("Theme Mode: {label}"), Message::OpenThemeMenu)
                    .into_element(theme),
            );
            // Zed Theme Name 字段；内置主题只有两套，按模式推导显示。
            let theme_name = match state.theme_mode.as_str() {
                "light" => "Catppuccin Latte",
                "dark" => "Catppuccin Macchiato",
                _ => "Follows system appearance",
            };
            column = column.push(text(theme_name).size(12.).color(colors.text_muted));
        }
    }

    container(column)
        .width(Fill)
        .height(Fill)
        .padding([16, 20])
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_category_expands_and_search_forces_expanded() {
        let mut ui = SettingsUi::new("standard".into(), "system".into());
        assert!(!ui.is_expanded(Category::General));
        ui.toggle_expanded(Category::General);
        assert!(ui.is_expanded(Category::General));
        ui.toggle_expanded(Category::General);
        assert!(!ui.is_expanded(Category::General));
        ui.search = "Theme".into();
        assert!(ui.is_expanded(Category::Appearance));
    }

    #[test]
    fn selecting_section_does_not_select_root() {
        let mut ui = SettingsUi::new("standard".into(), "system".into());
        ui.select_section(Category::Appearance);
        assert_eq!(ui.category, Category::Appearance);
        assert!(matches!(
            ui.selected_nav,
            SelectedNav::Section(Category::Appearance)
        ));
        assert!(matches!(ui.selected_nav, SelectedNav::Root(_)) == false);
        ui.select_root(Category::General);
        assert!(matches!(ui.selected_nav, SelectedNav::Root(Category::General)));
    }
}
