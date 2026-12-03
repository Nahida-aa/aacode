//! 一次 ACP 会话：spawn agent → initialize → session/new → prompt → 等 idle。
//!
//! entry 是**实时**推给调用方的（`on_entry` 回调），不等回合结束。
//! 取消通过 [`PromptHandle::cancel`] 发协议级 `session/cancel`，不杀进程。

use std::path::Path;
use std::sync::{Arc, Mutex};

use agent_client_protocol::v2::{ConnectionTo, Responder, schema};
use agent_client_protocol::{Client, Error};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use acp_types::{PermissionDecision, PermissionPrompt, ThreadEntry, AcpThread};

use crate::permission::PermissionClient;
use crate::spawn::{AcpAgentSpec, SpawnedAgent};

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("启动 agent 失败：{0}")]
    Spawn(String),
    #[error("ACP 协议错误：{0}")]
    Protocol(String),
    #[error("agent 在回合结束前断开")]
    Disconnected,
}

impl From<Error> for SessionError {
    fn from(error: Error) -> Self {
        Self::Protocol(error.to_string())
    }
}

/// 一次 prompt 的结果：终态 + 完整 entry 快照。
#[derive(Debug)]
pub struct PromptOutcome {
    pub entries: Vec<ThreadEntry>,
    pub stop_reason: Option<String>,
}

