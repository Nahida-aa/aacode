//! aacode 桌面端：纯 ACP 客户端的 GUI 前端。
//!
//! 第一版只搭骨架：标题栏（左右侧边栏切换 + 窗口控制 3 键）+ 主区占位。
//! 不连 ACP、不读设置。

use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{WindowButtonLayout, WindowControl};
use iced::widget::{container, text};
use iced::{Alignment, Element, Length, Task, window};
use workspace::{MultiWorkspace, PlaceholderSidebar, SidebarSide};

mod sidebar;
use sidebar::{SidebarMessage, ThreadInfo, ThreadSidebar};

/// 应用状态：iced 里所有业务状态都在这里，`view(&self)` 从它构造 UI。
struct App {
    theme: AppTheme,
    workspace: MultiWorkspace<ThreadSidebar, PlaceholderSidebar>,
    /// 窗口按钮布局：boot 时从系统设置读一次（gsettings/kwinrc），不在 view 里反复读。
    button_layout: WindowButtonLayout,
}

/// 所有状态变更都经这里。
#[derive(Debug, Clone)]
enum Message {
    ToggleSidebar(SidebarSide),
    /// 侧边栏自己抛出的消息（新线程 / 打开线程 / 关闭）。
    SidebarMessage(SidebarSide, SidebarMessage),
    WindowControl(WindowControl),
    /// 点搜索按钮（占位，还没设计搜索行为）。
    Search,
    DragWindow,
}

fn main() -> iced::Result {
    iced::application(App::boot, App::update, App::view)
        .title("aacode")
        .window(window_settings())
        .subscription(App::subscription)
        .run()
}

impl App {
    fn boot() -> (Self, Task<Message>) {
        (
            Self {
                theme: AppTheme::dark(),
                workspace: MultiWorkspace::new(
                    {
                        let mut left = ThreadSidebar::new();
                        left.set_threads(vec![
                            ThreadInfo::new("demo-1", "连接一个 ACP agent"),
                            ThreadInfo::new("demo-2", "旧会话（示例）"),
                        ]);
                        left.activate("demo-1".into());
                        left
                    },
                    PlaceholderSidebar::new(SidebarSide::Right, 240.0),
                ),
                button_layout: WindowButtonLayout::read_from_system(),
            },
            Task::none(),
        )
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ToggleSidebar(side) => {
                self.workspace.toggle(side);
                Task::none()
            }
            Message::SidebarMessage(side, sidebar_message) => {
                if side == SidebarSide::Left {
                    match sidebar_message {
                        SidebarMessage::ActivateThread(id) => {
                            if let Some(left) = self.workspace.left_mut() {
                                left.activate(id);
                            }
                        }
                        SidebarMessage::WindowControl(control) => {
                            return self.update(Message::WindowControl(control));
                        }
                        SidebarMessage::CreateNewThread => {}
                    }
                }
                Task::none()
            }
            Message::WindowControl(control) => window_task(move |id| match control {
                WindowControl::Minimize => window::minimize(id, true),
                WindowControl::Maximize => window::toggle_maximize(id),
                WindowControl::Close => window::close(id),
            }),
            Message::Search => Task::none(),
            Message::DragWindow => window_task(window::drag),
        }
    }

    fn subscription(&self) -> iced::Subscription<Message> {
        iced::Subscription::none()
    }

    fn view(&self) -> Element<'_, Message> {
        // Zed 的真实结构：MultiWorkspace 的 h_flex() = [sidebar(全高), workspace 列]。
        // 标题栏是 workspace 列的第一个 child，不横跨全宽。
        // 最顶部左侧那一段是 sidebar 自己的 header（等高、sidebar 背景），
        // sidebar 的 1px 竖线从 top(0) 开始 → 越过最顶部。
        let main_content = container(text("ACP 会话区（待接入）"))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center);

        // 标题栏隐藏 sidebar 所在那一侧的按钮（由 sidebar header 画同组，像素不变）。
        // 切换按钮在标题栏两端：位置天然固定（标题栏的宽度变化是主区那一列的事，
        // 但按钮贴在窗口两端，x 不变），点击发 ToggleSidebar。
        let left_toggle = aa_ui_iced::IconButton::new(
            if self.workspace.is_open(SidebarSide::Left) {
                aa_icons::IconName::ThreadsSidebarLeftOpen
            } else {
                aa_icons::IconName::ThreadsSidebarLeftClosed
            },
            Some(Message::ToggleSidebar(SidebarSide::Left)),
        )
        .icon_size(aa_ui_iced::IconSize::Small)
        .into_element(&self.theme);
        let right_toggle = aa_ui_iced::IconButton::new(
            if self.workspace.is_open(SidebarSide::Right) {
                aa_icons::IconName::ThreadsSidebarRightOpen
            } else {
                aa_icons::IconName::ThreadsSidebarRightClosed
            },
            Some(Message::ToggleSidebar(SidebarSide::Right)),
        )
        .icon_size(aa_ui_iced::IconSize::Small)
        .into_element(&self.theme);

        // 搜索图标按钮：放在左侧栏切换按钮右边，只有左侧栏打开时才显示。
        let search_button = if self.workspace.is_open(SidebarSide::Left) {
            Some(
                aa_ui_iced::IconButton::new(aa_icons::IconName::MagnifyingGlass, Some(Message::Search))
                    .icon_size(aa_ui_iced::IconSize::Small)
                    .into_element(&self.theme),
            )
        } else {
            None
        };

        let title_bar = aa_ui_iced::TitleBar::new(&self.theme)
            .left(row_with_optional(left_toggle, search_button))
            .right(right_toggle)
            .window_controls(true)
            .hide_left_controls(self.workspace.is_open(SidebarSide::Left))
            .hide_right_controls(self.workspace.is_open(SidebarSide::Right))
            .button_layout(self.button_layout)
            .on_drag(Message::DragWindow)
            .on_window_control(Message::WindowControl)
            .into_element();

        let main = iced::widget::column![title_bar, main_content]
            .width(Length::Fill)
            .height(Length::Fill);

        // 侧边栏全高；当窗口按钮布局把它放在 sidebar 侧时，sidebar header 画同组按钮，
        // 标题栏隐藏那一侧 —— 两边同款同 padding，像素位置不变。
        let sidebars = self.workspace.sidebar_views(
            &self.theme,
            |message| Message::SidebarMessage(SidebarSide::Left, message),
            |_message| Message::DragWindow,
            self.workspace.sidebar_width(SidebarSide::Left),
            self.workspace.sidebar_width(SidebarSide::Right),
            {
                let map: &dyn Fn(aa_ui_iced::WindowControl) -> SidebarMessage =
                    &|control| SidebarMessage::WindowControl(control);
                Some(map)
            },
            None,
        );

        let mut body = iced::widget::row![].height(Length::Fill);
        if let Some(left) = sidebars.left {
            body = body.push(left);
        }
        body = body.push(main);
        if let Some(right) = sidebars.right {
            body = body.push(right);
        }
        body.width(Length::Fill).into()
    }
}

