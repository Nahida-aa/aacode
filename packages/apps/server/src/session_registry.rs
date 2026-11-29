//! 多会话注册表：每个 session 独立 agent 进程 + 独立通道。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use acp_client::{
    AcpAgentSpec, ElicitationDecision, ElicitationPrompt, PermissionDecision, PermissionPrompt,
    SessionInput, ThreadEntry, elicitation_channels, permission_channels,
};
use tokio::sync::{Mutex, broadcast, mpsc};

use crate::protocol::HostMessage;

/// 一个会话的所有入口。
#[derive(Clone)]
pub struct SessionHandle {
    pub input_tx: mpsc::UnboundedSender<SessionInput>,
    pub cancel_tx: mpsc::UnboundedSender<()>,
    pub permission_tx: mpsc::UnboundedSender<PermissionDecision>,
    pub elicitation_tx: mpsc::UnboundedSender<ElicitationDecision>,
}

pub struct SessionRegistry {
    spec: AcpAgentSpec,
    cwd: PathBuf,
    broadcast_tx: broadcast::Sender<HostMessage>,
    sessions: Mutex<HashMap<String, SessionHandle>>,
    next_id: Mutex<u64>,
    /// 最近一次 initialize 声明的 fork 能力（agent 级，不随 session 变）
    supports_fork: std::sync::atomic::AtomicBool,
}

