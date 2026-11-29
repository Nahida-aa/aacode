//! 设置界面：模态浮层（对应 Zed 独立设置窗口）。
//!
//! 第一版只有一个真实设置项：`title_bar.button_layout`。左侧分类列表 +
//! 右侧设置项，改动即时生效并写回 settings.jsonc。

use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{Button, IconButton, IconSize};
use iced::widget::{button, container, mouse_area, text, text_input};
use iced::{Alignment, Element, Fill};

/// 设置界面的分类（左侧列表）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Category {
    #[default]
    General,
    TitleBar,
}

/// 设置界面自己的应用状态。
#[derive(Debug)]
pub struct SettingsUi {
    pub open: bool,
    pub category: Category,
    /// 当前按钮布局字符串（platform_default / standard / 自定义 GNOME 字符串）。
    pub button_layout_value: String,
}

impl SettingsUi {
    pub fn new(button_layout_value: String) -> Self {
        Self {
            open: false,
            category: Category::General,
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
    ButtonLayoutInput(String),
    UsePreset(String),
}

/// 排成覆盖物：底层点空白关闭，上层居中面板。
pub fn overlay<'a>(
    state: &'a SettingsUi,
    theme: &'a AppTheme,
) -> Element<'a, Message> {
    let colors = theme.colors();

    let dismiss = mouse_area(
        container(iced::widget::Space::new())
            .width(Fill)
            .height(Fill),
    )
    .on_press(Message::Close);

    let panel = container(
        iced::widget::column![
            iced::widget::row![
                text("Settings").size(16.).color(colors.text),
                iced::widget::Space::new().width(Fill),
                IconButton::new(aa_icons::IconName::GenericClose, Some(Message::Close))
                    .icon_size(IconSize::Small)
                    .into_element(theme),
            ]
            .align_y(Alignment::Center)
            .padding([12, 16]),
            iced::widget::rule::horizontal(1.0).style(move |_| iced::widget::rule::Style {
                color: colors.border_variant,
                radius: 0.0.into(),
                fill_mode: iced::widget::rule::FillMode::Full,
                snap: true,
            }),
            iced::widget::row![category_list(state.category), settings_page(state, theme)]
                .height(Fill),
        ]
        .spacing(0),
    )
    .width(640.0)
    .height(440.0)
    .style(move |_| container::Style {
        background: Some(iced::Background::Color(colors.elevated_surface_background)),
        border: iced::Border {
            color: colors.border_variant,
            width: 1.0,
            radius: 6.0.into(),
        },
        shadow: iced::Shadow {
            offset: iced::Vector::new(0., 8.),
            blur_radius: 24.,
            color: iced::Color::from_rgba(0., 0., 0., 0.42),
        },
        ..container::Style::default()
    });

    let centered = container(panel)
        .width(Fill)
        .height(Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

    iced::widget::stack![dismiss, centered].into()
}

/// 左侧分类列表。
fn category_list<'a>(current: Category) -> Element<'a, Message> {
    fn item<'a>(label: &'static str, category: Category, current: Category) -> Element<'a, Message> {
        let selected = category == current;
        button(text(label).size(13.))
            .on_press(Message::SelectCategory(category))
            .width(Fill)
            .padding([6, 10])
            .style(move |_, status| button::Style {
                background: match status {
                    button::Status::Hovered | button::Status::Pressed => {
                        Some(iced::Background::Color(
                            iced::Color::from_rgba(0.5, 0.5, 0.5, 0.12),
                        ))
                    }
                    _ if selected => Some(iced::Background::Color(
                        iced::Color::from_rgba(0.5, 0.5, 0.5, 0.20),
                    )),
                    _ => None,
                },
                ..button::Style::default()
            })
            .into()
    }

    container(
        iced::widget::column![
            item("General", Category::General, current),
            item("Title Bar", Category::TitleBar, current),
        ]
        .spacing(2),
    )
    .width(150.0)
    .padding([12, 8])
    .into()
}

/// 右侧设置项。
fn settings_page<'a>(state: &'a SettingsUi, theme: &'a AppTheme) -> Element<'a, Message> {
    let colors = theme.colors();
    let mut column = iced::widget::column![].spacing(12);
    column = column.push(
        text(match state.category {
            Category::General => "General",
            Category::TitleBar => "Title Bar",
        })
        .size(16.)
        .color(colors.text),
    );

    if state.category == Category::TitleBar {
        column = column.push(text("Window Button Layout").size(14.).color(colors.text));
        column = column.push(
            text("Choose the built-in layout or enter a GNOME-style string.")
                .size(12.)
                .color(colors.text_muted),
        );
        let presets = iced::widget::row![
            Button::new("Platform Default", Some(Message::UsePreset("platform_default".into())))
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
    } else {
        column = column.push(
            text("设置项会在后续接入。").size(13.).color(colors.text_muted),
        );
    }

    container(column)
        .width(Fill)
        .height(Fill)
        .padding([16, 20])
        .into()
}
