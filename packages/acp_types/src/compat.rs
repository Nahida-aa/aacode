//! v1 → v2 适配层。领域层只认 v2，旧协议在边界转一次（Zed 的做法）。
//!
//! 这样将来出 v3 只需要再加一个 `from_v2` 适配器，不用给每种协议写一套投影。

use agent_client_protocol_schema::{v1 as acp_v1, v2 as acp_v2};

/// 把 v1 的 SessionUpdate 转成 v2。
/// 无法表达的更新返回 `None`（UI 可以忽略），不会污染领域模型。
pub fn from_v1(update: acp_v1::SessionUpdate) -> Option<acp_v2::SessionUpdate> {
    use acp_v1::SessionUpdate as V1;
    use acp_v2::SessionUpdate as V2;

    let converted = match update {
        V1::UserMessageChunk(chunk) => {
            let id = chunk.message_id.map(|id| id.to_string()).unwrap_or_else(|| "v1-user".into());
            V2::UserMessageChunk(acp_v2::ContentChunk::new(
                from_v1_content(chunk.content),
                acp_v2::MessageId::new(id),
            ))
        }
        V1::AgentMessageChunk(chunk) => {
            let id = chunk.message_id.map(|id| id.to_string()).unwrap_or_else(|| "v1-agent".into());
            V2::AgentMessageChunk(acp_v2::ContentChunk::new(
                from_v1_content(chunk.content),
                acp_v2::MessageId::new(id),
            ))
        }
        V1::AgentThoughtChunk(chunk) => {
            let id = chunk.message_id.map(|id| id.to_string()).unwrap_or_else(|| "v1-thought".into());
            V2::AgentThoughtChunk(acp_v2::ContentChunk::new(
                from_v1_content(chunk.content),
                acp_v2::MessageId::new(id),
            ))
        }
        V1::ToolCall(call) => V2::ToolCallUpdate(
            acp_v2::ToolCallUpdate::new(acp_v2::ToolCallId::new(call.tool_call_id.to_string()))
                .title(call.title)
                .status(acp_v2::ToolCallStatus::Pending),
        ),
        V1::ToolCallUpdate(update) => {
            let mut converted = acp_v2::ToolCallUpdate::new(acp_v2::ToolCallId::new(
                update.tool_call_id.to_string(),
            ));
            if let Some(title) = update.fields.title {
                converted = converted.title(title);
            }
            if let Some(status) = update.fields.status {
                converted = converted.status(from_v1_tool_status(status));
            }
            V2::ToolCallUpdate(converted)
        }
        V1::UsageUpdate(update) => {
            let mut converted = acp_v2::UsageUpdate::new(update.used, update.size);
            if let Some(cost) = update.cost {
                converted = converted.cost(acp_v2::Cost::new(cost.amount, cost.currency));
            }
            V2::UsageUpdate(converted)
        }
        // 其它更新 UI 暂不渲染，丢弃即可。
        _ => return None,
    };
    Some(converted)
}

fn from_v1_content(content: acp_v1::ContentBlock) -> acp_v2::ContentBlock {
    use acp_v1::ContentBlock as V1;
    match content {
        V1::Text(text) => acp_v2::ContentBlock::Text(acp_v2::TextContent::new(text.text)),
        V1::Image(image) => acp_v2::ContentBlock::Image(acp_v2::ImageContent::new(
            image.data,
            image.mime_type,
        )),
        V1::Audio(audio) => acp_v2::ContentBlock::Audio(acp_v2::AudioContent::new(
            audio.data,
            audio.mime_type,
        )),
        V1::ResourceLink(link) => acp_v2::ContentBlock::ResourceLink(acp_v2::ResourceLink::new(
            link.name,
            link.uri,
        )),
        _ => acp_v2::ContentBlock::Text(acp_v2::TextContent::new("[unsupported content]")),
    }
}

fn from_v1_tool_status(status: acp_v1::ToolCallStatus) -> acp_v2::ToolCallStatus {
    use acp_v1::ToolCallStatus as S;
    match status {
        S::Pending => acp_v2::ToolCallStatus::Pending,
        S::InProgress => acp_v2::ToolCallStatus::InProgress,
        S::Completed => acp_v2::ToolCallStatus::Completed,
        S::Failed => acp_v2::ToolCallStatus::Failed,
        _ => acp_v2::ToolCallStatus::InProgress,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_chunk_keeps_id_and_content() {
        let chunk = acp_v1::ContentChunk::new(
            acp_v1::ContentBlock::Text(acp_v1::TextContent::new("hello")),
        )
        .message_id(acp_v1::MessageId::new("m1"));
        let converted = from_v1(acp_v1::SessionUpdate::AgentMessageChunk(chunk)).unwrap();
        match converted {
            acp_v2::SessionUpdate::AgentMessageChunk(chunk) => {
                assert_eq!(chunk.message_id.to_string(), "m1");
                match chunk.content {
                    acp_v2::ContentBlock::Text(text) => assert_eq!(text.text, "hello"),
                    _ => panic!("expected text"),
                }
            }
            _ => panic!("expected agent chunk"),
        }
    }

    #[test]
    fn missing_message_id_gets_stable_placeholder() {
        let chunk = acp_v1::ContentChunk::new(
            acp_v1::ContentBlock::Text(acp_v1::TextContent::new("hi")),
        );
        let converted = from_v1(acp_v1::SessionUpdate::AgentMessageChunk(chunk)).unwrap();
        match converted {
            acp_v2::SessionUpdate::AgentMessageChunk(chunk) => {
                assert_eq!(chunk.message_id.to_string(), "v1-agent");
            }
            _ => panic!("expected agent chunk"),
        }
    }
}
