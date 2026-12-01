//! 切换 agent 时的上下文交接（handoff）。
//!
//! 照搬 t3code `provider-core/src/server/handoffBudget.ts` 的核心算法：
//! 把旧 agent 线程里的对话历史按预算选出来、渲染成文本，拼到发给新 agent 的
//! 第一条 prompt 前面。ACP 的 `session/resume` 只能恢复**同一 agent** 的会话，
//! 跨 agent 没有协议级的交接手段，所以由我们自己在服务端做。
//!
//! 与 t3code 的差异（简化）：不保留 omitted item id 清单、不按 providerThread 的
//! native context usage 调预算——只按固定 token 上限选历史；用户文本在发 prompt 时
//! 才拼上（见 [`compose_prompt`]），不计入这个预算。

use acp_types::ThreadEntry;

/// 默认交接预算（token）。对齐 t3code `DEFAULT_HANDOFF_TOKEN_CAP`。
pub const DEFAULT_HANDOFF_TOKEN_CAP: usize = 16_000;
/// 历史文本硬上限（字节）。对齐 t3code `HANDOFF_BYTE_CAP`。
const HANDOFF_BYTE_CAP: usize = 64_000;
/// 渲染消息的额外开销预留（role 标记、分隔符、JSON 化差异）。
const PER_MESSAGE_OVERHEAD: usize = 64;

/// 一条可交接的历史消息（只保留 role + 文本，工具调用/状态/用量不参与）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoricalMessage {
    pub role: Role,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
}

/// 从 UI 条目里提取可交接的消息。工具调用、状态、用量、压缩标记都不带——
/// t3code 的 handoff 也只带对话文本（"Attached files and native tool/reasoning
/// state are not replayed"）。
pub fn historical_messages(entries: &[ThreadEntry]) -> Vec<HistoricalMessage> {
    entries
        .iter()
        .filter_map(|entry| match entry {
            ThreadEntry::UserText(text) if !text.is_empty() => Some(HistoricalMessage {
                role: Role::User,
                text: text.clone(),
            }),
            ThreadEntry::Assistant { text, .. } if !text.is_empty() => Some(HistoricalMessage {
                role: Role::Assistant,
                text: text.clone(),
            }),
            _ => None,
        })
        .collect()
}

/// 估算 token：历史文本按 UTF-8 每 4 字节一个 token（t3code 同款）。
pub fn estimate_text_tokens(text: &str) -> usize {
    text.len().div_ceil(4)
}

fn token_cap_to_bytes(token_cap: usize) -> usize {
    HANDOFF_BYTE_CAP.min(token_cap.saturating_mul(4))
}

/// 渲染一条消息为交接文本。
fn render_message(message: &HistoricalMessage) -> String {
    let role = match message.role {
        Role::User => "User",
        Role::Assistant => "Assistant",
    };
    format!("{role}: {}", message.text)
}

/// 渲染选中的历史（对齐 t3code `renderHistory`）。
pub fn render_history(messages: &[HistoricalMessage]) -> String {
    messages.iter().map(render_message).collect::<Vec<_>>().join("\n\n")
}

/// 按预算选历史消息（对齐 t3code `selectHistory` 的优先级）：
/// 最后一条 user → 最后一条 assistant → 第一条 user → 从最新往旧遍历。
/// 预算按字节算（token cap × 4，上限 64KB），每条消息含额外开销。
pub fn select_history(messages: &[HistoricalMessage], budget_bytes: usize) -> Vec<HistoricalMessage> {
    let mut selected = vec![false; messages.len()];
    let mut remaining = budget_bytes;
    let mut try_add = |index: usize| {
        if remaining == 0 {
            return;
        }
        let Some(message) = messages.get(index) else {
            return;
        };
        // 同一消息可能被多次提名（最后的 user 也会出现在「从新往旧」的扫描里），
        // 已选中的不再重复扣预算——t3code `selectHistory` 的 `selected.has(index)` 同理。
        if selected[index] {
            return;
        }
        let cost = message.text.len() + PER_MESSAGE_OVERHEAD;
        if cost <= remaining {
            remaining -= cost;
            selected[index] = true;
        }
    };
    try_add(messages.iter().rposition(|m| m.role == Role::User).unwrap_or(usize::MAX));
    try_add(
        messages
            .iter()
            .rposition(|m| m.role == Role::Assistant)
            .unwrap_or(usize::MAX),
    );
    try_add(messages.iter().position(|m| m.role == Role::User).unwrap_or(usize::MAX));
    for index in (0..messages.len()).rev() {
        try_add(index);
    }
    messages
        .iter()
        .enumerate()
        .filter_map(|(index, message)| selected.get(index).copied().unwrap_or(false).then_some(message.clone()))
        .collect()
}

