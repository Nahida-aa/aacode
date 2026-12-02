//! 两侧侧边栏共用的 header：窗口按钮组 + 切换按钮槽 + 拖拽/双击最大化。
//!
//! 左侧是 `[窗口按钮, 切换/搜索按钮, Fill, 添加项目]`，右侧是
//! `[Fill, 面板按钮, 切换/设置按钮, 窗口按钮]`。镜像布局、同一套尺寸与取色，
//! 所以抽在这里，避免左右两份像素级重复。

use iced::widget::Widget;
use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{WindowButtonLayout, WindowControl, controls_group_with_padding};
use iced::widget::{Space, row};
use iced::{Alignment, Element, Length};
use workspace::SidebarSide;

/// **主动审美修改**：窗口按钮组与相邻按钮之间的组内边距。
/// 加上 header 自己的 `gap_1`(4px) 后间距 = 12px（Zed 原为 16px）；
/// 贴窗口边缘那一侧仍保留 12px。
const CONTROL_INNER_PADDING: f32 = 8.0;

/// 是否存在指定侧的窗口按钮（决定 header 那侧要不要留 4px padding）。
#[cfg(test)]
pub fn has_controls(layout: &WindowButtonLayout, side: SidebarSide) -> bool {
    let buttons = if side.is_right() {
        &layout.right
    } else {
        &layout.left
    };
    buttons.iter().any(Option::is_some)
}

/// 构造一条侧边栏 header（不含底部 1px 分隔线）。
///
/// `leading` 是贴在窗口按钮一侧的按钮，`trailing` 是贴 Fill 另一侧的按钮；
/// 右侧栏没有 leading，全部按钮都在 trailing 里。
#[allow(clippy::too_many_arguments)]
pub fn view<'a, Message: Clone + 'a>(
    theme: &'a AppTheme,
    button_layout: &WindowButtonLayout,
    side: SidebarSide,
    map_window_control: Option<&'a dyn Fn(WindowControl) -> Message>,
    leading: Vec<Element<'a, Message>>,
    trailing: Vec<Element<'a, Message>>,
    on_drag: Message,
    on_double_click: Message,
) -> Element<'a, Message> {
    let buttons = if side.is_right() {
        &button_layout.right
    } else {
        &button_layout.left
    };
    // 主动审美修改：靠按钮那一侧用 8px，和 header 的 4px gap 相加 = 12px。
    let controls = map_window_control.and_then(|map| {
        let padding = if side.is_right() {
            iced::Padding {
                left: CONTROL_INNER_PADDING,
                right: aa_ui_iced::CAPTION_GROUP_PADDING,
                ..iced::Padding::ZERO
            }
        } else {
            iced::Padding {
                left: aa_ui_iced::CAPTION_GROUP_PADDING,
                right: CONTROL_INNER_PADDING,
                ..iced::Padding::ZERO
            }
        };
        controls_group_with_padding(theme, buttons, map, padding)
    });

    // Zed 底部栏搬到顶部，左右各留 p_1 = 4px；有按钮组的一侧归 0，
    // 让按钮组自己的内边距顶上（贴窗口边 12px，靠按钮侧 8px + 4px gap = 12px）。
    let mut header = row![]
        .spacing(4.0) // Zed header .gap_1()
        .align_y(Alignment::Center)
        .height(aa_ui_iced::platform_title_bar_height(16.0))
        .padding(iced::Padding {
            left: if !side.is_right() && controls.is_some() {
                0.0
            } else {
                4.0
            },
            right: if side.is_right() && controls.is_some() {
                0.0
            } else {
                4.0
            },
            ..iced::Padding::ZERO
        });

    if !side.is_right() {
        if let Some(controls) = controls {
            header = header.push(controls.boxed());
        }
        for element in leading {
            header = header.push(element.boxed());
        }
        header = header.push(Space::new().width(Length::Fill).boxed());
        for element in trailing {
            header = header.push(element.boxed());
        }
    } else {
        header = header.push(Space::new().width(Length::Fill).boxed());
        for element in trailing {
            header = header.push(element.boxed());
        }
        if let Some(controls) = controls {
            header = header.push(controls.boxed());
        }
    }

    // header 空白处也能拖窗口（里面的按钮会自己吃掉按下）。
    iced::widget::mouse_area(header)
        .on_press(on_drag)
        .on_double_click(on_double_click)
        .boxed()
}
