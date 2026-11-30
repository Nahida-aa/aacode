//! 窗口壳：标题栏、自绘缩放热区、侧边栏拖拽手柄、指针/焦点/窗口尺寸。
//!
//! 这些状态都是「窗口级」的，和会话/项目无关。视图函数直接产出
//! [`crate::app::Message`]，宿主按窗口 id 组合。

use aa_ui_iced::{WindowButtonLayout, WindowControl};
use iced::widget::{column, container, row};
use iced::{Element, Length, Task, window};
use workspace::SidebarSide;

use crate::app::{App, Message as AppMessage};
use crate::settings_ui;

/// 应用状态：窗口级 UI（指针、焦点、拖拽、按钮布局）。
#[derive(Debug)]
pub struct Chrome {
    /// 窗口按钮布局：boot 时从设置解析一次（gsettings/kwinrc），不在 view 里反复读。
    pub button_layout: WindowButtonLayout,
    /// 正在拖侧边栏宽度手柄（全局指针事件驱动）。
    pub resizing_sidebar: Option<SidebarSide>,
    /// 标题栏按下后等待第一次移动才真正拖窗口（Zed 同款，避免和双击最大化冲突）。
    pub pending_window_drag: Option<window::Id>,
    /// 最后指针位置（ButtonPressed 不带坐标）。
    pub last_cursor: Option<iced::Point>,
    pub viewport: iced::Size,
    /// 主窗口焦点（标题栏活跃/非活跃取色）。
    pub main_focused: bool,
}

impl Chrome {
    pub fn new(button_layout: WindowButtonLayout) -> Self {
        Self {
            button_layout,
            resizing_sidebar: None,
            pending_window_drag: None,
            last_cursor: None,
            viewport: iced::Size::new(1280.0, 800.0),
            main_focused: true,
        }
    }
}

/// 窗口壳消息。
#[derive(Debug, Clone)]
pub enum Message {
    ToggleSidebar(SidebarSide),
    WindowControl(window::Id, WindowControl),
    DragWindow(window::Id),
    DragResize(window::Id, window::Direction),
    SidebarResizeStart(SidebarSide),
    SidebarResetWidth(SidebarSide),
    CursorMoved(iced::Point, window::Id),
    MouseUp,
    Resized(iced::Size),
    FocusChanged(bool, window::Id),
    WindowClosed(window::Id),
    /// 点搜索按钮（占位，还没设计搜索行为）。
    Search,
}

impl App {
    pub(crate) fn update_chrome(&mut self, message: Message) -> Task<AppMessage> {
        match message {
            Message::ToggleSidebar(side) => {
                self.workspace.toggle(side);
                Task::none()
            }
            Message::WindowControl(id, control) => match control {
                WindowControl::Minimize => window::minimize(id, true),
                WindowControl::Maximize => window::toggle_maximize(id),
                WindowControl::Close => window::close(id),
            },
            Message::DragWindow(id) => {
                // Zed：按下只标记，第一次移动才 start_window_move()。
                // 直接在这里 drag 会和双击 maximize 冲突（第二次按下先抢了 pointer grab）。
                self.chrome.pending_window_drag = Some(id);
                Task::none()
            }
            // 自绘边框的缩放热区：交给 winit 的 drag_resize_window
            //（Wayland 下走 xdg_toplevel.resize，X11/Windows 由 WM 处理）。
            Message::DragResize(id, direction) => window::drag_resize(id, direction),
            Message::SidebarResizeStart(side) => {
                self.chrome.resizing_sidebar = Some(side);
                Task::none()
            }
            Message::SidebarResetWidth(side) => {
                self.workspace.set_sidebar_width(side, None);
                self.chrome.resizing_sidebar = None;
                Task::none()
            }
            Message::CursorMoved(position, id) => {
                self.chrome.last_cursor = Some(position);
                if self.settings.window == Some(id) {
                    self.settings.cursor = Some(position);
                }
                if self.settings.window == Some(id) && self.settings.pending_drag {
                    self.settings.pending_drag = false;
                    return window::drag(id);
                }
                if let Some(drag_window) = self.chrome.pending_window_drag.take() {
                    return window::drag(drag_window);
                }
                if let Some(side) = self.chrome.resizing_sidebar {
                    let width = match side {
                        SidebarSide::Left => position.x,
                        SidebarSide::Right => self.chrome.viewport.width - position.x,
                    };
                    self.workspace.set_sidebar_width(side, Some(width));
                }
                Task::none()
            }
            Message::MouseUp => {
                self.chrome.resizing_sidebar = None;
                self.chrome.pending_window_drag = None;
                self.settings.pending_drag = false;
                Task::none()
            }
            Message::Resized(size) => {
                self.chrome.viewport = size;
                Task::none()
            }
            Message::FocusChanged(focused, id) => {
                // 多窗口要按 id 分别记录，否则设置窗口的焦点事件会改掉主窗口标题栏。
                if self.settings.window == Some(id) {
                    self.settings.focused = focused;
                } else {
                    self.chrome.main_focused = focused;
                }
                // 主窗口失焦时收掉浮层（和 aa-term 同款）。
                if !focused && self.settings.window != Some(id) {
                    self.overlays.project_menu = None;
                }
                Task::none()
            }
            Message::WindowClosed(id) => {
                if self.settings.window == Some(id) {
                    self.settings.window = None;
                }
                Task::none()
            }
            Message::Search => Task::none(),
        }
    }

