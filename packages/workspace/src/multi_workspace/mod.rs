//! 窗口壳：侧边栏 + 主区的 flow 布局。对应 Zed `crates/workspace/src/multi_workspace.rs`。
//!
//! iced 没有绝对定位，侧边栏是主区的兄弟节点：`[左侧栏?, 主区, 右侧栏?]`。
//! 默认左侧栏打开。
//!
//! 这个 crate 只管「哪侧开着、多宽」这类窗口壳状态；侧边栏长什么样、发什么
//! 消息由应用侧实现 [`Sidebar`]。

use aa_theme_iced::Theme as AppTheme;

use iced::{Element, Length};
use iced::widget::Widget;

/// 侧边栏与主区之间拖拽手柄的宽度（Zed `SIDEBAR_RESIZE_HANDLE_SIZE` 同值）。
pub const SIDEBAR_RESIZE_HANDLE_SIZE: f32 = 6.0;

/// 侧边栏停在哪一侧。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarSide {
    #[default]
    Left,
    Right,
}

impl SidebarSide {
    pub fn is_right(self) -> bool {
        matches!(self, SidebarSide::Right)
    }
}

/// 侧边栏契约：组件自己的消息类型 + 渲染。
///
/// 两侧消息类型可以不同，宿主用 [`MultiWorkspace::sidebar_views`] 分别 map。
/// 窗口按钮布局由宿主注入（`button_layout`），侧边栏不自己读系统设置——
/// 否则标题栏让位后侧边栏可能画不出同一组按钮。
pub trait Sidebar {
    /// 组件抛给宿主的消息类型。
    type Message;
    /// 渲染所需的外部数据（由宿主在 view 时派生并传入，组件不自己持有）。
    type ViewData;

    /// header 高度 = 标题栏高度（Zed `platform_title_bar_height`）。
    fn header_height(&self) -> f32;
    fn view<'a>(
        &'a self,
        data: &Self::ViewData,
        theme: &'a AppTheme,
        button_layout: &'a aa_ui_iced::WindowButtonLayout,
        map_window_control: Option<&'a dyn Fn(aa_ui_iced::WindowControl) -> Self::Message>,
        // 宿主浮层（如 Projects 菜单）打开时禁用 header 气泡，避免盖在浮层上。
        disable_tooltips: bool,
    ) -> Element<'a, Self::Message>;
    fn width(&self) -> f32;
    fn set_width(&mut self, width: Option<f32>);
}

/// 窗口壳。应用状态：持有侧边栏与开关，不持有 thread 内容。
#[derive(Debug, Default)]
pub struct MultiWorkspace<L, R> {
    left: Option<L>,
    right: Option<R>,
    left_open: bool,
    right_open: bool,
}

impl<L: Sidebar, R: Sidebar> MultiWorkspace<L, R> {
    pub fn new(left: L, right: R) -> Self {
        Self {
            left: Some(left),
            right: Some(right),
            left_open: true, // 默认打开左侧栏
            right_open: false,
        }
    }

    pub fn toggle(&mut self, side: SidebarSide) {
        match side {
            SidebarSide::Left => self.left_open = !self.left_open,
            SidebarSide::Right => self.right_open = !self.right_open,
        }
    }

    pub fn is_open(&self, side: SidebarSide) -> bool {
        match side {
            SidebarSide::Left => self.left_open && self.left.is_some(),
            SidebarSide::Right => self.right_open && self.right.is_some(),
        }
    }

    pub fn left(&self) -> Option<&L> {
        self.left.as_ref()
    }

    pub fn right(&self) -> Option<&R> {
        self.right.as_ref()
    }

    pub fn left_mut(&mut self) -> Option<&mut L> {
        self.left.as_mut()
    }

    pub fn right_mut(&mut self) -> Option<&mut R> {
        self.right.as_mut()
    }

    /// 设置侧边栏宽度（组件自己 clamp 到 min/max）。
    pub fn set_sidebar_width(&mut self, side: SidebarSide, width: Option<f32>) {
        match side {
            SidebarSide::Left => {
                if let Some(sidebar) = self.left.as_mut() {
                    sidebar.set_width(width);
                }
            }
            SidebarSide::Right => {
                if let Some(sidebar) = self.right.as_mut() {
                    sidebar.set_width(width);
                }
            }
        }
    }

    /// 侧边栏宽度（未开或不存在时 0）。供宿主画贯穿标题栏的竖线用。
    pub fn sidebar_width(&self, side: SidebarSide) -> f32 {
        match side {
            SidebarSide::Left => self
                .left
                .as_ref()
                .filter(|_| self.left_open)
                .map(Sidebar::width)
                .unwrap_or(0.0),
            SidebarSide::Right => self
                .right
                .as_ref()
                .filter(|_| self.right_open)
                .map(Sidebar::width)
                .unwrap_or(0.0),
        }
    }
}

/// 两侧侧边栏的渲染结果，供宿主把标题栏放在上面、主区放在中间。
pub struct SidebarViews<'a, Message> {
    pub left: Option<iced::Element<'a, Message>>,
    pub right: Option<iced::Element<'a, Message>>,
}

impl<L: Sidebar, R: Sidebar> MultiWorkspace<L, R> {
    /// 只渲染两侧侧边栏（不拼主区），让宿主决定标题栏与它们的层级。
    #[allow(clippy::too_many_arguments)]
    pub fn sidebar_views<'a, Message: Clone + 'a + 'static>(
        &'a self,
        left_data: &L::ViewData,
        right_data: &R::ViewData,
        theme: &'a AppTheme,
        button_layout: &'a aa_ui_iced::WindowButtonLayout,
        map_left: impl Fn(L::Message) -> Message + 'a,
        map_right: impl Fn(R::Message) -> Message + 'a,
        map_left_controls: Option<&'a dyn Fn(aa_ui_iced::WindowControl) -> L::Message>,
        map_right_controls: Option<&'a dyn Fn(aa_ui_iced::WindowControl) -> R::Message>,
        disable_tooltips: bool,
    ) -> SidebarViews<'a, Message>
    where
        L::Message: 'a,
        R::Message: 'a,
    {
        let left = if self.is_open(SidebarSide::Left) {
            let sidebar = self.left.as_ref().expect("is_open 已确认存在");
            let content = sidebar
                .view(left_data, theme, button_layout, map_left_controls, disable_tooltips)
                .map(map_left);
            Some(
                iced::widget::container(content)
                    .width(sidebar.width())
                    .height(Length::Fill)
                    .boxed(),
            )
        } else {
            None
        };
        let right = if self.is_open(SidebarSide::Right) {
            let sidebar = self.right.as_ref().expect("is_open 已确认存在");
            let content = sidebar
                .view(right_data, theme, button_layout, map_right_controls, disable_tooltips)
                .map(map_right);
            Some(
                iced::widget::container(content)
                    .width(sidebar.width())
                    .height(Length::Fill)
                    .boxed(),
            )
        } else {
            None
        };
        SidebarViews { left, right }
    }
}
