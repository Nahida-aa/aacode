//! 全局 iced 事件映射与 ACP 条目的文本渲染。
//!
//! 键盘 Enter、鼠标、窗口事件都在这里翻译成 [`crate::app::Message`]；
//! 服务端帧（应答 / 订阅流项）的语义处理在 [`crate::connection`]。

use iced::widget::Widget;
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
        }) => Some(AppMessage::Threads(crate::threads::Message::PromptEnter(
            // Zed: Enter 发送；Shift/Ctrl/Cmd+Enter 换行。
            modifiers.shift() || modifiers.control() || modifiers.command(),
            window_id,
        ))),
        iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Escape),
            ..
        }) => Some(AppMessage::Chrome(chrome::Message::TitleEscapePressed)),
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

/// 把 ACP 线程条目映射成 UI 的结构化条目（对应 Zed `ThreadEntry` 的类型化设计）。
/// 不再拍平成带前缀的字符串：角色由变体决定，工具调用单独成行。
pub fn chat_entry(entry: &acp_types::ThreadEntry) -> acp_ui::ChatEntry {
    use acp_types::ThreadEntry;
    match entry {
        ThreadEntry::UserText(text) => acp_ui::ChatEntry::User(text.clone()),
        ThreadEntry::Assistant { text, .. } => acp_ui::ChatEntry::Assistant(text.clone()),
        ThreadEntry::ToolCall { title, status, .. } => acp_ui::ChatEntry::ToolCall {
            title: title.clone(),
            status: format!("{status:?}"),
        },
        ThreadEntry::ContextCompaction => {
            acp_ui::ChatEntry::System("上下文已压缩".to_owned())
        }
        ThreadEntry::State(_) | ThreadEntry::Usage(_) => {
            acp_ui::ChatEntry::System(String::new())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acp_entries_keep_their_type() {
        assert!(matches!(
            chat_entry(&acp_types::ThreadEntry::UserText("hi".into())),
            acp_ui::ChatEntry::User(text) if text == "hi"
        ));
        assert!(matches!(
            chat_entry(&acp_types::ThreadEntry::Assistant {
                message_id: "m".into(),
                text: "hello".into(),
            }),
            acp_ui::ChatEntry::Assistant(text) if text == "hello"
        ));
        assert!(matches!(
            chat_entry(&acp_types::ThreadEntry::ToolCall {
                id: "t".into(),
                title: "Read file".into(),
                status: acp_types::ToolStatus::Completed,
            }),
            acp_ui::ChatEntry::ToolCall { title, .. } if title == "Read file"
        ));
    }
}