    /// 主窗口标题栏。侧边栏打开时，它那一侧的切换按钮由 sidebar header 画，
    /// 标题栏隐藏对应按钮组，两边像素位置不变。
    pub(crate) fn view_title_bar(&self, window_id: window::Id) -> Element<'_, AppMessage> {
        let left_toggle = (!self.workspace.is_open(SidebarSide::Left)).then(|| {
            aa_ui_iced::IconButton::new(
                aa_icons::IconName::ThreadsSidebarLeftClosed,
                Some(AppMessage::Chrome(Message::ToggleSidebar(
                    SidebarSide::Left,
                ))),
            )
            .icon_size(aa_ui_iced::IconSize::Small)
            .into_element(&self.theme_palette)
        });
        // Settings 在右侧切换按钮的右边，必须和切换按钮作为一个整体：
        // 侧边栏关闭时也要在标题栏画出来，否则开关侧边栏时切换按钮会跳一个图标宽度。
        let mut right_slot: Vec<Element<'_, AppMessage>> = Vec::new();
        if !self.workspace.is_open(SidebarSide::Right) {
            right_slot.push(
                aa_ui_iced::IconButton::new(
                    aa_icons::IconName::ThreadsSidebarRightClosed,
                    Some(AppMessage::Chrome(Message::ToggleSidebar(
                        SidebarSide::Right,
                    ))),
                )
                .icon_size(aa_ui_iced::IconSize::Small)
                .into_element(&self.theme_palette),
            );
            right_slot.push(
                aa_ui_iced::IconButton::new(
                    aa_icons::IconName::Settings,
                    Some(AppMessage::Settings(settings_ui::Message::Open)),
                )
                .icon_size(aa_ui_iced::IconSize::Small)
                .into_element(&self.theme_palette),
            );
        }

        // 标题用当前 Thread 的标题；标题还没定（title=None）或无选中会话时
        // 显示 "New Thread"，不再叫 "Agent"，也不把内部 id（s1）当用户标题。
        let title_text = self
            .sessions
            .current
            .as_deref()
            .and_then(|id| {
                self.sessions
                    .server_sessions
                    .iter()
                    .find(|session| session.session_id == id)
            })
            .and_then(|session| session.title.as_deref())
            .unwrap_or("New Thread")
            .to_owned();
        let title = iced::widget::text(title_text)
            .size(13.)
            .color(self.theme_palette.colors().text);
        let mut title_bar = aa_ui_iced::TitleBar::new(&self.theme_palette)
            .focused(self.chrome.main_focused)
            .left(maybe_element(left_toggle))
            .left(title)
            .window_controls(true)
            .hide_left_controls(self.workspace.is_open(SidebarSide::Left))
            .hide_right_controls(self.workspace.is_open(SidebarSide::Right))
            .button_layout(self.chrome.button_layout)
            .on_drag(AppMessage::Chrome(Message::DragWindow(window_id)))
            .on_double_click(AppMessage::Chrome(Message::WindowControl(
                window_id,
                WindowControl::Maximize,
            )))
            .on_window_control(move |control| {
                AppMessage::Chrome(Message::WindowControl(window_id, control))
            });
        for element in right_slot {
            title_bar = title_bar.right(element);
        }
        title_bar.into_element()
    }

    /// 侧边栏内侧边缘的透明拖拽手柄。iced 没有 absolute，用 Stack overlay：
    /// 手柄完全不画背景，只捕获鼠标，露出下面 sidebar 的 1px 竖线。
    pub(crate) fn view_sidebar_handles(&self) -> Element<'_, AppMessage> {
        let left_width = self.workspace.sidebar_width(SidebarSide::Left);
        let right_width = self.workspace.sidebar_width(SidebarSide::Right);

        let handle = |which: SidebarSide| {
            iced::widget::mouse_area(
                container(iced::widget::Space::new())
                    .width(workspace::SIDEBAR_RESIZE_HANDLE_SIZE)
                    .height(Length::Fill),
            )
            .interaction(iced::mouse::Interaction::ResizingHorizontally)
            .on_press(AppMessage::Chrome(Message::SidebarResizeStart(which)))
            .on_double_click(AppMessage::Chrome(Message::SidebarResetWidth(which)))
        };

        let mut stack = iced::widget::Stack::new()
            .width(Length::Fill)
            .height(Length::Fill);
        if self.workspace.is_open(SidebarSide::Left) {
            stack = stack.push(
                container(row![
                    iced::widget::Space::new()
                        .width(left_width - workspace::SIDEBAR_RESIZE_HANDLE_SIZE),
                    handle(SidebarSide::Left),
                ])
                .width(Length::Fill)
                .height(Length::Fill),
            );
        }
        if self.workspace.is_open(SidebarSide::Right) {
            // 右侧栏的竖线在它的左边缘（viewport.width - right_width）。
            let separator_x = (self.chrome.viewport.width - right_width).max(0.0);
            let handle_x = (separator_x - workspace::SIDEBAR_RESIZE_HANDLE_SIZE + 1.0).max(0.0);
            stack = stack.push(
                container(row![
                    iced::widget::Space::new().width(handle_x),
                    handle(SidebarSide::Right),
                ])
                .width(Length::Fill)
                .height(Length::Fill),
            );
        }
        stack.into()
    }
}

