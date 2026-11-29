//! 全局 iced 事件映射与 ACP 条目的文本渲染。
//!
//! 键盘 Enter、鼠标、窗口事件都在这里翻译成 [`crate::app::Message`]；
//! 服务端事件（`HostMessage`）的语义处理在 [`crate::connection`]。

use iced::window;

use crate::app::Message as AppMessage;
use crate::chrome;

/// 全局事件：记录指针位置与窗口尺寸；鼠标按下/松开驱动拖拽状态。
pub fn on_event(
    event: iced::Event,
    _status: iced::event::Status,
    window_id: window::Id,
) -> Option<AppMessage> {
    match event {
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter),
            modifiers,
            ..
        }) => Some(AppMessage::Sessions(crate::sessions::Message::PromptEnter(
            // Zed: Enter 发送；Shift/Ctrl/Cmd+Enter 换行。
            modifiers.shift() || modifiers.control() || modifiers.command(),
            window_id,
        ))),
        iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => Some(
            AppMessage::Chrome(chrome::Message::CursorMoved(position, window_id)),
        ),
        iced::Event::Mouse(iced::mouse::Event::ButtonPressed(_)) => None,
        iced::Event::Mouse(iced::mouse::Event::ButtonReleased(_)) => {
            Some(AppMessage::Chrome(chrome::Message::MouseUp))
        }
        iced::Event::Window(iced::window::Event::Resized(size)) => {
            Some(AppMessage::Chrome(chrome::Message::Resized(size)))
        }
        iced::Event::Window(iced::window::Event::Focused) => Some(AppMessage::Chrome(
            chrome::Message::FocusChanged(true, window_id),
        )),
        iced::Event::Window(iced::window::Event::Unfocused) => Some(AppMessage::Chrome(
            chrome::Message::FocusChanged(false, window_id),
        )),
        iced::Event::Window(iced::window::Event::Closed) => {
            Some(AppMessage::Chrome(chrome::Message::WindowClosed(window_id)))
        }
        _ => None,
    }
}

/// 把一条 ACP 线程条目渲染成 agent 面板的一行文本。
pub fn render_entry(entry: &acp_client::ThreadEntry) -> String {
    match entry {
        acp_client::ThreadEntry::UserText(text) => format!("you> {text}"),
        acp_client::ThreadEntry::Assistant { text, .. } => format!("agent> {text}"),
        acp_client::ThreadEntry::ToolCall { title, .. } => format!("tool> {title}"),
        other => format!("{other:?}"),
    }
}

/// RFC3339 的 agent 时间戳 → Zed 风格 "Nm/Nh/Nd/Nw/Nmo"。
pub fn format_relative_time(value: &str) -> Option<String> {
    let date = value.get(0..10)?;
    let time = value.get(11..19)?;
    let parse = |part: &str| part.parse::<u64>().ok();
    let (year, month, day) = (
        parse(date.get(0..4)?)?,
        parse(date.get(5..7)?)?,
        parse(date.get(8..10)?)?,
    );
    let (hour, minute, second) = (
        parse(time.get(0..2)?)?,
        parse(time.get(3..5)?)?,
        parse(time.get(6..8)?)?,
    );
    // days-from-civil（Howard Hinnant 算法），避开 chrono 依赖。
    let year = year as i64;
    let month = month as i64;
    let day = day as i64;
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = y / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let stamp = days as i64 * 86400 + hour as i64 * 3600 + minute as i64 * 60 + second as i64;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    let minutes = (now - stamp).max(0) / 60;
    let text = if minutes < 60 {
        format!("{}m", minutes.max(1))
    } else if minutes < 1440 {
        format!("{}h", minutes / 60)
    } else if minutes < 10080 {
        format!("{}d", minutes / 1440)
    } else if minutes < 57600 {
        format!("{}w", minutes / 10080)
    } else {
        format!("{}mo", minutes / 43200)
    };
    Some(text)
}

/// 权限请求的自动决策（选第一个 Allow 选项）。
pub fn aacode_client_decision(option_id: Option<String>) -> acp_client::PermissionDecision {
    acp_client::PermissionDecision { option_id }
}