/// 把可选的第二个按钮接到第一个按钮右边（组成标题栏 left 插槽）。
fn row_with_optional<'a>(
    first: iced::Element<'a, Message>,
    second: Option<iced::Element<'a, Message>>,
) -> iced::Element<'a, Message> {
    match second {
        Some(second) => iced::widget::row![first, second].into(),
        None => first,
    }
}

/// 自绘标题栏（CSD）必须关掉窗口管理器的装饰，否则会出现两层标题栏。
/// aa-term `main.rs:1745` 同款。
fn window_settings() -> window::Settings {
    window::Settings {
        decorations: false,
        ..window::Settings::default()
    }
}

/// 取最新窗口 id 再执行动作（抄 aa-term 的同名函数）。
fn window_task<F, T>(action: F) -> Task<T>
where
    F: Fn(window::Id) -> Task<T> + Send + 'static,
    T: Send + 'static,
{
    window::latest().then(move |id| match id {
        Some(id) => action(id),
        None => Task::none(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn left_sidebar_is_open_by_default() {
        let (app, _) = App::boot();
        assert!(app.workspace.is_open(SidebarSide::Left));
        assert!(!app.workspace.is_open(SidebarSide::Right));
    }

    #[test]
    fn csd_decorations_are_disabled() {
        assert!(!window_settings().decorations, "自绘标题栏必须关掉窗口装饰");
    }

    #[test]
    fn separator_width_tracks_sidebar() {
        let (mut app, _) = App::boot();
        let open_width = app.workspace.sidebar_width(SidebarSide::Left);
        assert!(open_width > 0.0);
        let _ = app.update(Message::ToggleSidebar(SidebarSide::Left));
        assert_eq!(app.workspace.sidebar_width(SidebarSide::Left), 0.0);
    }

    #[test]
    fn toggling_sides_is_independent() {
        let (mut app, _) = App::boot();
        let _ = app.update(Message::ToggleSidebar(SidebarSide::Right));
        assert!(app.workspace.is_open(SidebarSide::Left));
        assert!(app.workspace.is_open(SidebarSide::Right));
        let _ = app.update(Message::ToggleSidebar(SidebarSide::Left));
        assert!(!app.workspace.is_open(SidebarSide::Left));
        assert!(app.workspace.is_open(SidebarSide::Right));
    }
}
