//! 两侧侧边栏共用的 header：窗口按钮组 + 切换按钮槽 + 拖拽/双击最大化。
//!
//! 左侧是 `[窗口按钮, 切换/搜索按钮, Fill, 添加项目]`，右侧是
//! `[Fill, 面板按钮, 切换/设置按钮, 窗口按钮]`。镜像布局、同一套尺寸与取色，
//! 所以抽在这里，避免左右两份像素级重复。

use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{WindowButtonLayout, WindowControl, controls_group};
use iced::widget::{Space, row};
use iced::{Alignment, Element, Length};
use workspace::SidebarSide;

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
    let controls = map_window_control.and_then(|map| controls_group(theme, buttons, map));

    // Zed 底部栏搬到顶部，左右各留 p_1 = 4px；有按钮组的一侧归 0，
    // 让按钮组自己的 12px padding 顶上（与标题栏让位时像素一致）。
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
            header = header.push(controls);
        }
        for element in leading {
            header = header.push(element);
        }
        header = header.push(Space::new().width(Length::Fill));
        for element in trailing {
            header = header.push(element);
        }
    } else {
        header = header.push(Space::new().width(Length::Fill));
        for element in trailing {
            header = header.push(element);
        }
        if let Some(controls) = controls {
            header = header.push(controls);
        }
    }

    // header 空白处也能拖窗口（里面的按钮会自己吃掉按下）。
    iced::widget::mouse_area(header)
        .on_press(on_drag)
        .on_double_click(on_double_click)
        .into()
}
