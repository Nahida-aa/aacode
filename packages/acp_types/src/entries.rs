//! UI 可读的 thread 条目：协议级、append-only、与任何 agent 内部消息无关。

use agent_client_protocol_schema::v2 as acp;

/// 一条 thread 条目。对应 Zed `AcpThread.entries` / rig TUI 的 ShownEntry。
///
/// 按到达顺序追加，压缩只加 [`ThreadEntry::ContextCompaction`] 标记，
/// 不删除旧条目——所以 UI 能滑到当前上下文以外的历史。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ThreadEntry {
    /// 用户输入。
    UserText(String),
    /// agent 文本输出（一个 message id 的多块增量会合并到这里）。
    Assistant {
        message_id: String,
        text: String,
    },
    /// 工具调用及其状态。
    ToolCall {
        id: String,
        title: String,
        status: ToolStatus,
    },
    /// 上下文压缩边界标记。
    ContextCompaction,
    /// 运行状态变化（Idle / Running / requires_action …）。
    State(ThreadState),
    /// 上下文用量（ACP UsageUpdate: used / size / cost）。
    Usage(UsageInfo),
}

/// ACP UsageUpdate 的 UI 投影（只保留显示需要的字段）。
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UsageInfo {
    /// 当前上下文已用 token。
    pub used: u64,
    /// 上下文窗口大小 token。
    pub size: u64,
    /// 累计费用（agent 可选上报）。
    pub cost: Option<UsageCost>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UsageCost {
    pub amount: f64,
    pub currency: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ToolStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum ThreadState {
    Running,
    RequiresAction,
    Idle { stop_reason: Option<String> },
    Other(String),
}

/// 会话实体：ACP `session/update` 折叠出来的条目集合。
///
/// 角色对应 Zed 的 `AcpThread`（那边在客户端进程，我们在 server 进程）：
/// 一个线程一份，随连接创建、随连接消失；历史永远由 agent 重放重建。
/// 消息 id → 条目下标，文本增量按 id 追加；`agent_message` 快照
/// （content = Undefined / Null / Value）分别保留 / 清空 / 替换。
#[derive(Debug, Default)]
pub struct AcpThread {
    entries: Vec<ThreadEntry>,
    messages: std::collections::HashMap<String, usize>,
    /// 修订号：每发布一条 changed 条目 +1。快照带同一个计数，
    /// 客户端据此判断线程事件是否连续（有缺口就重开线程重同步）。
    revision: u64,
}

impl AcpThread {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entries(&self) -> &[ThreadEntry] {
        &self.entries
    }

    /// 当前修订号 = 最后一条已发布条目的序号。
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// 占一个新的修订号，用于线程级非条目事件（权限请求、config options、
    /// 回合结束）：它们也要在线程事件流里占位，序号才能严格连续。
    pub fn next_revision(&mut self) -> u64 {
        self.revision += 1;
        self.revision
    }

    /// 取第 `at` 条并给它分配下一个修订号。
    fn numbered(&mut self, at: usize) -> (u64, ThreadEntry) {
        self.revision += 1;
        (self.revision, self.entries[at].clone())
    }

    /// 追加一段用户文本（v1 / v2 共用）。
    pub fn push_user_text(&mut self, text: String) -> Vec<(u64, ThreadEntry)> {
        let at = if let Some(ThreadEntry::UserText(dest)) = self.entries.last_mut() {
            dest.push_str(&text);
            self.entries.len() - 1
        } else {
            self.entries.push(ThreadEntry::UserText(text));
            self.entries.len() - 1
        };
        vec![self.numbered(at)]
    }

    /// 追加一段 agent 文本（按 message id 累积；v1 / v2 共用）。
    pub fn push_agent_text(&mut self, message_id: String, text: String) -> Vec<(u64, ThreadEntry)> {
        let at = self.message_slot(&message_id);
        if let ThreadEntry::Assistant { text: dest, .. } = &mut self.entries[at] {
            dest.push_str(&text);
        }
        vec![self.numbered(at)]
    }

    ///  upsert 一条工具调用（v1 / v2 共用）。
    pub fn push_tool(
        &mut self,
        id: String,
        title: String,
        status: ToolStatus,
    ) -> Vec<(u64, ThreadEntry)> {
        if let Some(at) = self.entries.iter().position(|entry| match entry {
            ThreadEntry::ToolCall { id: existing, .. } => *existing == id,
            _ => false,
        }) {
            if let ThreadEntry::ToolCall {
                title: dest,
                status: dest_status,
                ..
            } = &mut self.entries[at]
            {
                if !title.is_empty() {
                    *dest = title;
                }
                *dest_status = status;
            }
            return vec![self.numbered(at)];
        }
        self.entries.push(ThreadEntry::ToolCall { id, title, status });
        let at = self.entries.len() - 1;
        vec![self.numbered(at)]
    }

    /// 应用一条 update，返回本次受影响（新增或改变）的 entry 及其修订号。
    /// 实时渲染用：调用方只重画这些 entry，并把它按 `sequence` 发给客户端。
    pub fn apply_with_changes(&mut self, update: acp::SessionUpdate) -> Vec<(u64, ThreadEntry)> {
        let before_len = self.entries.len();
        let before: Vec<ThreadEntry> = self.entries.clone();
        self.apply(update);
        let changed: Vec<usize> = self.entries[..before_len.min(self.entries.len())]
            .iter()
            .zip(before.iter())
            .enumerate()
            .filter_map(|(at, (now, old))| (now != old).then_some(at))
            .chain(before_len..self.entries.len())
            .collect();
        changed.into_iter().map(|at| self.numbered(at)).collect()
    }

    pub fn apply(&mut self, update: acp::SessionUpdate) {
        match update {
            acp::SessionUpdate::UserMessageChunk(chunk) => {
                let text = content_text(&chunk.content);
                push_text(&mut self.entries, text);
            }
            acp::SessionUpdate::AgentMessageChunk(chunk) => {
                let text = content_text(&chunk.content);
                let at = self.message_slot(&chunk.message_id.to_string());
                match &mut self.entries[at] {
                    ThreadEntry::Assistant { text: dest, .. } => dest.push_str(&text),
                    _ => unreachable!("message_slot 指向 Assistant"),
                }
            }
            acp::SessionUpdate::AgentMessage(message) => {
                let at = self.message_slot(&message.message_id.to_string());
                match message.content {
                    agent_client_protocol_schema::MaybeUndefined::Undefined => {}
                    agent_client_protocol_schema::MaybeUndefined::Null => {
                        if let ThreadEntry::Assistant { text, .. } = &mut self.entries[at] {
                            text.clear();
                        }
                    }
                    agent_client_protocol_schema::MaybeUndefined::Value(blocks) => {
                        if let ThreadEntry::Assistant { text, .. } = &mut self.entries[at] {
                            *text = blocks.iter().map(content_text).collect();
                        }
                    }
                }
            }
            acp::SessionUpdate::ToolCallUpdate(call) => {
                let id = call.tool_call_id.to_string();
                let title = match call.title {
                    agent_client_protocol_schema::MaybeUndefined::Value(value) => value,
                    _ => String::new(),
                };
                let status = match call.status {
                    agent_client_protocol_schema::MaybeUndefined::Value(value) => tool_status(value),
                    _ => ToolStatus::Pending,
                };
                if let Some(entry) = self.entries.iter_mut().find_map(|entry| match entry {
                    ThreadEntry::ToolCall { id: existing, .. } if *existing == id => Some(entry),
                    _ => None,
                }) {
                    if let ThreadEntry::ToolCall { title: dest, status: dest_status, .. } = entry {
                        if !title.is_empty() {
                            *dest = title;
                        }
                        *dest_status = status;
                    }
                } else {
                    self.entries.push(ThreadEntry::ToolCall { id, title, status });
                }
            }
            acp::SessionUpdate::CompactionUpdate(_) => {
                self.entries.push(ThreadEntry::ContextCompaction);
            }
            acp::SessionUpdate::StateUpdate(state) => {
                self.entries.push(ThreadEntry::State(thread_state(state)));
            }
            acp::SessionUpdate::UsageUpdate(update) => {
                let cost = match &update.cost {
                    agent_client_protocol_schema::MaybeUndefined::Value(cost) => Some(UsageCost {
                        amount: cost.amount,
                        currency: cost.currency.clone(),
                    }),
                    _ => None,
                };
                self.entries.push(ThreadEntry::Usage(UsageInfo {
                    used: update.used,
                    size: update.size,
                    cost,
                }));
            }
            _ => {}
        }
    }

    fn message_slot(&mut self, id: &str) -> usize {
        if let Some(at) = self.messages.get(id) {
            return *at;
        }
        let at = self.entries.len();
        self.entries.push(ThreadEntry::Assistant {
            message_id: id.to_owned(),
            text: String::new(),
        });
        self.messages.insert(id.to_owned(), at);
        at
    }
}

fn push_text(entries: &mut Vec<ThreadEntry>, text: String) {
    if let Some(ThreadEntry::UserText(dest)) = entries.last_mut() {
        dest.push_str(&text);
    } else {
        entries.push(ThreadEntry::UserText(text));
    }
}

fn content_text(block: &acp::ContentBlock) -> String {
    match block {
        acp::ContentBlock::Text(text) => text.text.clone(),
        acp::ContentBlock::Image(_) => "[image]".into(),
        acp::ContentBlock::Audio(_) => "[audio]".into(),
        acp::ContentBlock::Resource(_) => "[resource]".into(),
        acp::ContentBlock::ResourceLink(link) => {
            format!("[resource: {} <{}>]", link.title.as_deref().unwrap_or(&link.name), link.uri)
        }
        _ => "[unsupported content]".into(),
    }
}

fn tool_status(status: acp::ToolCallStatus) -> ToolStatus {
    match status {
        acp::ToolCallStatus::Pending => ToolStatus::Pending,
        acp::ToolCallStatus::InProgress => ToolStatus::InProgress,
        acp::ToolCallStatus::Completed => ToolStatus::Completed,
        acp::ToolCallStatus::Failed => ToolStatus::Failed,
        acp::ToolCallStatus::Cancelled => ToolStatus::Cancelled,
        acp::ToolCallStatus::Paused => ToolStatus::InProgress,
        acp::ToolCallStatus::Other(_) => ToolStatus::InProgress,
        _ => ToolStatus::InProgress,
    }
}

fn thread_state(state: acp::StateUpdate) -> ThreadState {
    match state {
        acp::StateUpdate::Running(_) => ThreadState::Running,
        acp::StateUpdate::RequiresAction(_) => ThreadState::RequiresAction,
        acp::StateUpdate::Idle(idle) => ThreadState::Idle {
            stop_reason: idle.stop_reason.map(|reason| format!("{reason:?}")),
        },
        other => ThreadState::Other(format!("{other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_append_and_snapshot_replaces() {
        let mut projection = AcpThread::new();
        let id = acp::MessageId::new("m1");
        projection.apply(acp::SessionUpdate::AgentMessageChunk(
            acp::ContentChunk::new("hello ".into(), id.clone()),
        ));
        projection.apply(acp::SessionUpdate::AgentMessageChunk(
            acp::ContentChunk::new("world".into(), id.clone()),
        ));
        assert_eq!(
            projection.entries(),
            &[ThreadEntry::Assistant { message_id: "m1".into(), text: "hello world".into() }]
        );

        projection.apply(acp::SessionUpdate::AgentMessage(
            acp::AgentMessage::new(id).content(vec!["replacement".into()]),
        ));
        assert_eq!(
            projection.entries(),
            &[ThreadEntry::Assistant { message_id: "m1".into(), text: "replacement".into() }]
        );
    }

    #[test]
    fn compaction_is_a_marker_not_a_deletion() {
        let mut projection = AcpThread::new();
        projection.apply(acp::SessionUpdate::UserMessageChunk(
            acp::ContentChunk::new("hi".into(), acp::MessageId::new("u1")),
        ));
        projection.apply(acp::SessionUpdate::CompactionUpdate(
            acp::CompactionUpdate::new(acp::CompactionId::new("c1")),
        ));
        assert_eq!(projection.entries().len(), 2);
        assert_eq!(projection.entries()[1], ThreadEntry::ContextCompaction);
    }
}
