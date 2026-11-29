//! 右侧边栏：顶栏切换按钮 + 占位内容面板。
//!
//! 与左侧栏对称：侧边栏打开时，切换按钮画在 sidebar header 内、与标题栏等高；
//! 关闭时由标题栏右端画切换按钮。窗口按钮让位时也由 header 画同一组。
//! 目前内容还没设计，先用占位文字——不自行编造未确认的面板。

use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{
    IconButton, IconSize, WindowButtonLayout, WindowControl, controls_group_with_padding,
};
use iced::widget::{container, row, rule, text};
use iced::{Alignment, Element, Length};
use workspace::Sidebar;

use crate::sidebar::SidebarMessage;

/// 右侧边栏应用状态（宽度之类归组件自己，见 `impl Sidebar`）。
#[derive(Debug)]
pub struct RightSidebar {
    width: f32,
    default_width: f32,
    button_layout: WindowButtonLayout,
}

impl Default for RightSidebar {
    fn default() -> Self {
        Self::new()
    }
}

impl RightSidebar {
    pub fn new() -> Self {
        Self {
            width: 260.0,
            default_width: 260.0,
            button_layout: WindowButtonLayout::read_from_system(),
        }
    }

    /// 宿主把设置里的窗口按钮布局注入进来（不能各自再读系统，否则与标题栏不一致）。
    pub fn set_button_layout(&mut self, layout: WindowButtonLayout) {
        self.button_layout = layout;
    }

    pub fn button_layout(&self) -> WindowButtonLayout {
        self.button_layout
    }
}

/// 渲染整条右侧栏；复用左侧栏的消息类型，只发 Toggle / WindowControl。
pub fn view<'a, Message: Clone + 'a>(
    state: &'a RightSidebar,
    theme: &'a AppTheme,
    on_message: impl Fn(SidebarMessage) -> Message + 'a,
    map_window_control: Option<&'a dyn Fn(WindowControl) -> Message>,
    button_layout: &WindowButtonLayout,
) -> Element<'a, Message> {
    use std::rc::Rc;

    let on_message: Rc<dyn Fn(SidebarMessage) -> Message + 'a> = Rc::new(on_message);
    let colors = theme.colors();

    // 右侧栏 header 是左侧栏的镜像：Fill 推开 → 切换按钮 → 右窗口按钮组，
    // 这样关闭/打开两种状态下切换按钮和窗口按钮的横向位置不变。
    // 设计上是 Zed 底部栏搬到顶部，左右各留 `p_1` = 4px（不是 header 的 6px）。
    let mut header = row![]
        .spacing(4.0) // Zed header .gap_1()：窗口按钮组的 12px 之外再叠 4px
        .align_y(Alignment::Center)
        .height(aa_ui_iced::platform_title_bar_height(16.0))
        .padding(iced::Padding {
            left: 4.0,
            // 有按钮组的一侧归 0：按钮组自己的 12px 顶上，和标题栏关闭侧边栏时同款。
            right: if button_layout.right.iter().any(Option::is_some) { 0.0 } else { 4.0 },
            ..Default::default()
        })
        .push(iced::widget::Space::new().width(Length::Fill));

    // Changes Panel 按钮（Diff 图标 = 上加号/下减号），放 Project Panel 左边。
    let changes = Rc::clone(&on_message);
    header = header.push(
        IconButton::new(
            aa_icons::IconName::Diff,
            Some(changes(SidebarMessage::ChangesPanel)),
        )
        .icon_size(IconSize::Small)
        .into_element(theme),
    );
    // Project Panel 按钮（Zed project_panel.rs:8302 用 FileTree 图标 + "Project Panel" tooltip）。
    // 放在切换按钮左侧；只在右侧栏打开时可见（本组件只在打开时渲染）。
    let project_panel = Rc::clone(&on_message);
    header = header.push(
        IconButton::new(
            aa_icons::IconName::FileTree,
            Some(project_panel(SidebarMessage::ProjectPanel)),
        )
        .icon_size(IconSize::Small)
        .into_element(theme),
    );
    let toggle = Rc::clone(&on_message);
    header = header.push(
        IconButton::new(
            aa_icons::IconName::ThreadsSidebarRightOpen,
            Some(toggle(SidebarMessage::Toggle)),
        )
        .icon_size(IconSize::Small)
        .into_element(theme),
    );
    if let Some(map) = map_window_control {
        if let Some(controls) = controls_group_with_padding(
            theme,
            &button_layout.right,
            map,
            iced::Padding {
                // 窗口按钮组自己左右各 12px（Zed LinuxWindowControls 的 px_3）；
                // 与切换按钮之间再由 header 的 gap_1 叠 4px，合计 16px。
                left: aa_ui_iced::CAPTION_GROUP_PADDING,
                right: aa_ui_iced::CAPTION_GROUP_PADDING,
                ..Default::default()
            },
        ) {
            header = header.push(controls);
        }
    }

    // header 空白处拖拽窗口（与标题栏同款；按钮自己吃掉按下事件）。
    let drag = Rc::clone(&on_message);
    let zoom = Rc::clone(&on_message);
    let header = iced::widget::mouse_area(header)
        .on_press(drag(SidebarMessage::DragWindow))
        .on_double_click(zoom(SidebarMessage::WindowControl(WindowControl::Maximize)));

    let header_rule = rule::horizontal(1.0).style(move |_| rule::Style {
        color: colors.border,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
        snap: true,
    });

    // 内容还没设计，不编造面板；只放占位文字。
    let body = container(text("右侧栏（待接入）").color(colors.text_muted))
        .width(Length::Fill)
        .height(Length::Fill);

    // 背景必须包住整列（含 header），否则 header 露出窗口底色。
    // 和左侧栏同款：背景贯穿全高。
    let content = container(
        iced::widget::column![header, header_rule, body]
            .spacing(0)
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(move |_| container::Style {
        background: Some(colors.surface_background.into()),
        ..container::Style::default()
    });

    // 右侧栏的竖线在左边缘（Zed `border_l_1`），左侧栏在右边缘。
    let separator = rule::vertical(1.0).style(move |_| rule::Style {
        color: colors.border,
        radius: 0.0.into(),
        fill_mode: rule::FillMode::Full,
        snap: true,
    });
    row![separator, content]
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

impl Sidebar for RightSidebar {
    type Message = SidebarMessage;

    fn header_height(&self) -> f32 {
        aa_ui_iced::platform_title_bar_height(16.0)
    }

    fn view<'a>(
        &'a self,
        theme: &'a AppTheme,
        map_window_control: Option<&'a dyn Fn(WindowControl) -> Self::Message>,
    ) -> Element<'a, Self::Message> {
        view(
            self,
            theme,
            |message| message,
            map_window_control,
            &self.button_layout,
        )
    }

    fn width(&self) -> f32 {
        self.width
    }

    fn set_width(&mut self, width: Option<f32>) {
        self.width = width
            .unwrap_or(self.default_width)
            .clamp(crate::sidebar::THREADS_LIST_MIN_WIDTH, crate::sidebar::THREADS_LIST_MAX_WIDTH);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_is_clamped() {
        let mut sidebar = RightSidebar::new();
        sidebar.set_width(Some(1.0));
        assert_eq!(sidebar.width(), crate::sidebar::THREADS_LIST_MIN_WIDTH);
        sidebar.set_width(Some(9999.0));
        assert_eq!(sidebar.width(), crate::sidebar::THREADS_LIST_MAX_WIDTH);
    }
}
