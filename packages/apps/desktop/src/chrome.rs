//! 窗口壳：标题栏、自绘缩放热区、侧边栏拖拽手柄、指针/焦点/窗口尺寸。
//!
//! 这些状态都是「窗口级」的，和会话/项目无关。视图函数直接产出
//! [`crate::app::Message`]，宿主按窗口 id 组合。

use iced::widget::Widget;
use aa_ui_iced::{WindowButtonLayout, WindowControl};
use iced::widget::{column, container, row};
use iced::{window, Element, Length, Task};
use workspace::SidebarSide;

use crate::app::{App, Message as AppMessage};
use crate::settings_ui;

/// 标题栏标题输入框的 iced Id：双击进入编辑时用它聚焦。
fn title_input_id() -> iced::widget::Id {
    iced::widget::Id::from("title-bar-thread-title")
}

/// 非编辑态标题容器的 Id（测试定位 / 双击命中）。
fn title_label_id() -> iced::widget::Id {
    iced::widget::Id::from("title-bar-thread-label")
}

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
    /// 标题栏线程标题处于编辑态（双击进入）。
    pub title_editing: bool,
    /// 编辑态输入框的内容。
    pub title_buffer: String,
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
            title_editing: false,
            title_buffer: String::new(),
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
    /// 双击标题栏中的线程标题，进入编辑态（消息携带当前标题作为初值）。
    TitleBeginEdit(String),
    /// 标题输入框内容变化。
    TitleEdit(String),
    /// 提交标题（Enter）。失焦提交尚未接入，见 TODO。
    TitleCommit,
    /// 取消编辑（Esc）。
    TitleCancel,
    /// 全局 Esc 按键（仅编辑态才取消；由 events::on_event 转发）。
    TitleEscapePressed,
    /// 标题单击的 no-op：只为让 button 进入可交互态（手型光标 + hover 高亮）。
    TitleClickNoop,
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
            Message::TitleBeginEdit(title) => {
                self.chrome.title_editing = true;
                self.chrome.title_buffer = title;
                iced::widget::operation::focus::<AppMessage>(title_input_id())
            }
            Message::TitleEdit(value) => {
                self.chrome.title_buffer = value;
                Task::none()
            }
            Message::TitleCommit => {
                self.chrome.title_editing = false;
                // 0009：客户端先乐观显示，server 做能力检测 + 乐观写入 + agent 回填，
                // 最终标题以应答（或壳流的 thread.updated）为准。
                let Some(thread_id) = self.sessions.current.clone() else {
                    return Task::none();
                };
                let title = self.chrome.title_buffer.trim().to_owned();
                if title.is_empty() {
                    return Task::none();
                }
                if let Some(session) = self
                    .sessions
                    .server_sessions
                    .iter_mut()
                    .find(|session| session.thread_id == thread_id)
                {
                    session.title = Some(title.clone());
                }
                self.send_method(aacode_contracts::ClientMethod::ThreadSetTitle(
                    aacode_contracts::ThreadSetTitleRequest { thread_id, title },
                ));
                Task::none()
            }
            Message::TitleCancel => {
                self.chrome.title_editing = false;
                Task::none()
            }
            Message::TitleEscapePressed => {
                if self.chrome.title_editing {
                    self.chrome.title_editing = false;
                }
                Task::none()
            }
            Message::TitleClickNoop => Task::none(),
        }
    }

    /// 标题栏里的线程标题（当前会话的 title，没定则 "New Thread"）。
    fn current_title(&self) -> String {
        if let Some(id) = self.sessions.current.as_deref() {
            return self
                .sessions
                .server_sessions
                .iter()
                .find(|session| session.thread_id == id)
                .and_then(|session| session.title.as_deref())
                .unwrap_or("New Thread")
                .to_owned();
        }
        // 草稿线程：标题跟侧边栏一致，从消息草稿首行派生。
        crate::projects::draft_label(&self.sessions.fallback_panel.draft_text())
    }

    /// 标题栏线程标题：非编辑态是 hover 高亮的按钮（双击进编辑），
    /// 编辑态是带 id 的文本输入框（Enter 提交 / Esc 取消）。
    fn view_title(&self) -> Element<'_, AppMessage> {
        let colors = self.theme_palette.colors();
        // 当前线程所属项目（对齐 t3code 标题栏 `{project} / {thread}`）。
        let current_project_id = self
            .sessions
            .current
            .as_deref()
            .and_then(|id| {
                self.sessions
                    .server_sessions
                    .iter()
                    .find(|session| session.thread_id == id)
                    .map(|session| session.project_id.clone())
            })
            .or_else(|| {
                // 草稿线程：current 为 None，项目 id 存在 retained_new_threads 里。
                self.sessions
                    .active_new_thread
                    .as_deref()
                    .and_then(|id| self.sessions.retained_new_threads.get(id))
                    .map(|(_, project_id)| project_id.clone())
            });
        let current_project = current_project_id.and_then(|project_id| {
            self.projects
                .list
                .iter()
                .find(|project| project.id == project_id)
        });
        let project_prefix: Option<Element<'_, AppMessage>> = current_project.map(|project| {
            iced::widget::row![
                crate::sidebar::project_icon_element::<AppMessage>(
                    project.favicon_data.as_deref(),
                    &project.title,
                    &self.theme_palette,
                ),
                iced::widget::text(project.title.clone())
                    .size(13.0)
                    .color(colors.text_muted),
                iced::widget::text("/")
                    .size(13.0)
                    .color(colors.icon_placeholder),
            ]
            .spacing(6)
            .align_y(iced::Alignment::Center)
            .boxed()
        });
        if self.chrome.title_editing {
            iced::widget::text_input("", &self.chrome.title_buffer)
                .id(title_input_id())
                .size(13.)
                .width(iced::Length::Fixed(240.0))
                .padding([2, 4])
                .on_input(|value| AppMessage::Chrome(Message::TitleEdit(value)))
                .on_submit(AppMessage::Chrome(Message::TitleCommit))
                .style(move |_, _| iced::widget::text_input::Style {
                    background: iced::Background::Color(colors.element_background),
                    border: iced::Border {
                        color: colors.border,
                        width: 1.0,
                        radius: 4.0.into(),
                    },
                    placeholder: colors.text_placeholder,
                    value: colors.text,
                    selection: colors.element_selection_background,
                })
                .boxed()
        } else {
            // 直接复用 aa_ui_iced::Button：高度/padding/圆角/hover/垂直居中
            // 都由组件提供（与侧边栏切换按钮同款），不再手搓裸 iced button。
            // 单击 no-op 让按钮进入可交互态；双击由 Button 内置的 mouse_area
            // 捕获进入编辑。
            let title_button = iced::widget::container(
                aa_ui_iced::Button::new(
                    self.current_title(),
                    AppMessage::Chrome(Message::TitleClickNoop),
                )
                .label_size(aa_ui_iced::LabelSize::Medium)
                .on_double_click(AppMessage::Chrome(Message::TitleBeginEdit(
                    self.current_title(),
                )))
                .into_element(&self.theme_palette),
            )
            .id(title_label_id());
            match project_prefix {
                Some(prefix) => iced::widget::row![prefix, title_button]
                    .spacing(6)
                    .align_y(iced::Alignment::Center)
                    .boxed(),
                None => title_button.boxed(),
            }
        }
    }

    /// 主窗口标题栏。侧边栏打开时，它那一侧的切换按钮由 sidebar header 画，
    /// 标题栏隐藏对应按钮组，两边像素位置不变。
    pub(crate) fn view_title_bar(
        &self,
        window_id: window::Id,
        sync_phase: Option<acp_ui::SyncPhase>,
    ) -> Element<'_, AppMessage> {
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

        // TitleBar 的 left 插槽没有元素间距：侧边栏关闭时 toggle 和标题会贴在一起。
        // 在两者之间插入一个 Space（与右侧 IconButton 的 4px padding 同款）。
        let left_gap: Option<Element<'_, AppMessage>> = left_toggle
            .as_ref()
            .map(|_| iced::widget::Space::new().width(4.0).boxed());
        let mut title_bar = aa_ui_iced::TitleBar::new(&self.theme_palette)
            .focused(self.chrome.main_focused)
            .left(maybe_element(left_toggle))
            .left(maybe_element(left_gap))
            .left(self.view_title())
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
        // 线程同步状态（Loading/Syncing/Deleted）放标题栏右侧，
        // 不占用消息区顶部空间（对齐 t3code 标题栏的状态显示）。
        if let Some(phase) = sync_phase {
            title_bar = title_bar.right(
                iced::widget::text(phase.label())
                    .size(12)
                    .color(self.theme_palette.colors().text_muted)
                    .boxed(),
            );
        }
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
        stack.boxed()
    }
}