/// 构造交接上下文：把选中的历史渲染成一段说明 + 消息文本。
///
/// **不含用户文本**：跨 agent 新线程是在用户发出下一句之前建立的，那时代还不知道
/// 用户要说什么；用户文本由 [`compose_prompt`] 在真正发 prompt 时拼上。
/// 返回 `None` 表示没有可交接的历史。
pub fn build_context(entries: &[ThreadEntry], token_cap: usize) -> Option<String> {
    let messages = historical_messages(entries);
    if messages.is_empty() {
        return None;
    }
    let selected = select_history(&messages, token_cap_to_bytes(token_cap));
    if selected.is_empty() {
        return None;
    }
    Some(format!(
        "Context handoff from previous agent ({} messages retained, historical context only, not a new request):\n{}",
        selected.len(),
        render_history(&selected),
    ))
}

/// 拼出真正发给新 agent 的 prompt（对齐 t3code `composePrompt`）：
/// 交接上下文在前，用户这一句在后。
pub fn compose_prompt(context: &str, user_text: &str) -> String {
    format!("{context}\n\nUser message:\n{user_text}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(role: Role, text: &str) -> ThreadEntry {
        match role {
            Role::User => ThreadEntry::UserText(text.to_owned()),
            Role::Assistant => ThreadEntry::Assistant {
                message_id: "m".to_owned(),
                text: text.to_owned(),
            },
        }
    }

    #[test]
    fn extracts_only_conversation_text() {
        let entries = vec![
            entry(Role::User, "hello"),
            ThreadEntry::ToolCall {
                id: "t".into(),
                title: "read".into(),
                status: acp_types::ToolStatus::Completed,
            },
            entry(Role::Assistant, "hi"),
        ];
        let messages = historical_messages(&entries);
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].text, "hello");
        assert_eq!(messages[1].text, "hi");
    }

    #[test]
    fn keeps_newest_user_and_assistant_under_small_budget() {
        let messages = vec![
            HistoricalMessage { role: Role::User, text: "old".into() },
            HistoricalMessage { role: Role::Assistant, text: "old reply".into() },
            HistoricalMessage { role: Role::User, text: "new".into() },
            HistoricalMessage { role: Role::Assistant, text: "new reply".into() },
        ];
        // 预算只容得下最后一对。
        let budget = "new".len() + PER_MESSAGE_OVERHEAD + "new reply".len() + PER_MESSAGE_OVERHEAD;
        let selected = select_history(&messages, budget);
        assert_eq!(selected.len(), 2, "{selected:?}");
        assert_eq!(selected[0].text, "new");
        assert_eq!(selected[1].text, "new reply");
    }

    #[test]
    fn context_wraps_history_without_user_message() {
        let entries = vec![entry(Role::User, "previous question"), entry(Role::Assistant, "previous answer")];
        let context = build_context(&entries, DEFAULT_HANDOFF_TOKEN_CAP).unwrap();
        assert!(context.contains("previous question"));
        assert!(context.contains("previous answer"));
        assert!(context.contains("historical context only"));
        assert!(!context.contains("User message:"));
    }

    #[test]
    fn compose_prompt_appends_user_message() {
        let prompt = compose_prompt("Context handoff …", "current question");
        assert_eq!(prompt, "Context handoff …\n\nUser message:\ncurrent question");
    }

    #[test]
    fn no_history_means_no_context() {
        assert!(build_context(&[], DEFAULT_HANDOFF_TOKEN_CAP).is_none());
    }

    #[test]
    fn already_selected_messages_are_not_charged_twice() {
        // 4 条消息、预算刚好装下全部：重复提名（最后 user 也出现在从新往旧的扫描里）
        // 不能把预算多扣一遍，否则中间那条 assistant 会被挤掉。
        let messages = vec![
            HistoricalMessage { role: Role::User, text: "u".into() },
            HistoricalMessage { role: Role::Assistant, text: "a".into() },
            HistoricalMessage { role: Role::User, text: "u".into() },
            HistoricalMessage { role: Role::Assistant, text: "a".into() },
        ];
        let budget = 4 * (1 + PER_MESSAGE_OVERHEAD);
        let selected = select_history(&messages, budget);
        assert_eq!(selected.len(), 4, "{selected:?}");
    }

    #[test]
    fn token_estimate_matches_t3code() {
        assert_eq!(estimate_text_tokens(""), 0);
        assert_eq!(estimate_text_tokens("abcd"), 1);
        assert_eq!(estimate_text_tokens("abcde"), 2);
    }
}