/// 与一个 stdio ACP agent 跑一次 prompt。
///
/// - `on_entry` 在每个 `session/update` 到达时被调用（实时渲染用）
/// - 返回的 [`PromptHandle`] 可在运行期间请求协议级取消
/// - 权限请求当前自动拒绝（交互审批是下一步）
pub async fn run_prompt<F>(
    spec: &AcpAgentSpec,
    cwd: &Path,
    prompt: &str,
    on_entry: F,
    cancel_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<()>>>,
    permission_client: Option<Arc<PermissionClient>>,
) -> Result<PromptOutcome, SessionError>
where
    F: FnMut(u64, ThreadEntry) + Send + 'static,
{
    let agent = SpawnedAgent::spawn(spec).map_err(|error| SessionError::Spawn(error.to_string()))?;
    let (idle_tx, mut idle_rx) = unbounded_channel::<Option<String>>();
    let collected: Arc<Mutex<Vec<ThreadEntry>>> = Arc::new(Mutex::new(Vec::new()));
    let on_entry = Arc::new(Mutex::new(on_entry));

    let collected_for_handler = Arc::clone(&collected);
    let on_entry_for_handler = Arc::clone(&on_entry);
    let projection_for_handler = Arc::new(Mutex::new(AcpThread::new()));
    let idle_tx_for_handler = idle_tx.clone();
    let active_for_handler = Arc::new(Mutex::new(false));

    Client
        .v2()
        .name("aacode-acp-client")
        .on_receive_notification(
            async move |notification: schema::UpdateSessionNotification,
                        _connection: ConnectionTo<agent_client_protocol::Agent>| {
                let update = notification.update;
                let is_idle = matches!(update, schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(_)));
                let is_active = matches!(update, schema::SessionUpdate::StateUpdate(_));
                {
                    let mut active = active_for_handler.lock().expect("active 锁被污染");
                    if is_idle && !*active {
                        return Ok(()); // active 之前的 idle 不是本回合终态
                    }
                    if is_active && !is_idle {
                        *active = true;
                    }
                }
                let mut projection = projection_for_handler
                    .lock()
                    .expect("projection 锁被污染");
                let changed = projection.apply_with_changes(update.clone());
                // 回调在投影锁内调用：序号分配与入队必须原子，否则并发发布
                // （例如权限请求任务）会让客户端看到倒序的事件。
                for (sequence, entry) in changed {
                    if let Ok(mut list) = collected_for_handler.lock() {
                        list.push(entry.clone());
                    }
                    if let Ok(mut callback) = on_entry_for_handler.lock() {
                        callback(sequence, entry);
                    }
                }
                drop(projection);
                if is_idle {
                    if let schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(idle)) = update {
                        let _ = idle_tx_for_handler.send(idle.stop_reason.map(|reason| format!("{reason:?}")));
                    }
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: schema::RequestPermissionRequest,
                        responder: Responder<schema::RequestPermissionResponse>,
                        _connection: ConnectionTo<agent_client_protocol::Agent>| {
                if let Some(client) = &permission_client {
                    let prompt = PermissionPrompt::from_request(&request);
                    if client.prompt_tx.send(prompt).is_ok() {
                        let decision = client.decision_rx.lock().await.recv().await;
                        if let Some(decision) = decision {
                            let response = match decision {
                                PermissionDecision { option_id: Some(id) } => {
                                    schema::RequestPermissionResponse::new(
                                        schema::RequestPermissionOutcome::Selected(
                                            schema::SelectedPermissionOutcome::new(
                                                acp_permission_id(&id),
                                            ),
                                        ),
                                    )
                                }
                                PermissionDecision { option_id: None } => {
                                    schema::RequestPermissionResponse::new(
                                        schema::CancelledPermissionOutcome::new().into(),
                                    )
                                }
                            };
                            return responder.respond(response);
                        }
                    }
                }
                responder.respond(reject_permission(&request))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent.transport, async move |connection| {
            let initialize = connection
                .send_request(schema::InitializeRequest::new(
                    agent_client_protocol::schema::ProtocolVersion::V2,
                    schema::Implementation::new("aacode-acp-client", env!("CARGO_PKG_VERSION")),
                ))
                .block_task()
                .await?;
            if initialize.capabilities.session.is_none() {
                return Err(Error::invalid_params()
                    .data("agent did not advertise the v2 session capability"));
            }

            let opened = connection
                .build_session(cwd)
                .start_session()
                .block_task()
                .await?;
            let session = Arc::new(opened.session);

            // 取消监听：收到信号就发协议级 session/cancel。
            let session_for_cancel = Arc::clone(&session);
            let cancel_task = tokio::spawn(async move {
                while cancel_rx.lock().await.recv().await.is_some() {
                    if let Err(error) = session_for_cancel.cancel_active_work() {
                        tracing::error!("session/cancel 发送失败: {error}");
                    }
                }
            });

            session.send_prompt(prompt).block_task().await?;
            let stop_reason = idle_rx.recv().await.ok_or_else(|| {
                Error::internal_error().data("agent disconnected before idle")
            })?;
            cancel_task.abort();
            // close 是清理，失败不该让整个回合报错。
            if let Err(error) = session.close().block_task().await {
                tracing::warn!("session/close 失败（忽略）: {error}");
            }

            let entries = collected.lock().expect("entry 锁被污染").clone();
            Ok(PromptOutcome {
                entries,
                stop_reason,
            })
        })
        .await
        .map_err(SessionError::from)
}

fn acp_permission_id(id: &str) -> schema::PermissionOptionId {
    schema::PermissionOptionId::new(id)
}

fn reject_permission(
    request: &schema::RequestPermissionRequest,
) -> schema::RequestPermissionResponse {
    if let Some(option) = request
        .options
        .iter()
        .find(|option| option.kind == schema::PermissionOptionKind::RejectOnce)
    {
        return schema::RequestPermissionResponse::new(schema::RequestPermissionOutcome::Selected(
            schema::SelectedPermissionOutcome::new(option.option_id.clone()),
        ));
    }
    schema::RequestPermissionResponse::new(schema::CancelledPermissionOutcome::new().into())
}

/// 自动协商：先试 v2；agent 只支持 v1 时（稳定版协议），重启进程走 v1。
///
/// SDK 不能在同一个连接上从 v2 切到 v1，所以降级必然重启 agent。
pub async fn run_prompt_auto<F>(
    spec: &AcpAgentSpec,
    cwd: &Path,
    prompt: &str,
    on_entry: F,
    cancel_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<()>>>,
    permission_client: Option<Arc<crate::permission::PermissionClient>>,
) -> Result<PromptOutcome, SessionError>
where
    F: FnMut(u64, ThreadEntry) + Send + 'static,
{
    let callback = Arc::new(Mutex::new(on_entry));
    let v2_callback = Arc::clone(&callback);
    let v2_permission = permission_client.clone();

    match run_prompt(
        spec,
        cwd,
        prompt,
        move |sequence, entry| {
            if let Ok(mut callback) = v2_callback.lock() {
                callback(sequence, entry);
            }
        },
        Arc::clone(&cancel_rx),
        v2_permission,
    )
    .await
    {
        Ok(outcome) => Ok(outcome),
        Err(error) if is_v1_only(&error) => {
            tracing::warn!("agent 只支持 ACP v1，重启并用 v1 连接");
            crate::session_v1::run_prompt_v1(
                spec,
                cwd,
                prompt,
                move |sequence, entry| {
                    if let Ok(mut callback) = callback.lock() {
                        callback(sequence, entry);
                    }
                },
                Arc::clone(&cancel_rx),
                permission_client,
            )
            .await
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn is_v1_only(error: &SessionError) -> bool {
    is_v1_only_message(&error.to_string())
}

/// v1-only agent 对 v2 initialize 的回复特征：
/// "required ACP protocol version 2 but peer negotiated 1"；
/// 反过来 "requested 1, supported [2]" 是 v2-only agent，不能降级。
pub(crate) fn is_v1_only_message(message: &str) -> bool {
    let message = message.to_lowercase();
    message.contains("peer negotiated 1") || message.contains("lower version")
}

/// 便捷入口：从命令行字符串启动 agent，收集全部 entry 后返回。
pub async fn spawn_prompt_command(
    command: &str,
    cwd: &Path,
    prompt: &str,
) -> Result<Vec<ThreadEntry>, SessionError> {
    let spec = AcpAgentSpec::from_command(command);
    let (_cancel_tx, cancel_rx) = unbounded_channel();
    let outcome = run_prompt(&spec, cwd, prompt, |_, _| {}, Arc::new(tokio::sync::Mutex::new(cancel_rx)), None).await?;
    Ok(outcome.entries)
}
