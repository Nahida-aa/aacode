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
