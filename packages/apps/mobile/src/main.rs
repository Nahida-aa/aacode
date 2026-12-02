//! aacode 移动端（骨架）。
//!
//! 手机是远程客户端：连桌面 / 自建 host 上的 aacode-server，看会话、回消息、
//! 处理权限请求；agent 进程留在 host 上，手机不执行 agent。
//!
//! 技术栈：Rust + iced（与桌面端同一套 UI 栈）；握手走 [`aacode_transport`]，
//! 目录 / 凭据 / 重连走 [`aacode_connection`]，不做第二套传输。
//!
//! 当前只有占位界面：配对、会话、权限 UI 与 Android / iOS 构建工程都还没做，
//! 见同目录 README.md。

use iced::widget::Widget;
use aacode_contracts::PROTOCOL_VERSION;
use iced::widget::{button, column, container, text};
use iced::{Element, Length, Task};

/// 计划中的连接：骨架阶段没有配对流程，保持为空。
///
/// 配对落地后由 `aacode_connection::ConnectionManager` 建立（握手仍走
/// `aacode_transport`），事件通道与桌面端同构。
#[derive(Debug, Default)]
struct App {
    target: Option<aacode_connection::ConnectionTarget>,
}

fn main() -> iced::Result {
    iced::application(App::default, update, view)
        .title("aacode mobile")
        .run()
}

fn update(_state: &mut App, _message: ()) -> Task<()> {
    // 骨架阶段没有任何交互；配对入口落地后再引入 Message 枚举。
    Task::none()
}

fn view(state: &App) -> Element<'_, ()> {
    let status = match &state.target {
        Some(target) => format!("已连接 {}", target.reference()),
        None => "未连接：配对流程待实现".to_owned(),
    };
    container(
        column![
            text("aacode mobile").size(24),
            text("连桌面 host 上的 aacode-server，agent 在 host 上跑").size(14),
            text(status),
            text(format!("client 协议版本 {PROTOCOL_VERSION}")).size(12),
            // 没有 on_press：配对流程落地后才有行为。
            button("配对（待实现）"),
        ]
        .spacing(12),
    )
    .center(Length::Fill)
    .padding(24)
    .boxed()
}
