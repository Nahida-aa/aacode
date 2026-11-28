//! aacode 桌面端：纯 ACP 客户端的 GUI 前端。
//!
//! 第一版只搭骨架：标题栏（左右侧边栏切换 + 窗口控制 3 键）+ 主区占位。
//! 不连 ACP、不读设置。

use aa_theme_iced::Theme as AppTheme;
use aa_ui_iced::{WindowButtonLayout, WindowControl};
use iced::widget::{container, text};
use iced::{Alignment, Element, Length, Task, window};
use workspace::{MultiWorkspace, PlaceholderSidebar, SidebarSide};

/// 应用状态：iced 里所有业务状态都在这里，`view(&self)` 从它构造 UI。
struct App {
    theme: AppTheme,
    workspace: MultiWorkspace<PlaceholderSidebar>,
    /// 窗口按钮布局：boot 时从系统设置读一次（gsettings/kwinrc），不在 view 里反复读。
    button_layout: WindowButtonLayout,
}

/// 所有状态变更都经这里。
#[derive(Debug, Clone)]
enum Message {
    ToggleSidebar(SidebarSide),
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
                    PlaceholderSidebar::new(SidebarSide::Left, 240.0),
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

        let title_bar = aa_ui_iced::TitleBar::new(&self.theme)
            .left(left_toggle)
            .right(right_toggle)
            .window_controls(true)
            .button_layout(self.button_layout)
            .on_drag(Message::DragWindow)
            .on_window_control(Message::WindowControl)
            .into_element();

        let main = container(text("ACP 会话区（待接入）"))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center);

        let body = self.workspace.layout(&self.theme, main.into());

        iced::widget::column![title_bar, body]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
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
