//! Pane：Agent 主区与右侧边栏之间的区域（对齐 Delta 的 "pane" 概念）。
//!
//! Pane 和右侧边栏是两个独立区域：
//!
//! - 右侧边栏默认显示**项目面板**（见 `right_sidebar`）；
//! - Pane 默认**没有内容**，宽度不计入布局；只有打开标签页（Files / Changes）
//!   时才作为一列出现，位置在主区与右侧边栏之间。
//!
//! Delta 里文件、diff、子会话都是"在对话旁边打开的标签页"，可再 split；
//! 第一版只引入这个区域与打开/关闭状态，不塞未经确认的 UI 内容。

use iced::widget::Widget;
use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{IconButton, IconSize};
use iced::{Element, Length};

/// Pane 里能打开的标签页（Delta 文档：`Files` / `Changes`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Files,
    Changes,
}

impl Tab {
    pub fn label(self) -> &'static str {
        match self {
            Tab::Files => "Files",
            Tab::Changes => "Changes",
        }
    }
}

/// Pane 状态：默认空；打开标签页后占 `width` 宽。
#[derive(Debug)]
pub struct Pane {
    width: f32,
    default_width: f32,
    active: Option<Tab>,
}

impl Default for Pane {
    fn default() -> Self {
        Self::new()
    }
}

impl Pane {
    const MIN_WIDTH: f32 = 240.0;
    const MAX_WIDTH: f32 = 900.0;

    pub fn new() -> Self {
        Self {
            width: 420.0,
            default_width: 420.0,
            active: None,
        }
    }

    /// 默认没有内容。
    pub fn is_empty(&self) -> bool {
        self.active.is_none()
    }

    pub fn active_tab(&self) -> Option<Tab> {
        self.active
    }

    pub fn width(&self) -> f32 {
        if self.is_empty() {
            0.0
        } else {
            self.width
        }
    }

    pub fn set_width(&mut self, width: Option<f32>) {
        self.width = width
            .unwrap_or(self.default_width)
            .clamp(Self::MIN_WIDTH, Self::MAX_WIDTH);
    }

    pub fn update(&mut self, message: Message) {
        match message {
            Message::Open(tab) => self.active = Some(tab),
            Message::Close => self.active = None,
        }
    }

    /// 空 Pane 不渲染；有标签页时是一列（标题栏高度留白 + 标签头 + 空内容区）。
    pub fn view<'a>(&'a self, theme: &'a AppTheme) -> Option<Element<'a, Message>> {
        let tab = self.active?;
        let colors = theme.colors();

        let mut header = iced::widget::row![]
            .spacing(8)
            .align_y(iced::Alignment::Center)
            .padding([0, 8])
            .height(32.0);
        header = header.push(
            iced::widget::text(tab.label())
                .size(13.0)
                .color(colors.text)
                .boxed(),
        );
        header = header.push(iced::widget::Space::new().width(Length::Fill).boxed());
        header = header.push(
            IconButton::new(aa_icons::IconName::Close, Some(Message::Close))
                .icon_size(IconSize::Small)
                .into_element(theme)
                .boxed(),
        );

        let content = iced::widget::column![
            iced::widget::Space::new().height(aa_ui_iced::platform_title_bar_height(16.0)),
            iced::widget::container(header).style(move |_| iced::widget::container::Style {
                background: Some(iced::Background::Color(colors.surface_background)),
                ..iced::widget::container::Style::default()
            }),
            // 标签头下方的 1px 分隔线（iced Border 不支持单边）。
            iced::widget::container(iced::widget::Space::new())
                .width(Length::Fill)
                .height(1.0)
                .style(move |_| iced::widget::container::Style {
                    background: Some(iced::Background::Color(colors.border_variant)),
                    ..iced::widget::container::Style::default()
                }),
            iced::widget::container(iced::widget::Space::new())
                .width(Length::Fill)
                .height(Length::Fill),
        ];

        Some(
            iced::widget::container(content)
                .width(self.width)
                .height(Length::Fill)
                .boxed(),
        )
    }
}

/// Pane 抛给宿主的消息。
#[derive(Debug, Clone)]
pub enum Message {
    Open(Tab),
    Close,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_starts_empty() {
        let pane = Pane::new();
        assert!(pane.is_empty());
        assert_eq!(pane.width(), 0.0);
        assert_eq!(pane.active_tab(), None);
    }

    #[test]
    fn open_then_close() {
        let theme = AppTheme::dark();
        let mut pane = Pane::new();
        pane.update(Message::Open(Tab::Changes));
        assert_eq!(pane.active_tab(), Some(Tab::Changes));
        assert!(pane.width() > 0.0);
        assert!(pane.view(&theme).is_some());
        pane.update(Message::Close);
        assert!(pane.is_empty());
        assert_eq!(pane.width(), 0.0);
        assert!(pane.view(&theme).is_none());
    }

    #[test]
    fn width_clamped() {
        let mut pane = Pane::new();
        pane.update(Message::Open(Tab::Files));
        pane.set_width(Some(1.0));
        assert_eq!(pane.width(), Pane::MIN_WIDTH);
        pane.set_width(Some(2000.0));
        assert_eq!(pane.width(), Pane::MAX_WIDTH);
        pane.set_width(None);
        assert_eq!(pane.width(), 420.0);
    }
}
