//! 权限交互通道：提示结构在 `acp_types`，这里只放运行时侧的收发句柄。

use std::sync::Arc;

use acp_types::{PermissionDecision, PermissionPrompt};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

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
