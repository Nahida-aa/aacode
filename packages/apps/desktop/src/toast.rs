//! 底部 toast（Zed `ToastLayer`）的宿主状态与消息。
//!
//! 只负责计时/epoch/hover 暂停；外观在 `aa_ui_iced::toast`。

use aa_ui_iced::Toast;
use iced::Task;

use crate::app::{App, Message as AppMessage};

/// 应用状态：当前 toast 与计时器代次。
#[derive(Debug, Default)]
pub struct ToastState {
    pub toast: Option<Toast<AppMessage>>,
    /// 计时代次：避免旧计时器清掉新 toast。
    pub epoch: u64,
    pub hovered: bool,
}

#[derive(Debug, Clone)]
pub enum Message {
    Show(Box<Toast<AppMessage>>),
    Dismiss(u64),
    Hovered(bool),
    /// 复制 toast 原文到剪贴板。
    Copy(String),
}

impl App {
    pub(crate) fn update_toast(&mut self, message: Message) -> Task<AppMessage> {
        match message {
            Message::Show(toast) => {
                self.toast.epoch = self.toast.epoch.wrapping_add(1);
                self.toast.hovered = false;
                self.toast.toast = Some(*toast);
                let epoch = self.toast.epoch;
                Task::perform(
                    async move {
                        tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                    },
                    move |_| AppMessage::Toast(Message::Dismiss(epoch)),
                )
            }
            Message::Dismiss(epoch) => {
                if epoch == self.toast.epoch && !self.toast.hovered {
                    self.toast.toast = None;
                }
                Task::none()
            }
            Message::Hovered(hovered) => {
                self.toast.hovered = hovered;
                if !hovered && self.toast.toast.is_some() {
                    let epoch = self.toast.epoch;
                    return Task::perform(
                        async move {
                            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                        },
                        move |_| AppMessage::Toast(Message::Dismiss(epoch)),
                    );
                }
                Task::none()
            }
            Message::Copy(text) => iced::clipboard::write(text),
        }
    }

    /// 弹一条普通通知。
    pub(crate) fn show_toast(&mut self, toast: Toast<AppMessage>) -> Task<AppMessage> {
        self.update_toast(Message::Show(Box::new(toast)))
    }

    /// 弹一条错误通知（带复制按钮）。
    pub(crate) fn show_error_toast(&mut self, text: impl Into<String>) -> Task<AppMessage> {
        self.update_toast(Message::Show(Box::new(Toast::error(text))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_show_and_dismiss() {
        let (mut app, _) = App::boot();
        let _ = app.update(AppMessage::Toast(Message::Show(Box::new(Toast::new(
            "hello",
        )))));
        assert!(app.toast.toast.is_some());
        let epoch = app.toast.epoch;
        let _ = app.update(AppMessage::Toast(Message::Dismiss(epoch.wrapping_sub(1))));
        assert!(app.toast.toast.is_some());
        let _ = app.update(AppMessage::Toast(Message::Dismiss(epoch)));
        assert!(app.toast.toast.is_none());
    }

    #[test]
    fn error_toast_carries_copy_text() {
        let (mut app, _) = App::boot();
        let _ = app.show_error_toast("连接断开: http://127.0.0.1:19999");
        let toast = app.toast.toast.as_ref().unwrap();
        assert_eq!(
            toast.copy_text.as_deref(),
            Some("连接断开: http://127.0.0.1:19999")
        );
    }

    #[test]
    fn toast_hover_pauses_dismissal() {
        let (mut app, _) = App::boot();
        let _ = app.show_toast(Toast::new("hello"));
        let epoch = app.toast.epoch;
        let _ = app.update(AppMessage::Toast(Message::Hovered(true)));
        let _ = app.update(AppMessage::Toast(Message::Dismiss(epoch)));
        assert!(app.toast.toast.is_some());
        let _ = app.update(AppMessage::Toast(Message::Hovered(false)));
        let _ = app.update(AppMessage::Toast(Message::Dismiss(epoch)));
        assert!(app.toast.toast.is_none());
    }
}
