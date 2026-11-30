//! 多会话注册表：每个 session 独立 agent 进程 + 独立通道。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use acp_runtime::{
    AcpAgentSpec, SessionInput, elicitation_channels, permission_channels,
};
use acp_types::{
    ConfigOption, ConfigOptionChoice, ElicitationDecision, ElicitationPrompt, PermissionDecision,
    PermissionPrompt, SessionSummary, ThreadEntry,
};
use tokio::sync::{Mutex, broadcast, mpsc};

use aacode_contracts::HostMessage;

/// 一个会话的所有入口。
#[derive(Clone)]
pub struct SessionHandle {
    pub input_tx: mpsc::UnboundedSender<SessionInput>,
    pub cancel_tx: mpsc::UnboundedSender<()>,
    pub permission_tx: mpsc::UnboundedSender<PermissionDecision>,
    pub elicitation_tx: mpsc::UnboundedSender<ElicitationDecision>,
    pub config_tx: mpsc::UnboundedSender<ConfigOptionChoice>,
}

/// 惰性导入的会话：只登记元信息，首次交互才连 agent。
#[derive(Clone)]
struct PendingSession {
    spec: AcpAgentSpec,
    resume_id: String,
    cwd: PathBuf,
    imported_key: String,
    /// 用户选中的模型（首条消息连上 agent 后应用）。
    model: Option<String>,
}

enum SessionEntry {
    Live(SessionHandle),
    Pending(PendingSession),
}

pub struct SessionRegistry {
    broadcast_tx: broadcast::Sender<HostMessage>,
    sessions: Mutex<HashMap<String, SessionEntry>>,
    /// 会话元信息（含归档标记），与 live handle 分离，便于列表/切换。
    meta: Mutex<HashMap<String, SessionSummary>>,
    /// 我们内部 id → agent 的 session id；on_session 回调 / 导入登记时写入。
    agent_session_ids: std::sync::Mutex<HashMap<String, String>>,
    /// agent 上报的 config options，供新客户端连上后重放。
    config_options: std::sync::Mutex<HashMap<String, Vec<ConfigOption>>>,
    /// 已导入的 agent 会话：`agent/session_id` → 我们内部的 session id。
    imported: Mutex<HashMap<String, String>>,
    next_id: Mutex<u64>,
}

impl SessionRegistry {
    pub fn new(broadcast_tx: broadcast::Sender<HostMessage>) -> Self {
        Self {
            broadcast_tx,
            sessions: Mutex::new(HashMap::new()),
            meta: Mutex::new(HashMap::new()),
            agent_session_ids: std::sync::Mutex::new(HashMap::new()),
            config_options: std::sync::Mutex::new(HashMap::new()),
            imported: Mutex::new(HashMap::new()),
            next_id: Mutex::new(0),
        }
    }

    pub async fn list(&self) -> Vec<SessionSummary> {
        let meta = self.meta.lock().await;
        let mut summaries: Vec<_> = meta.values().cloned().collect();
        // 活跃在前，归档在后；同组按内部 id 排，列表稳定。
        summaries.sort_by(|a, b| {
            a.archived.cmp(&b.archived).then_with(|| a.session_id.cmp(&b.session_id))
        });
        summaries
    }

    pub async fn config_options(&self, id: &str) -> Vec<ConfigOption> {
        self.config_options.lock().expect("config options 锁被污染")
            .get(id).cloned().unwrap_or_default()
    }

    pub async fn summary(&self, id: &str) -> Option<SessionSummary> {
        let mut summary = self.meta.lock().await.get(id).cloned()?;
        summary.agent_session_id = self.agent_session_ids.lock().expect("agent session id 锁被污染").get(id).cloned();
        Some(summary)
    }

    /// 我们内部 id → agent session id，供 fork 解析。
    pub async fn agent_session_id(&self, id: &str) -> Option<String> {
        self.agent_session_ids.lock().expect("agent session id 锁被污染").get(id).cloned()
    }

    async fn next_id(&self) -> String {
        let mut next = self.next_id.lock().await;
        *next += 1;
        format!("s{}", *next)
    }

