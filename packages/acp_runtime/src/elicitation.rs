//! Elicitation 交互通道：提示结构在 `acp_types`，这里只放运行时侧的收发句柄。

use std::sync::Arc;

use acp_types::{ElicitationDecision, ElicitationPrompt};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// 交互通道：调用方消费 `prompt_rx` 展示表单，回送 `decision_tx`。
#[derive(Debug)]
pub struct ElicitationChannels {
    pub prompt_rx: UnboundedReceiver<ElicitationPrompt>,
    pub decision_tx: UnboundedSender<ElicitationDecision>,
}

pub fn elicitation_channels() -> (ElicitationChannels, ElicitationClient) {
    let (prompt_tx, prompt_rx) = unbounded_channel();
    let (decision_tx, decision_rx) = unbounded_channel();
    (
        ElicitationChannels { prompt_rx, decision_tx },
        ElicitationClient {
            prompt_tx,
            decision_rx: Arc::new(tokio::sync::Mutex::new(decision_rx)),
        },
    )
}

/// 协议 handler 侧持有的句柄。
#[derive(Debug, Clone)]
pub struct ElicitationClient {
    pub(crate) prompt_tx: UnboundedSender<ElicitationPrompt>,
    pub(crate) decision_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<ElicitationDecision>>>,
}
