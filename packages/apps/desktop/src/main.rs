//! aacode 桌面端：纯 ACP 客户端的 GUI 前端。
//!
//! 这里只留进程入口、iced `Program` 适配与设置文件路径；应用状态与消息分发在
//! [`app`]，窗口壳在 [`chrome`]，各业务模块各自持有自己的状态。

use iced::{Element, Task, window};

mod app;
mod chrome;
mod connection;
mod events;
mod local_server;
mod overlays;
mod pane;
mod projects;
mod right_sidebar;
mod server_client;
mod sessions;
mod settings;
mod settings_ui;
mod sidebar;
mod sidebar_header;
mod theme;
mod thread_status;
mod toast;

use app::{App, Message};

/// 自实现 Program：函数式 `application` 的 view 拿不到 window id，
/// 多窗口（主窗口 + 独立设置窗口）必须按 id 分发视图。
struct AacodeProgram;

impl iced::Program for AacodeProgram {
    type State = App;
    type Message = Message;
    type Theme = iced::Theme;
    type Renderer = iced::Renderer;
    type Executor = iced::executor::Default;

    fn name() -> &'static str {
        "aacode"
    }

    fn settings(&self) -> iced::Settings {
        iced::Settings::default()
    }

    fn window(&self) -> Option<window::Settings> {
        Some(window_settings())
    }

    fn boot(&self) -> (Self::State, Task<Self::Message>) {
        App::boot()
    }

    fn update(&self, state: &mut Self::State, message: Self::Message) -> Task<Self::Message> {
        App::update(state, message)
    }

    fn view<'a>(
        &self,
        state: &'a Self::State,
        window_id: window::Id,
    ) -> Element<'a, Self::Message> {
        if state.settings.window == Some(window_id) {
            state.view_settings_window(window_id)
        } else {
            App::view(state, window_id)
        }
    }

    fn title(&self, state: &Self::State, window_id: window::Id) -> String {
        if state.settings.window == Some(window_id) {
            "aacode — Settings".to_owned()
        } else {
            "aacode".to_owned()
        }
    }

    fn subscription(&self, state: &Self::State) -> iced::Subscription<Self::Message> {
        App::subscription(state)
    }

    fn theme(&self, _state: &Self::State, _window: window::Id) -> Option<Self::Theme> {
        None
    }
}

fn main() -> Result<(), iced_winit::Error> {
    // 编辑器字体目前没有随包资源，先注册 iced 默认字体作为 buffer_font；
    // SettingsSectionHeader 的 Label 会走这个抽象（Zed buffer_font）。
    aa_ui_iced::set_buffer_font(iced::Font::DEFAULT);
    // 解析 --user-data-dir（Zed 同名参数）：所有状态放进隔离目录。
    // 设置文件路径优先级：AACODE_SETTINGS > <user-data-dir>/settings.jsonc > 默认路径。
    let settings_path = parse_user_data_dir(std::env::args().skip(1).collect())
        .map(|dir| dir.join("settings.jsonc"));
    SETTINGS_PATH.set(settings_path).ok();

    iced_winit::run(AacodeProgram)
}

/// 从 CLI 参数里取 --user-data-dir <DIR>。
fn parse_user_data_dir(args: Vec<String>) -> Option<std::path::PathBuf> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--user-data-dir" {
            return iter.next().map(std::path::PathBuf::from);
        }
    }
    None
}

/// CLI 指定的设置路径（一次性写入，boot 时读）。
static SETTINGS_PATH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();

/// 设置文件路径（与 boot 同源）。
pub(crate) fn settings_file_path() -> std::path::PathBuf {
    SETTINGS_PATH
        .get()
        .and_then(|path| path.clone())
        .unwrap_or_else(aacode_settings::default_path)
}

/// 自绘标题栏（CSD）必须关掉窗口管理器的装饰，否则会出现两层标题栏。
/// aa-term `main.rs:1745` 同款。
fn window_settings() -> window::Settings {
    window::Settings {
        decorations: false,
        ..window::Settings::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_user_data_dir_argument() {
        assert_eq!(
            parse_user_data_dir(vec!["--user-data-dir".into(), "/tmp/zed-test".into()]),
            Some(std::path::PathBuf::from("/tmp/zed-test"))
        );
        assert_eq!(parse_user_data_dir(vec!["--other".into()]), None);
    }

    #[test]
    fn csd_decorations_are_disabled() {
        assert!(!window_settings().decorations, "自绘标题栏必须关掉窗口装饰");
    }
}
