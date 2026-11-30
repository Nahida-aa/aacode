//! 会话条目的展示投影：把协议里的 [`ThreadEntry`] 变成可直接渲染的行。
//!
//! agent 的更新是「整个条目的最新快照」而不是增量（`ThreadProjection` 自己已经
//! 按 message id 累积好了），所以同 id 的条目必须 **upsert**，不能当新行追加，
//! 否则流式文本会重复。这里只做投影，不认识 UI。

use acp_types::ThreadEntry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line {
    User(String),
    Assistant {
        message_id: String,
        text: String,
    },
    Tool {
        id: String,
        title: String,
        status: String,
    },
    /// 系统提示（上下文压缩等）。
    Notice(String),
}

/// 应用一条协议条目。
pub fn upsert(lines: &mut Vec<Line>, entry: &ThreadEntry) {
    match entry {
        // 连续的用户输入在协议侧会并进同一条 UserText（push_user_text），这里同样合并。
        ThreadEntry::UserText(text) => match lines.last_mut() {
            Some(Line::User(dest)) => *dest = text.clone(),
            _ => lines.push(Line::User(text.clone())),
        },
        ThreadEntry::Assistant { message_id, text } => {
            match find_assistant(lines, message_id) {
                Some(dest) => *dest = text.clone(),
                None => lines.push(Line::Assistant {
                    message_id: message_id.clone(),
                    text: text.clone(),
                }),
            }
        }
        ThreadEntry::ToolCall { id, title, status } => {
            let status = format!("{status:?}");
            match lines.iter_mut().find(
                |line| matches!(line, Line::Tool { id: existing, .. } if existing == id),
            ) {
                Some(Line::Tool {
                    title: dest_title,
                    status: dest_status,
                    ..
                }) => {
                    // 空标题表示「只更新状态」，不要用空串覆盖已经显示的工具名。
                    if !title.is_empty() {
                        *dest_title = title.clone();
                    }
                    *dest_status = status;
                }
                _ => lines.push(Line::Tool {
                    id: id.clone(),
                    title: title.clone(),
                    status,
                }),
            }
        }
        ThreadEntry::ContextCompaction => lines.push(Line::Notice("上下文已压缩".to_owned())),
        // 运行状态（idle / running）由输入框与 TurnEnd 表达，不进消息流。
        ThreadEntry::State(_) => {}
        // TODO(web)：用量指示未接，先不渲染，避免整条流因未知条目卡住。
        ThreadEntry::Usage(_) => {}
    }
}

fn find_assistant<'a>(lines: &'a mut [Line], message_id: &str) -> Option<&'a mut String> {
    lines.iter_mut().find_map(|line| match line {
        Line::Assistant {
            message_id: existing,
            text,
        } if existing == message_id => Some(text),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use acp_types::{ThreadState, ToolStatus};

    #[test]
    fn streaming_assistant_text_replaces_instead_of_appending() {
        let mut lines = Vec::new();
        upsert(
            &mut lines,
            &ThreadEntry::Assistant {
                message_id: "m1".into(),
                text: "你".into(),
            },
        );
        upsert(
            &mut lines,
            &ThreadEntry::Assistant {
                message_id: "m1".into(),
                text: "你好".into(),
            },
        );
        assert_eq!(
            lines,
            vec![Line::Assistant {
                message_id: "m1".into(),
                text: "你好".into(),
            }]
        );
    }

    #[test]
    fn different_messages_stay_separate() {
        let mut lines = Vec::new();
        for (id, text) in [("m1", "第一段"), ("m2", "第二段")] {
            upsert(
                &mut lines,
                &ThreadEntry::Assistant {
                    message_id: id.into(),
                    text: text.into(),
                },
            );
        }
        assert_eq!(lines.len(), 2);
    }

    #[test]
    fn tool_updates_keep_title_when_blank() {
        let mut lines = Vec::new();
        upsert(
            &mut lines,
            &ThreadEntry::ToolCall {
                id: "t1".into(),
                title: "读取文件".into(),
                status: ToolStatus::Pending,
            },
        );
        upsert(
            &mut lines,
            &ThreadEntry::ToolCall {
                id: "t1".into(),
                title: String::new(),
                status: ToolStatus::Completed,
            },
        );
        assert_eq!(
            lines,
            vec![Line::Tool {
                id: "t1".into(),
                title: "读取文件".into(),
                status: "Completed".into(),
            }]
        );
    }

    #[test]
    fn consecutive_user_text_merges_and_state_is_ignored() {
        let mut lines = Vec::new();
        upsert(&mut lines, &ThreadEntry::UserText("第一行".into()));
        upsert(&mut lines, &ThreadEntry::UserText("第一行\n第二行".into()));
        upsert(&mut lines, &ThreadEntry::State(ThreadState::Running));
        assert_eq!(lines, vec![Line::User("第一行\n第二行".into())]);
    }
}