/// Option<Element> 转成 TitleBar 插槽需要的 Element（None 用空占位）。
fn maybe_element<'a>(element: Option<Element<'a, AppMessage>>) -> Element<'a, AppMessage> {
    element.unwrap_or_else(|| iced::widget::text("").into())
}

/// 缩放热区 id（测试用来确认四边/四角都在）。
pub fn resize_handle_id(direction: window::Direction) -> iced::widget::Id {
    iced::widget::Id::from(match direction {
        window::Direction::North => "window-resize-north",
        window::Direction::South => "window-resize-south",
        window::Direction::East => "window-resize-east",
        window::Direction::West => "window-resize-west",
        window::Direction::NorthEast => "window-resize-north-east",
        window::Direction::NorthWest => "window-resize-north-west",
        window::Direction::SouthEast => "window-resize-south-east",
        window::Direction::SouthWest => "window-resize-south-west",
    })
}

/// 自绘窗口（decorations = false）没有系统边框，四边/四角拖动缩放要自己画
/// 透明热区，按下时交给 winit 的 `drag_resize_window`。
pub fn resize_handles(window_id: window::Id) -> Element<'static, AppMessage> {
    use iced::window::Direction;

    const EDGE: f32 = 5.0;
    const CORNER: f32 = 10.0;

    let area = |width: Length, height: Length, direction: Direction| {
        let interaction = match direction {
            Direction::North | Direction::South => iced::mouse::Interaction::ResizingVertically,
            Direction::East | Direction::West => iced::mouse::Interaction::ResizingHorizontally,
            // NWSE（↖↘）与 NESW（↗↙）在 iced 里的命名正好相反。
            Direction::NorthWest | Direction::SouthEast => {
                iced::mouse::Interaction::ResizingDiagonallyDown
            }
            Direction::NorthEast | Direction::SouthWest => {
                iced::mouse::Interaction::ResizingDiagonallyUp
            }
        };

        container(
            iced::widget::mouse_area(iced::widget::Space::new().width(width).height(height))
                .on_press(AppMessage::Chrome(Message::DragResize(
                    window_id, direction,
                )))
                .interaction(interaction),
        )
        .id(resize_handle_id(direction))
        .width(width)
        .height(height)
    };

    // 上下边：整宽 5px。
    let vertical = column![
        area(Length::Fill, Length::Fixed(EDGE), Direction::North),
        iced::widget::Space::new()
            .width(Length::Fill)
            .height(Length::Fill),
        area(Length::Fill, Length::Fixed(EDGE), Direction::South),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    // 左右边：整高 5px。
    let horizontal = row![
        area(Length::Fixed(EDGE), Length::Fill, Direction::West),
        iced::widget::Space::new()
            .width(Length::Fill)
            .height(Length::Fill),
        area(Length::Fixed(EDGE), Length::Fill, Direction::East),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    // 四角：10x10，放在最后盖住边条，缩放目标更大。
    let corners = column![
        row![
            area(
                Length::Fixed(CORNER),
                Length::Fixed(CORNER),
                Direction::NorthWest
            ),
            iced::widget::Space::new()
                .width(Length::Fill)
                .height(Length::Fixed(CORNER)),
            area(
                Length::Fixed(CORNER),
                Length::Fixed(CORNER),
                Direction::NorthEast
            ),
        ]
        .width(Length::Fill)
        .height(Length::Fixed(CORNER)),
        iced::widget::Space::new()
            .width(Length::Fill)
            .height(Length::Fill),
        row![
            area(
                Length::Fixed(CORNER),
                Length::Fixed(CORNER),
                Direction::SouthWest
            ),
            iced::widget::Space::new()
                .width(Length::Fill)
                .height(Length::Fixed(CORNER)),
            area(
                Length::Fixed(CORNER),
                Length::Fixed(CORNER),
                Direction::SouthEast
            ),
        ]
        .width(Length::Fill)
        .height(Length::Fixed(CORNER)),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    iced::widget::Stack::with_children(vec![vertical.into(), horizontal.into(), corners.into()])
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// 把设置里的 button_layout 字符串解析成布局（Zed 同款三种取值）。
pub fn button_layout_from_setting(value: &str) -> WindowButtonLayout {
    match value {
        "platform_default" => WindowButtonLayout::read_from_system(),
        "standard" => WindowButtonLayout::linux_default(),
        custom => WindowButtonLayout::parse(custom).unwrap_or_else(|_| {
            eprintln!("无效的 title_bar.button_layout `{custom}`，回退到系统布局");
            WindowButtonLayout::read_from_system()
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_button_layout_maps_to_linux_default() {
        let standard = button_layout_from_setting("standard");
        let default = WindowButtonLayout::linux_default();
        assert_eq!(standard.left, default.left);
        assert_eq!(standard.right, default.right);
    }

    #[test]
    fn button_layout_setting_matches_zed_three_forms() {
        // platform_default 跟随系统；standard 全在右；自定义 GNOME 语法解析。
        let _ = button_layout_from_setting("platform_default");
        assert_eq!(
            button_layout_from_setting("standard").right[0],
            Some(WindowControl::Minimize)
        );
        assert_eq!(
            button_layout_from_setting("close:minimize,maximize").left[0],
            Some(WindowControl::Close)
        );
    }

    #[test]
    fn resize_handles_expose_all_directions() {
        let id = window::Id::unique();
        let mut ui = iced_test::simulator(resize_handles(id));
        for direction in [
            window::Direction::North,
            window::Direction::South,
            window::Direction::East,
            window::Direction::West,
            window::Direction::NorthEast,
            window::Direction::NorthWest,
            window::Direction::SouthEast,
            window::Direction::SouthWest,
        ] {
            assert!(
                ui.find(resize_handle_id(direction)).is_ok(),
                "缺少 {direction:?} 缩放热区"
            );
        }
    }

    #[test]
    fn sidebar_resize_clamps_to_min_max() {
        let (mut app, _) = App::boot();
        let _ = app.update(AppMessage::Chrome(Message::SidebarResizeStart(
            SidebarSide::Left,
        )));
        let _ = app.update(AppMessage::Chrome(Message::CursorMoved(
            iced::Point::new(1.0, 0.0),
            window::Id::unique(),
        )));
        assert_eq!(
            app.workspace.sidebar_width(SidebarSide::Left),
            crate::sidebar::THREADS_LIST_MIN_WIDTH
        );
        let _ = app.update(AppMessage::Chrome(Message::CursorMoved(
            iced::Point::new(9999.0, 0.0),
            window::Id::unique(),
        )));
        assert_eq!(
            app.workspace.sidebar_width(SidebarSide::Left),
            crate::sidebar::THREADS_LIST_MAX_WIDTH
        );
        let _ = app.update(AppMessage::Chrome(Message::MouseUp));
        assert!(app.chrome.resizing_sidebar.is_none());
    }

    #[test]
    fn window_drag_waits_for_movement() {
        let (mut app, _) = App::boot();
        let window_id = window::Id::unique();
        let _ = app.update(AppMessage::Chrome(Message::DragWindow(window_id)));
        assert_eq!(app.chrome.pending_window_drag, Some(window_id));
        let _ = app.update(AppMessage::Chrome(Message::MouseUp));
        assert_eq!(app.chrome.pending_window_drag, None);
    }

    #[test]
    fn drag_resize_returns_side_effect() {
        let (mut app, _) = App::boot();
        let task = app.update(AppMessage::Chrome(Message::DragResize(
            window::Id::unique(),
            window::Direction::East,
        )));
        assert!(
            task.units() > 0,
            "按下缩放热区后应交给 winit 的 drag_resize_window"
        );
    }
}