    /// 新建会话只登记元信息，不 spawn agent（deferred session）。
    /// 首次交互（prompt/cancel/permission/...）经 `handle()` 才连 agent。
    /// `model` 是用户选中的模型 id，连上后由 server 应用。
    pub async fn create(
        self: &Arc<Self>, spec: AcpAgentSpec, agent: &str, project_id: &str, cwd: PathBuf,
        model: Option<String>,
    ) -> String {
        let id = self.next_id().await;
        self.sessions.lock().await.insert(id.clone(), SessionEntry::Pending(PendingSession {
            spec,
            resume_id: String::new(),
            cwd: cwd.clone(),
            imported_key: String::new(),
            model,
        }));
        self.meta.lock().await.insert(id.clone(), SessionSummary {
            session_id: id.clone(),
            project_id: Some(project_id.to_owned()),
            agent_session_id: None,
            agent: agent.to_owned(),
            cwd: cwd.to_string_lossy().into_owned(),
            title: None,
            updated_at: None,
            archived: false,
        });
        id
    }

    pub async fn create_fork(
        self: &Arc<Self>, spec: AcpAgentSpec, agent: &str, parent_id: String,
        project_id: Option<String>, cwd: PathBuf,
    ) -> String {
        let id = self.next_id().await;
        let handle = self.spawn(
            id.clone(), spec, Some(parent_id.clone()), None, cwd.clone(), None, None,
        ).await;
        self.sessions.lock().await.insert(id.clone(), SessionEntry::Live(handle));
        self.meta.lock().await.insert(id.clone(), SessionSummary {
            session_id: id.clone(),
            project_id,
            agent_session_id: None,
            agent: agent.to_owned(),
            cwd: cwd.to_string_lossy().into_owned(),
            title: Some(format!("fork of {parent_id}")),
            updated_at: None,
            archived: false,
        });
        id
    }

    /// 导入 = 惰性登记元数据，不启动 agent 进程。
    ///
    /// 一次导入几百个会话时，spawn 全部 agent 不可接受。首次交互经 `handle()` 才
    /// 连接 agent（走 session/load）。cwd 必须用会话自己的（ACP 要求匹配原工作目录）。
    pub async fn import(
        self: &Arc<Self>,
        spec: AcpAgentSpec,
        agent: &str,
        agent_session_id: String,
        cwd: PathBuf,
        title: Option<String>,
        updated_at: Option<String>,
        project_id: &str,
    ) -> String {
        let key = format!("{agent}/{agent_session_id}");
        let mut sessions = self.sessions.lock().await;
        if let Some(id) = self.imported.lock().await.get(&key) {
            return id.clone();
        }
        let id = self.next_id().await;
        sessions.insert(id.clone(), SessionEntry::Pending(PendingSession {
            spec,
            resume_id: agent_session_id.clone(),
            cwd: cwd.clone(),
            imported_key: key.clone(),
            model: None,
        }));
        self.imported.lock().await.insert(key, id.clone());
        self.agent_session_ids.lock().expect("agent session id 锁被污染").insert(id.clone(), agent_session_id.clone());
        self.meta.lock().await.insert(id.clone(), SessionSummary {
            session_id: id.clone(),
            project_id: Some(project_id.to_owned()),
            agent_session_id: None,
            agent: agent.to_owned(),
            cwd: cwd.to_string_lossy().into_owned(),
            title,
            updated_at,
            archived: true,
        });
        id
    }

    /// 取会话入口；惰性导入的会话在这里首次连上 agent。
    pub async fn handle(self: &Arc<Self>, id: &str) -> Option<SessionHandle> {
        let mut sessions = self.sessions.lock().await;
        match sessions.get(id) {
            Some(SessionEntry::Live(handle)) => Some(handle.clone()),
            Some(SessionEntry::Pending(pending)) => {
                let pending = pending.clone();
                let handle = self.spawn(
                    id.to_owned(),
                    pending.spec,
                    None,
                    if pending.resume_id.is_empty() { None } else { Some(pending.resume_id) },
                    pending.cwd,
                    if pending.imported_key.is_empty() { None } else { Some(pending.imported_key) },
                    pending.model,
                ).await;
                sessions.insert(id.to_owned(), SessionEntry::Live(handle.clone()));
                Some(handle)
            }
            None => None,
        }
    }

    /// 移除会话：pending 直接丢元数据；live 的 drop handle 让 pending
    /// permission/elicitation handler 收到 None 并以 cancelled/decline 结算。
    pub async fn remove(&self, id: &str) {
        self.sessions.lock().await.remove(id);
        self.meta.lock().await.remove(id);
        self.agent_session_ids.lock().expect("agent session id 锁被污染").remove(id);
        let mut imported = self.imported.lock().await;
        imported.retain(|_, value| value != id);
    }

