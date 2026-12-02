//! 右下角 Notification（Zed `Workspace::notifications`）的宿主状态与消息。
//!
//! 与 toast 的区别：toast 底部居中、自动消失；notification 右下角堆叠、
//! 需用户手动关闭（不设计时器）。外观在 `aa_ui_iced::notifications`。

use aa_ui_iced::Notification;
use iced::Task;

use crate::app::{App, Message as AppMessage};

/// 应用状态：当前通知列表 + 递增 id。
#[derive(Debug, Default)]
pub struct NotificationState {
    pub items: Vec<Notification<AppMessage>>,
    next_id: u64,
}

#[derive(Debug, Clone)]
pub enum Message {
    Show(Box<Notification<AppMessage>>),
    /// 按 id 删除（Zed `dismiss_notification` 的 retain 语义）。
    Dismiss(u64),
    Copy(String),
}

impl NotificationState {
    fn next_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }
}

impl App {
    pub(crate) fn update_notification(&mut self, message: Message) -> Task<AppMessage> {
        match message {
            Message::Show(notification) => {
                self.notifications.items.push(*notification);
                Task::none()
            }
            Message::Dismiss(id) => {
                self.notifications.items.retain(|n| n.id != id);
                Task::none()
            }
            Message::Copy(text) => iced::clipboard::write(text).discard(),
        }
    }

    /// 弹一条错误通知（带复制按钮），不会自动消失。
    pub(crate) fn show_error_notification(&mut self, text: impl Into<String>) -> Task<AppMessage> {
        let id = self.notifications.next_id();
        self.update_notification(Message::Show(Box::new(Notification::error(id, text))))
    }

    /// 弹一条警告通知，不会自动消失。
    pub(crate) fn show_warning_notification(
        &mut self,
        text: impl Into<String>,
    ) -> Task<AppMessage> {
        let id = self.notifications.next_id();
        self.update_notification(Message::Show(Box::new(Notification::warning(id, text))))
    }

    /// 弹一条 5 秒后自动消失的轻量通知（Zed `show_toast` 的 autohide 分支）。
    /// 与 error/warning 的区别只在自动消失；过期后按 id retain 删除，
    /// 用户提前手动关闭也不冲突（重复 Dismiss 是 no-op）。
    pub(crate) fn show_toast_notification(&mut self, text: impl Into<String>) -> Task<AppMessage> {
        let id = self.notifications.next_id();
        let notification = Notification::new(id, text).autohide();
        let show = self.update_notification(Message::Show(Box::new(notification)));
        let dismiss = Task::perform(
            async {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            },
            move |_| AppMessage::Notification(Message::Dismiss(id)),
        );
        Task::batch([show, dismiss])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_error_and_dismiss_by_id() {
        let (mut app, _) = App::boot();
        let _ = app.show_error_notification("错误一");
        let _ = app.show_warning_notification("警告二");
        assert_eq!(app.notifications.items.len(), 2);
        assert_ne!(app.notifications.items[0].id, app.notifications.items[1].id);

        let first_id = app.notifications.items[0].id;
        let _ = app.update(AppMessage::Notification(Message::Dismiss(first_id)));
        assert_eq!(app.notifications.items.len(), 1);
        assert_eq!(app.notifications.items[0].message, "警告二");
    }

    #[test]
    fn autohide_notification_is_marked_and_idempotently_dismissible() {
        let (mut app, _) = App::boot();
        let _ = app.show_toast_notification("暂时提示");
        assert_eq!(app.notifications.items.len(), 1);
        assert!(app.notifications.items[0].autohide);

        let id = app.notifications.items[0].id;
        let _ = app.update(AppMessage::Notification(Message::Dismiss(id)));
        assert!(app.notifications.items.is_empty());
        // 5 秒 Timer 再次触发同一 id：retain 幂等，不 panic。
        let _ = app.update(AppMessage::Notification(Message::Dismiss(id)));
        assert!(app.notifications.items.is_empty());
    }

    /// 通知不自动消失：Tick 多次后仍在。
    #[test]
    fn notifications_do_not_auto_dismiss() {
        let (mut app, _) = App::boot();
        let _ = app.show_warning_notification("仍在");
        for _ in 0..5 {
            let _ = app.update(AppMessage::Tick);
        }
        assert_eq!(app.notifications.items.len(), 1);
    }
}
