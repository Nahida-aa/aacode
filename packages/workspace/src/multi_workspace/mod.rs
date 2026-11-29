//! 窗口壳：侧边栏 + 主区的 flow 布局。对应 Zed `crates/workspace/src/multi_workspace.rs`。
//!
//! iced 没有绝对定位，侧边栏是主区的兄弟节点：`[左侧栏?, 主区, 右侧栏?]`。
//! 默认左侧栏打开。

use aa_theme_iced::Theme as AppTheme;
use iced::widget::row;
use std::rc::Rc;

use iced::{Element, Length};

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

/// 侧边栏契约：`view` 直接产出宿主消息，省掉第一版不需要的关联 Message。
/// 等 thread 列表接入、侧边栏要自己发消息时，再加关联类型并用 `Element::map`。
pub trait Sidebar {
    /// 组件抛给宿主的消息类型；宿主用 `layout` 的 `map` 并进自己的 Message。
    type Message;

    /// header 高度 = 标题栏高度（Zed `platform_title_bar_height`）。
    fn header_height(&self) -> f32;
    fn view<'a>(
        &'a self,
        theme: &'a AppTheme,
        map_window_control: Option<&'a dyn Fn(aa_ui_iced::WindowControl) -> Self::Message>,
    ) -> Element<'a, Self::Message>;
    fn width(&self) -> f32;
    fn set_width(&mut self, width: Option<f32>);
}

/// 应用状态：哪一侧开着。由 `boot` 建、`update` 改、`view` 读。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidebarRenderState {
    pub open: bool,
    pub side: SidebarSide,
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

    /// 侧边栏宽度（未开或不存在时 0）。供宿主画贯穿标题栏的竖线用。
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

    /// 排出 `[左侧栏?, 主区, 右侧栏?]`。两侧消息类型可以不同，分别映射。
    pub fn layout<'a, Message: Clone + 'a>(
        &'a self,
        theme: &'a AppTheme,
        main: Element<'a, Message>,
        map_left: impl Fn(L::Message) -> Message + 'a,
        map_right: impl Fn(R::Message) -> Message + 'a,
    ) -> Element<'a, Message> {
        let map_left: Rc<dyn Fn(L::Message) -> Message + 'a> = Rc::new(map_left);
        let map_right: Rc<dyn Fn(R::Message) -> Message + 'a> = Rc::new(map_right);
        let mut row = row![];
        if self.is_open(SidebarSide::Left) {
            let sidebar = self.left.as_ref().expect("is_open 已确认存在");
            let map = Rc::clone(&map_left);
            let content = sidebar.view(theme, None).map(move |m| map(m));
            row = row.push(iced::widget::container(content).width(sidebar.width()));
        }
        row = row.push(main);
        if self.is_open(SidebarSide::Right) {
            let sidebar = self.right.as_ref().expect("is_open 已确认存在");
            let map = Rc::clone(&map_right);
            let content = sidebar.view(theme, None).map(move |m| map(m));
            row = row.push(iced::widget::container(content).width(sidebar.width()));
        }
        row.into()
    }
}

/// 两侧侧边栏的渲染结果，供宿主把标题栏放在上面、主区放在中间。
pub struct SidebarViews<'a, Message> {
    pub left: Option<iced::Element<'a, Message>>,
    pub right: Option<iced::Element<'a, Message>>,
}

impl<L: Sidebar, R: Sidebar> MultiWorkspace<L, R> {
    /// 只渲染两侧侧边栏（不拼主区），让宿主决定标题栏与它们的层级。
    pub fn sidebar_views<'a, Message: Clone + 'a>(
        &'a self,
        theme: &'a AppTheme,
        map_left: impl Fn(L::Message) -> Message + 'a,
        map_right: impl Fn(R::Message) -> Message + 'a,
        width_left: f32,
        width_right: f32,
        map_left_controls: Option<&'a dyn Fn(aa_ui_iced::WindowControl) -> L::Message>,
        map_right_controls: Option<&'a dyn Fn(aa_ui_iced::WindowControl) -> R::Message>,
    ) -> SidebarViews<'a, Message> {
        let left = if self.is_open(SidebarSide::Left) {
            let sidebar = self.left.as_ref().expect("is_open 已确认存在");
            let content = sidebar.view(theme, map_left_controls).map(map_left);
            Some(iced::widget::container(content).width(width_left).height(Length::Fill).into())
        } else {
            None
        };
        let right = if self.is_open(SidebarSide::Right) {
            let sidebar = self.right.as_ref().expect("is_open 已确认存在");
            let content = sidebar.view(theme, map_right_controls).map(map_right);
            Some(iced::widget::container(content).width(width_right).height(Length::Fill).into())
        } else {
            None
        };
        SidebarViews { left, right }
    }
}

/// 占位侧边栏：第一版还没有 thread 列表，先能看到一块面板。
#[derive(Debug)]
pub struct PlaceholderSidebar {
    width: f32,
    side: SidebarSide,
}

impl PlaceholderSidebar {
    pub fn new(side: SidebarSide, width: f32) -> Self {
        Self { width, side }
    }
}

/// 占位侧边栏不产生消息。
#[derive(Debug, Clone)]
pub enum NoSidebarMessage {}

impl Sidebar for PlaceholderSidebar {
    type Message = NoSidebarMessage;

    fn header_height(&self) -> f32 {
        0.0
    }

    fn view<'a>(
        &'a self,
        _theme: &'a AppTheme,
        _map_window_control: Option<&'a dyn Fn(aa_ui_iced::WindowControl) -> Self::Message>,
    ) -> Element<'a, Self::Message> {
        let label = if self.side.is_right() {
            "右侧栏（待接入）"
        } else {
            "左侧栏（待接入）"
        };
        iced::widget::text(label).into()
    }

    fn width(&self) -> f32 {
        self.width
    }

    fn set_width(&mut self, width: Option<f32>) {
        self.width = width.unwrap_or(300.0);
    }
}
