//! 权限请求的客户端表示：从 ACP schema 翻译来的纯数据，UI 只看这一层。

use agent_client_protocol::v2::schema as acp;
use std::sync::Arc;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// 展示给用户的一条权限选项。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PermissionOptionInfo {
    pub id: String,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PermissionPrompt {
    pub title: String,
    pub description: Option<String>,
    pub options: Vec<PermissionOptionInfo>,
}

impl PermissionPrompt {
    pub fn from_request(request: &acp::RequestPermissionRequest) -> Self {
        Self {
            title: request.title.clone(),
            description: request.description.clone(),
            options: request
                .options
                .iter()
                .map(|option| PermissionOptionInfo {
                    id: option.option_id.to_string(),
                    name: option.name.clone(),
                    kind: format!("{:?}", option.kind),
                })
                .collect(),
        }
    }
}

/// 用户的选择。`option_id = None` 表示取消/拒绝（不批准）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PermissionDecision {
    pub option_id: Option<String>,
}

impl PermissionDecision {
    pub fn selected(id: impl Into<String>) -> Self {
        Self { option_id: Some(id.into()) }
    }

    pub fn cancelled() -> Self {
        Self { option_id: None }
    }
}

/// 权限交互通道。调用方消费 `prompt_rx` 展示，用户选择后往 `decision_tx` 回送。
#[derive(Debug)]
pub struct PermissionChannels {
    pub prompt_rx: UnboundedReceiver<PermissionPrompt>,
    pub decision_tx: UnboundedSender<PermissionDecision>,
}

pub fn permission_channels() -> (PermissionChannels, PermissionClient) {
    let (prompt_tx, prompt_rx) = unbounded_channel();
    let (decision_tx, decision_rx) = unbounded_channel();
    (
        PermissionChannels {
            prompt_rx,
            decision_tx,
        },
        PermissionClient {
            prompt_tx,
            decision_rx: Arc::new(tokio::sync::Mutex::new(decision_rx)),
        },
    )
}

/// 协议 handler 侧持有的句柄。
#[derive(Debug, Clone)]
pub struct PermissionClient {
    pub(crate) prompt_tx: UnboundedSender<PermissionPrompt>,
    pub(crate) decision_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<PermissionDecision>>>,
}

impl PermissionPrompt {
    pub fn from_v1(request: &agent_client_protocol::v1::schema::RequestPermissionRequest) -> Self {
        Self {
            title: request.tool_call.fields.title.clone().unwrap_or_else(|| "Permission".into()),
            description: None,
            options: request.options.iter().map(|option| PermissionOptionInfo {
                id: option.option_id.to_string(),
                name: option.name.clone(),
                kind: format!("{:?}", option.kind),
            }).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_from_request_keeps_title_and_options() {
        let request = acp::RequestPermissionRequest::new(
            acp::SessionId::new("s1"),
            "Read file?".to_owned(),
            vec![
                acp::PermissionOption::new(
                    "allow",
                    "Allow once",
                    acp::PermissionOptionKind::AllowOnce,
                ),
                acp::PermissionOption::new(
                    "reject",
                    "Reject",
                    acp::PermissionOptionKind::RejectOnce,
                ),
            ],
        );
        let prompt = PermissionPrompt::from_request(&request);
        assert_eq!(prompt.title, "Read file?");
        assert_eq!(prompt.options.len(), 2);
        assert_eq!(prompt.options[0].id, "allow");
        assert_eq!(prompt.options[0].kind, "AllowOnce");
    }

    #[test]
    fn decision_helpers() {
        assert_eq!(PermissionDecision::selected("allow").option_id.as_deref(), Some("allow"));
        assert_eq!(PermissionDecision::cancelled().option_id, None);
    }
}
