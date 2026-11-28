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
                        SidebarMessage::CreateNewThread | SidebarMessage::Close => {}
                    }
                }
                Task::none()
            }
            Message::WindowControl(control) => window_task(move |id| match control {
                WindowControl::Minimize => window::minimize(id, true),
                WindowControl::Maximize => window::toggle_maximize(id),
                WindowControl::Close => window::close(id),
            }),
            Message::DragWindow => window_task(window::drag),
        }
    }

    fn subscription(&self) -> iced::Subscription<Message> {
        iced::Subscription::none()
    }

    fn view(&self) -> Element<'_, Message> {
        // 标题栏两端的侧边栏按钮：图标方向正好相反。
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

        // 切换按钮不塞进标题栏（主区变窄会带着按钮移动），而是下面用 Stack
        // 固定到窗口左右边缘。TitleBar 只留窗口控制三键和拖拽区。
        let title_bar = aa_ui_iced::TitleBar::new(&self.theme)
            .window_controls(true)
            .button_layout(self.button_layout)
            .on_drag(Message::DragWindow)
            .on_window_control(Message::WindowControl)
            .into_element();

        // Zed 的结构：标题栏只在主区那一列；侧边栏自己占满窗口全高，
        // 顶部画一段与标题栏等高的 header，背景与侧边栏一致。
        let main_content = container(text("ACP 会话区（待接入）"))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center);

        let main = iced::widget::column![title_bar, main_content]
            .width(Length::Fill)
            .height(Length::Fill);

        let window = self.workspace.layout(
            &self.theme,
            main.into(),
            |message| Message::SidebarMessage(SidebarSide::Left, message),
            |_message| Message::DragWindow, // 右侧占位无消息，给个永不会发出的占位
        );

        // Stack overlay：按钮固定在窗口两端，与侧边栏开合无关。
        let bar_height = aa_ui_iced::platform_title_bar_height(16.0);
        let toggles = iced::widget::row![
            container(left_toggle)
                .width(iced::Length::Fixed(BUTTON_SLOT))
                .align_x(iced::alignment::Horizontal::Left),
            iced::widget::Space::new().width(Length::Fill),
            container(right_toggle)
                .width(iced::Length::Fixed(BUTTON_SLOT))
                .align_x(iced::alignment::Horizontal::Right),
        ]
        .height(bar_height)
        .padding([0, 4]);

        iced::widget::Stack::new()
            .push(window)
            .push(toggles)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }
}

/// 切换按钮占用的固定宽度（与标题栏高度同量级）。
const BUTTON_SLOT: f32 = 28.0;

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
