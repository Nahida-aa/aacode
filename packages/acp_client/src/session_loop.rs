//! 长连接的会话循环：一个 agent 进程 + 一个 session，连续处理多个 prompt。
//!
//! 与 `session.rs` 的 one-shot 不同，这里不每轮重启进程，模型上下文才连续。

use std::path::Path;
use std::sync::{Arc, Mutex};

use agent_client_protocol::v1::schema as v1;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::{Client, Error};
use crate::session::is_v1_only;
use agent_client_protocol::v2::schema as v2;
use agent_client_protocol::v2::ConnectionTo as V2ConnectionTo;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::entries::ThreadEntry;
use crate::permission::{PermissionClient, PermissionDecision, PermissionPrompt};
use crate::session::SessionError;
use crate::session_v1::apply_v1;
use crate::spawn::{AcpAgentSpec, SpawnedAgent};

/// 用户输入流的一个回合。`stop` 表示用户要退出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Prompt(String),
    Stop,
}

/// 在一个 v1 连接里跑多轮对话。
pub async fn run_session_v1<F>(
    spec: &AcpAgentSpec,
    cwd: &Path,
    input_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<Input>>>,
    on_entry: F,
    cancel_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<()>>>,
    permission_client: Option<Arc<PermissionClient>>,
    elicitation_client: Option<Arc<crate::elicitation::ElicitationClient>>,
    resume_id: Option<String>,
    on_session: Option<Arc<dyn Fn(String) + Send + Sync>>,
) -> Result<(), SessionError>
where
    F: FnMut(ThreadEntry) + Send + 'static,
{
    let agent = SpawnedAgent::spawn(spec).map_err(|error| SessionError::Spawn(error.to_string()))?;
    let projection = Arc::new(Mutex::new(crate::entries::ThreadProjection::new()));
    let on_entry = Arc::new(Mutex::new(on_entry));

    let projection_for_handler = Arc::clone(&projection);
    let on_entry_for_handler = Arc::clone(&on_entry);

    Client
        .v1()
        .name("aacode-acp-client")
        .on_receive_notification(
            async move |notification: v1::SessionNotification,
                        _conn: ConnectionTo<agent_client_protocol::Agent>| {
                let mut proj = projection_for_handler.lock().expect("projection 锁被污染");
                let changed = apply_v1(&mut proj, notification.update);
                drop(proj);
                for entry in changed {
                    if let Ok(mut callback) = on_entry_for_handler.lock() {
                        callback(entry);
                    }
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: v1::RequestPermissionRequest,
                        responder: agent_client_protocol::v1::Responder<v1::RequestPermissionResponse>,
                        _conn: ConnectionTo<agent_client_protocol::Agent>| {
                if let Some(client) = &permission_client {
                    let prompt = PermissionPrompt::from_v1(&request);
                    if client.prompt_tx.send(prompt).is_ok() {
                        let decision = client.decision_rx.lock().await.recv().await;
                        if let Some(decision) = decision {
                            let response = match decision {
                                PermissionDecision { option_id: Some(id) } =>
                                    v1::RequestPermissionResponse::new(
                                        v1::RequestPermissionOutcome::Selected(
                                            v1::SelectedPermissionOutcome::new(v1::PermissionOptionId::new(id)),
                                        ),
                                    ),
                                PermissionDecision { option_id: None } =>
                                    v1::RequestPermissionResponse::new(v1::RequestPermissionOutcome::Cancelled),
                            };
                            return responder.respond(response);
                        }
                    }
                }
                let reject = request.options.iter()
                    .find(|option| option.kind == v1::PermissionOptionKind::RejectOnce)
                    .map(|option| v1::RequestPermissionResponse::new(
                        v1::RequestPermissionOutcome::Selected(
                            v1::SelectedPermissionOutcome::new(option.option_id.clone()),
                        ),
                    ))
                    .unwrap_or_else(|| v1::RequestPermissionResponse::new(v1::RequestPermissionOutcome::Cancelled));
                responder.respond(reject)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: v1::CreateElicitationRequest,
                        responder: agent_client_protocol::v1::Responder<v1::CreateElicitationResponse>,
                        _conn: ConnectionTo<agent_client_protocol::Agent>| {
                if let Some(client) = &elicitation_client {
                    let prompt = crate::elicitation::ElicitationPrompt::from_v1(&request);
                    if client.prompt_tx.send(prompt).is_ok() {
                        let decision = client.decision_rx.lock().await.recv().await;
                        if let Some(decision) = decision {
                            return responder.respond(decision.into_v1_response());
                        }
                    }
                }
                use v1::{CreateElicitationResponse, ElicitationAction};
                responder.respond(CreateElicitationResponse::new(ElicitationAction::Decline))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent.transport, async move |connection| {
            connection.send_request(v1::InitializeRequest::new(
                agent_client_protocol::schema::ProtocolVersion::V1,
            )).block_task().await?;
            let session_id = if let Some(id) = resume_id {
                let sid = v1::SessionId::new(id);
                connection.send_request(v1::LoadSessionRequest::new(sid.clone(), cwd.to_path_buf()))
                    .block_task().await?;
                sid
            } else {
                let opened = connection.send_request(v1::NewSessionRequest::new(cwd.to_path_buf()))
                    .block_task().await?;
                opened.session_id
            };
            if let Some(callback) = &on_session {
                callback(session_id.to_string());
            }

            loop {
                let Some(input) = input_rx.lock().await.recv().await else { break };
                match input {
                    Input::Stop => break,
                    Input::Prompt(prompt) => {
                        // 每个回合单独监听 cancel，避免上一回合的信号串进下一回合。
                        let conn_for_cancel = connection.clone();
                        let sid = session_id.clone();
                        let cancel_for_turn = Arc::clone(&cancel_rx);
                        let cancel_task = tokio::spawn(async move {
                            if cancel_for_turn.lock().await.recv().await.is_some() {
                                let _ = conn_for_cancel.send_notification(v1::CancelNotification::new(sid));
                            }
                        });

                        let response = connection.send_request(v1::PromptRequest::new(
                            session_id.clone(),
                            vec![v1::ContentBlock::Text(v1::TextContent::new(prompt))],
                        )).block_task().await?;

                        cancel_task.abort();
                        eprintln!("[idle: {:?}]", response.stop_reason);
                    }
                }
            }
            Ok(())
        })
        .await
        .map_err(SessionError::from)
}


/// 在一个 v2 连接里跑多轮对话。
/// v2 的 `session/prompt` 只返回 acceptance，回合完成靠 `StateUpdate::Idle`。
pub async fn run_session_v2<F>(
    spec: &AcpAgentSpec,
    cwd: &Path,
    input_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<Input>>>,
    on_entry: F,
    cancel_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<()>>>,
    permission_client: Option<Arc<PermissionClient>>,
    elicitation_client: Option<Arc<crate::elicitation::ElicitationClient>>,
    resume_id: Option<String>,
    on_session: Option<Arc<dyn Fn(String) + Send + Sync>>,
) -> Result<(), SessionError>
where
    F: FnMut(ThreadEntry) + Send + 'static,
{
    let agent = SpawnedAgent::spawn(spec).map_err(|error| SessionError::Spawn(error.to_string()))?;
    let projection = Arc::new(Mutex::new(crate::entries::ThreadProjection::new()));
    let on_entry = Arc::new(Mutex::new(on_entry));
    let (idle_tx, mut idle_rx) = unbounded_channel::<Option<String>>();

    let projection_for_handler = Arc::clone(&projection);
    let on_entry_for_handler = Arc::clone(&on_entry);
    let idle_for_handler = idle_tx.clone();
    let active = Arc::new(Mutex::new(false));

    Client
        .v2()
        .name("aacode-acp-client")
        .on_receive_notification(
            async move |notification: v2::UpdateSessionNotification,
                        _conn: V2ConnectionTo<agent_client_protocol::Agent>| {
                let update = notification.update;
                let is_idle = matches!(update, v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(_)));
                let is_state = matches!(update, v2::SessionUpdate::StateUpdate(_));
                {
                    let mut flag = active.lock().expect("active 锁被污染");
                    if is_idle && !*flag {
                        return Ok(());
                    }
                    if is_state && !is_idle {
                        *flag = true;
                    }
                }
                let mut proj = projection_for_handler.lock().expect("projection 锁被污染");
                let changed = proj.apply_with_changes(update.clone());
                drop(proj);
                for entry in changed {
                    if let Ok(mut callback) = on_entry_for_handler.lock() {
                        callback(entry);
                    }
                }
                if is_idle {
                    if let v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(idle)) = update {
                        let _ = idle_for_handler.send(idle.stop_reason.map(|r| format!("{r:?}")));
                    }
                }
                Ok(())
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: v2::RequestPermissionRequest,
                        responder: agent_client_protocol::v2::Responder<v2::RequestPermissionResponse>,
                        _conn: V2ConnectionTo<agent_client_protocol::Agent>| {
                if let Some(client) = &permission_client {
                    let prompt = PermissionPrompt::from_request(&request);
                    if client.prompt_tx.send(prompt).is_ok() {
                        let decision = client.decision_rx.lock().await.recv().await;
                        if let Some(decision) = decision {
                            let response = match decision {
                                PermissionDecision { option_id: Some(id) } =>
                                    v2::RequestPermissionResponse::new(
                                        v2::RequestPermissionOutcome::Selected(
                                            v2::SelectedPermissionOutcome::new(
                                                v2::PermissionOptionId::new(id),
                                            ),
                                        ),
                                    ),
                                PermissionDecision { option_id: None } =>
                                    v2::RequestPermissionResponse::new(v2::CancelledPermissionOutcome::new().into()),
                            };
                            return responder.respond(response);
                        }
                    }
                }
                let reject = request.options.iter()
                    .find(|option| option.kind == v2::PermissionOptionKind::RejectOnce)
                    .map(|option| v2::RequestPermissionResponse::new(
                        v2::RequestPermissionOutcome::Selected(
                            v2::SelectedPermissionOutcome::new(option.option_id.clone()),
                        ),
                    ))
                    .unwrap_or_else(|| v2::RequestPermissionResponse::new(v2::CancelledPermissionOutcome::new().into()));
                responder.respond(reject)
            },
            agent_client_protocol::on_receive_request!(),
        )
        .on_receive_request(
            async move |request: v2::CreateElicitationRequest,
                        responder: agent_client_protocol::v2::Responder<v2::CreateElicitationResponse>,
                        _conn: V2ConnectionTo<agent_client_protocol::Agent>| {
                if let Some(client) = &elicitation_client {
                    let prompt = crate::elicitation::ElicitationPrompt::from_v2(&request);
                    if client.prompt_tx.send(prompt).is_ok() {
                        let decision = client.decision_rx.lock().await.recv().await;
                        if let Some(decision) = decision {
                            return responder.respond(decision.into_response());
                        }
                    }
                }
                use v2::{CreateElicitationResponse, ElicitationAction};
                responder.respond(CreateElicitationResponse::new(ElicitationAction::Decline))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent.transport, async move |connection| {
            let init = connection.send_request(v2::InitializeRequest::new(
                agent_client_protocol::schema::ProtocolVersion::V2,
                v2::Implementation::new("aacode-acp-client", env!("CARGO_PKG_VERSION")),
            )).block_task().await?;
            if init.capabilities.session.is_none() {
                return Err(Error::invalid_params().data("agent did not advertise v2 session capability"));
            }
            let session = if let Some(id) = resume_id {
                Arc::new(connection.resume_session(v2::SessionId::new(id), cwd).start_session().block_task().await?.session)
            } else {
                Arc::new(connection.build_session(cwd).start_session().block_task().await?.session)
            };
            if let Some(callback) = &on_session {
                callback(session.session_id().to_string());
            }

            loop {
                match input_rx.lock().await.recv().await {
                    Some(Input::Stop) | None => break,
                    Some(Input::Prompt(prompt)) => {
                        let session_for_cancel = Arc::clone(&session);
                        let cancel_for_turn = Arc::clone(&cancel_rx);
                        let cancel_task = tokio::spawn(async move {
                            if cancel_for_turn.lock().await.recv().await.is_some() {
                                let _ = session_for_cancel.cancel_active_work();
                            }
                        });

                        session.send_prompt(&prompt).block_task().await?;
                        let stop_reason = idle_rx.recv().await.ok_or_else(|| {
                            Error::internal_error().data("agent disconnected before idle")
                        })?;
                        cancel_task.abort();
                        eprintln!("[idle: {}]", stop_reason.unwrap_or_else(|| "unknown".into()));
                    }
                }
            }
            Ok(())
        })
        .await
        .map_err(SessionError::from)
}


/// 自动选协议：先 v2，agent 只支持 v1 时重启走 v1。
pub async fn run_session_auto<F>(
    spec: &AcpAgentSpec,
    cwd: &Path,
    input_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<Input>>>,
    on_entry: F,
    cancel_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<()>>>,
    permission_client: Option<Arc<PermissionClient>>,
    elicitation_client: Option<Arc<crate::elicitation::ElicitationClient>>,
    resume_id: Option<String>,
    on_session: Option<Arc<dyn Fn(String) + Send + Sync>>,
) -> Result<(), SessionError>
where
    F: FnMut(ThreadEntry) + Send + 'static,
{
    // v2 会在 initialize 阶段就报版本不匹配；此时 input_rx 尚未消费任何回合，
    // 可以直接把同一个 receiver 交给 v1。
    let callback = Arc::new(Mutex::new(on_entry));
    let v2_callback = Arc::clone(&callback);

    match run_session_v2(
        spec,
        cwd,
        Arc::clone(&input_rx),
        move |entry| {
            if let Ok(mut callback) = v2_callback.lock() {
                callback(entry);
            }
        },
        Arc::clone(&cancel_rx),
        permission_client.clone(),
        elicitation_client.clone(),
        resume_id.clone(),
        on_session.clone(),
    )
    .await
    {
        Ok(()) => Ok(()),
        Err(error) if is_v1_only(&error) => {
            eprintln!("agent 只支持 ACP v1，重启并用 v1 连接");
            run_session_v1(
                spec,
                cwd,
                input_rx,
                move |entry| {
                    if let Ok(mut callback) = callback.lock() {
                        callback(entry);
                    }
                },
                cancel_rx,
                permission_client,
                elicitation_client,
                resume_id,
                on_session,
            )
            .await
        }
        Err(error) => Err(error),
    }
}