/// Option<Element> 转成 TitleBar 插槽需要的 Element（None 用空占位）。
fn maybe_element<'a>(element: Option<Element<'a, AppMessage>>) -> Element<'a, AppMessage> {
    element.unwrap_or_else(|| iced::widget::text("").boxed())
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

    iced::widget::Stack::with_children(vec![vertical.boxed(), horizontal.boxed(), corners.boxed()])
        .width(Length::Fill)
        .height(Length::Fill)
        .boxed()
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

    #[test]
    fn title_edit_enter_edit_then_commit_or_cancel() {
        let (mut app, _) = App::boot();
        assert!(!app.chrome.title_editing);

        // 双击带当前标题进入编辑态，并返回聚焦输入框的 Task。
        let task = app.update(AppMessage::Chrome(Message::TitleBeginEdit(
            "原 标题".to_owned(),
        )));
        assert!(app.chrome.title_editing);
        assert_eq!(app.chrome.title_buffer, "原 标题");
        assert!(task.units() > 0, "进入编辑态应聚焦输入框");

        // 输入只改 buffer，不退出编辑态。
        let _ = app.update(AppMessage::Chrome(Message::TitleEdit("新标题".to_owned())));
        assert!(app.chrome.title_editing);
        assert_eq!(app.chrome.title_buffer, "新标题");

        // 提交退出编辑态，且当前不改会话数据（TODO 骨架）。
        let _ = app.update(AppMessage::Chrome(Message::TitleCommit));
        assert!(!app.chrome.title_editing);

        // 再进一次，Esc 取消也退出编辑态。
        let _ = app.update(AppMessage::Chrome(Message::TitleBeginEdit("x".to_owned())));
        assert!(app.chrome.title_editing);
        let _ = app.update(AppMessage::Chrome(Message::TitleEscapePressed));
        assert!(!app.chrome.title_editing);
    }

    #[test]
    fn escape_outside_edit_is_noop() {
        let (mut app, _) = App::boot();
        let _ = app.update(AppMessage::Chrome(Message::TitleEscapePressed));
        assert!(!app.chrome.title_editing);
    }

    #[test]
    fn double_click_title_enters_edit_without_maximizing() {
        let (app, _) = App::boot();
        let id = window::Id::unique();
        let mut ui = iced_test::simulator(app.view_title_bar(id, None));
        // 两次连续 click 构成双击；iced 的 mouse_area 双击判定只看事件序列。
        let _ = ui.click(iced_test::selector::id(title_label_id()));
        let _ = ui.click(iced_test::selector::id(title_label_id()));
        let messages: Vec<_> = ui.into_messages().collect();
        assert!(
            messages
                .iter()
                .any(|m| matches!(m, AppMessage::Chrome(Message::TitleBeginEdit(_)))),
            "双击标题应进入编辑态"
        );
        assert!(
            !messages.iter().any(|m| matches!(
                m,
                AppMessage::Chrome(Message::WindowControl(_, WindowControl::Maximize))
            )),
            "双击标题不应同时触发窗口最大化"
        );
    }

    #[test]
    fn title_button_hover_changes_rendering() {
        let (app, _) = App::boot();
        let id = window::Id::unique();
        let theme = iced::Theme::Dark;
        let path = std::env::temp_dir().join("aacode-title-hover-baseline");
        // matches_hash 会写 `{name}-{renderer}.sha256`，清掉上次残留。
        if let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name
                    .to_string_lossy()
                    .starts_with("aacode-title-hover-baseline-")
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }

        // 鼠标不在标题上：普通渲染，写入基线。
        let normal = iced_test::simulator(app.view_title_bar(id, None))
            .snapshot(&theme)
            .unwrap();
        assert!(normal.matches_hash(&path).unwrap());

        // 鼠标移到标题上：button 应进入 Hovered，渲染应与基线不同。
        let mut ui = iced_test::simulator(app.view_title_bar(id, None));
        let bounds = ui.find(iced_test::selector::id(title_label_id())).unwrap();
        ui.point_at(bounds.bounds().center());
        let hovered = ui.snapshot(&theme).unwrap();
        assert!(
            !hovered.matches_hash(&path).unwrap(),
            "鼠标悬停在标题上应改变渲染（hover 高亮）"
        );
    }

    #[test]
    fn title_bar_switches_between_label_and_input() {
        let (mut app, _) = App::boot();
        let id = window::Id::unique();

        // 非编辑态：标题是文字，没有输入框。
        {
            let mut ui = iced_test::simulator(app.view_title_bar(id, None));
            assert!(ui.find(iced_test::selector::id(title_input_id())).is_err());
        }

        // 编辑态：标题位置渲染出输入框。
        let _ = app.update(AppMessage::Chrome(Message::TitleBeginEdit("标题".to_owned())));
        {
            let mut ui = iced_test::simulator(app.view_title_bar(id, None));
            assert!(ui.find(iced_test::selector::id(title_input_id())).is_ok());
        }
    }
}