impl SessionRegistry {
    pub fn new(spec: AcpAgentSpec, cwd: PathBuf, broadcast_tx: broadcast::Sender<HostMessage>) -> Self {
        Self {
            spec,
            cwd,
            broadcast_tx,
            sessions: Mutex::new(HashMap::new()),
            next_id: Mutex::new(0),
            supports_fork: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn spec(&self) -> &AcpAgentSpec {
        &self.spec
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    pub fn supports_fork(&self) -> bool {
        self.supports_fork.load(std::sync::atomic::Ordering::Acquire)
    }

    pub async fn list(&self) -> Vec<String> {
        self.sessions.lock().await.keys().cloned().collect()
    }

    pub async fn create(self: &Arc<Self>) -> String {
        self.create_with(None, None, self.cwd.clone()).await
    }

    pub async fn create_fork(self: &Arc<Self>, parent_id: String) -> String {
        self.create_with(Some(parent_id), None, self.cwd.clone()).await
    }

    /// 导入 agent 已有的会话：用它的 id 走 session/load 连接。
    ///
    /// cwd 必须用会话自己的（agent 的 session/load 要求匹配原工作目录），
    /// 不是 server 的默认 cwd。
    pub async fn import(self: &Arc<Self>, agent_session_id: String, cwd: PathBuf) -> String {
        self.create_with(None, Some(agent_session_id), cwd).await
    }

    async fn create_with(
        self: &Arc<Self>,
        fork_from: Option<String>,
        resume_id: Option<String>,
        cwd: PathBuf,
    ) -> String {
        let mut next = self.next_id.lock().await;
        *next += 1;
        let id = format!("s{}", *next);
        drop(next);

        let (input_tx, input_rx) = mpsc::unbounded_channel::<SessionInput>();
        let (cancel_tx, cancel_rx) = mpsc::unbounded_channel::<()>();
        let (permissions, permission_client) = permission_channels();
        let (elicitations, elicitation_client) = elicitation_channels();

        let id_for_handler = id.clone();
        let perm_tx = self.broadcast_tx.clone();
        let mut permission_rx = permissions.prompt_rx;
        tokio::spawn(async move {
            while let Some(prompt) = permission_rx.recv().await {
                let _ = perm_tx.send(HostMessage::PermissionRequest {
                    session_id: id_for_handler.clone(),
                    prompt,
                });
            }
        });

        let id_for_handler = id.clone();
        let eli_tx = self.broadcast_tx.clone();
        let mut elicitation_rx = elicitations.prompt_rx;
        tokio::spawn(async move {
            while let Some(prompt) = elicitation_rx.recv().await {
                let _ = eli_tx.send(HostMessage::ElicitationRequest {
                    session_id: id_for_handler.clone(),
                    prompt,
                });
            }
        });

        let id_for_handler = id.clone();
        let id_for_error = id.clone();
        let id_for_end = id.clone();
        let registry = Arc::clone(self);
        let end_tx = self.broadcast_tx.clone();
        let entry_tx = self.broadcast_tx.clone();
        let subagent_tx = self.broadcast_tx.clone();
        let id_for_subagent = id.clone();
        let fork_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let on_caps_flag = Arc::clone(&fork_flag);
        let on_capabilities: Arc<dyn Fn(acp_client::V2AgentCapabilities) + Send + Sync> =
            Arc::new(move |caps| {
                on_caps_flag.store(
                    caps.session.as_ref().and_then(|session| session.fork.as_ref()).is_some(),
                    std::sync::atomic::Ordering::Release,
                );
            });
        let registry_caps = Arc::clone(self);
        let caps_flag = Arc::clone(&fork_flag);
        tokio::spawn(async move {
            // capabilities 在 initialize 时到达；等一小段时间后同步到 registry
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            registry_caps.supports_fork.store(
                caps_flag.load(std::sync::atomic::Ordering::Acquire),
                std::sync::atomic::Ordering::Release,
            );
        });
        let on_other: Arc<dyn Fn(acp_client::V2SessionNotification) + Send + Sync> =
            Arc::new(move |notification| {
                use acp_client::v2_content_value as _v2cv;
                let title = match &notification.update {
                    acp_client::V2Update::SubagentUpdate(update) => match &update.title {
                        acp_client::MaybeUndefined::Value(value) => Some(value.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                let state = match &notification.update {
                    acp_client::V2Update::StateUpdate(state) => Some(format!("{state:?}")),
                    _ => None,
                };
                let _ = subagent_tx.send(HostMessage::SubagentUpdate {
                    parent_session_id: id_for_subagent.clone(),
                    child_session_id: notification.session_id.to_string(),
                    title,
                    state,
                });
            });
        let spec = self.spec.clone();
        tokio::spawn(async move {
            let result = acp_client::run_session_auto(
                &spec,
                &cwd,
                Arc::new(Mutex::new(input_rx)),
                move |entry: ThreadEntry| {
                    let _ = entry_tx.send(HostMessage::Entry {
                        session_id: id_for_handler.clone(),
                        entry,
                    });
                },
                Arc::new(Mutex::new(cancel_rx)),
                Some(Arc::new(permission_client)),
                Some(Arc::new(elicitation_client)),
                Some(on_other),
                Some(on_capabilities),
                None,
                None,
                None,
            )
            .await;
            if let Err(error) = &result {
                eprintln!("会话 {id_for_error} 错误: {error}");
            }
            // terminal settlement：移除 handle（drop decision_tx → pending handler
            // 以 cancelled 结算），并通知所有客户端会话已结束。
            registry.remove(&id_for_end).await;
            let _ = end_tx.send(HostMessage::SessionEnded {
                session_id: id_for_end,
                reason: result.err().map(|error| error.to_string()),
            });
        });

        let handle = SessionHandle {
            input_tx,
            cancel_tx,
            permission_tx: permissions.decision_tx,
            elicitation_tx: elicitations.decision_tx,
        };
        self.sessions.lock().await.insert(id.clone(), handle);
        id
    }

    pub async fn handle(&self, id: &str) -> Option<SessionHandle> {
        self.sessions.lock().await.get(id).cloned()
    }

    /// 会话结束时移除 handle：drop decision_tx 会让所有 pending 的
    /// permission/elicitation handler 收到 None 并以 cancelled/decline 结算。
    pub async fn remove(&self, id: &str) -> Option<SessionHandle> {
        self.sessions.lock().await.remove(id)
    }
}