    /// 启动一个 agent 进程并接好全部通道。调用方负责把 handle 放进 sessions。
    async fn spawn(
        self: &Arc<Self>,
        id: String,
        spec: AcpAgentSpec,
        fork_from: Option<String>,
        resume_id: Option<String>,
        cwd: PathBuf,
        _imported_key: Option<String>,
        model: Option<String>,
    ) -> SessionHandle {
        let (input_tx, input_rx) = mpsc::unbounded_channel::<SessionInput>();
        let (cancel_tx, cancel_rx) = mpsc::unbounded_channel::<()>();
        let (permissions, permission_client) = permission_channels();
        let (elicitations, elicitation_client) = elicitation_channels();
        let (config_tx, config_rx) = mpsc::unbounded_channel::<ConfigOptionChoice>();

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

        let id_for_session = id.clone();
        let registry_for_session = Arc::clone(self);
        let id_for_handler = id.clone();
        let id_for_error = id.clone();
        let id_for_end = id.clone();
        let registry = Arc::clone(self);
        let end_tx = self.broadcast_tx.clone();
        let entry_tx = self.broadcast_tx.clone();
        let subagent_tx = self.broadcast_tx.clone();
        let id_for_subagent = id.clone();
        let on_other: Arc<dyn Fn(acp_types::V2SessionNotification) + Send + Sync> =
            Arc::new(move |notification| {
                let title = match &notification.update {
                    acp_types::V2Update::SubagentUpdate(update) => match &update.title {
                        acp_types::MaybeUndefined::Value(value) => Some(value.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                let state = match &notification.update {
                    acp_types::V2Update::StateUpdate(state) => Some(format!("{state:?}")),
                    other => Some(format!("{other:?}")),
                };
                let _ = subagent_tx.send(HostMessage::SubagentUpdate {
                    parent_session_id: id_for_subagent.clone(),
                    child_session_id: notification.session_id.to_string(),
                    title,
                    state,
                });
            });
        let config_broadcast_tx = self.broadcast_tx.clone();
        let registry_for_options = Arc::clone(self);
        // 在 spawn 之前 clone：回调里要发 ConfigOptionChoice 应用选中的模型。
        let apply_config_tx = config_tx.clone();
        tokio::spawn(async move {
            let result = acp_runtime::run_session_auto(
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
                None,
                Some({
                    let tx = config_broadcast_tx.clone();
                    let id = id.clone();
                    let wanted_model = model.clone();
                    Arc::new(move |options: Vec<acp_types::ConfigOption>| {
                        // 用户选中的模型在 session/new 后才拿到 option id，在这里应用。
                        if let Some(wanted) = &wanted_model {
                            if let Some(option) = options.iter().find(|option| option.category == "model") {
                                if let acp_types::ConfigOptionKind::Select { options: choices, .. } = &option.kind {
                                    if choices.iter().any(|choice| choice.value == *wanted) {
                                        let _ = apply_config_tx.send(ConfigOptionChoice {
                                            config_id: option.config_id.clone(),
                                            value: acp_types::ConfigOptionValueChoice::Id { value: wanted.clone() },
                                        });
                                    }
                                }
                            }
                        }
                        let mut store = registry_for_options.config_options
                            .lock().expect("config options 锁被污染");
                        store.insert(id.clone(), options.clone());
                        drop(store);
                        let _ = tx.send(HostMessage::SessionConfigOptions {
                            session_id: id.clone(),
                            options,
                        });
                    })
                }),
                Arc::new(Mutex::new(config_rx)),
                fork_from,
                resume_id,
                Some(Arc::new(move |agent_sid: String| {
                    let mut map = registry_for_session.agent_session_ids
                        .lock().expect("agent session id 锁被污染");
                    map.insert(id_for_session.clone(), agent_sid);
                })),
            )
            .await;
            if let Err(error) = &result {
                eprintln!("会话 {id_for_error} 错误: {error}");
            }
            registry.remove(&id_for_end).await;
            let _ = end_tx.send(HostMessage::SessionEnded {
                session_id: id_for_end,
                reason: result.err().map(|error| error.to_string()),
            });
        });

        SessionHandle {
            input_tx,
            cancel_tx,
            permission_tx: permissions.decision_tx,
            elicitation_tx: elicitations.decision_tx,
            config_tx,
        }
    }
}
