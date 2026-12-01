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

use acp_types::{
    AcpThread, ConfigOption, ConfigOptionChoice, ConfigOptionValueChoice, PermissionDecision,
    PermissionPrompt, ThreadEntry, config_options_from_v2,
};

use crate::permission::PermissionClient;
use crate::session::SessionError;
use crate::session_v1::apply_v1;
use crate::spawn::{AcpAgentSpec, SpawnedAgent};

/// 用户输入的一个回合。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptMode {
    /// 立即送入当前回合：ACP 会让 agent hold 并在下一次模型调用前插入（steering）。
    Steer,
    /// 等当前回合 idle 后再发（follow-up）。
    FollowUp,
}

/// 用户输入流的一个回合。`stop` 表示用户要退出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Prompt { text: String, mode: PromptMode },
    Stop,
}

impl Input {
    pub fn steer(text: impl Into<String>) -> Self {
        Self::Prompt { text: text.into(), mode: PromptMode::Steer }
    }

    pub fn follow_up(text: impl Into<String>) -> Self {
        Self::Prompt { text: text.into(), mode: PromptMode::FollowUp }
    }
}

/// 把用户输入记进线程实体：agent 只在重放历史时回放用户消息，实时回合不回显；
/// 不记的话别的客户端打开线程会缺用户发言。
///
/// 不回传给 `on_entry`：各客户端都在本地回显用户输入，再广播一条会重复。
fn record_user_text(thread: &Arc<Mutex<AcpThread>>, text: &str) {
    thread.lock().expect("thread 锁被污染").push_user_text(text.to_owned());
}

/// 在一个 v1 连接里跑多轮对话。
///
/// `thread` 由调用方持有（server 侧是线程登记表）：条目写进它，
/// 别的客户端打开线程时直接读快照，不用等 agent 重放。
pub async fn run_session_v1<F>(
    spec: &AcpAgentSpec,
    cwd: &Path,
    thread: Arc<Mutex<AcpThread>>,
    input_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<Input>>>,
    on_entry: F,
    cancel_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<()>>>,
    permission_client: Option<Arc<PermissionClient>>,
    elicitation_client: Option<Arc<crate::elicitation::ElicitationClient>>,
    on_other_session: Option<Arc<dyn Fn(v2::UpdateSessionNotification) + Send + Sync>>,
    on_capabilities: Option<Arc<dyn Fn(v2::AgentCapabilities) + Send + Sync>>,
    resume_id: Option<String>,
    on_session: Option<Arc<dyn Fn(String) + Send + Sync>>,
) -> Result<(), SessionError>
where
    F: FnMut(u64, ThreadEntry) + Send + 'static,
{
    let agent = SpawnedAgent::spawn(spec).map_err(|error| SessionError::Spawn(error.to_string()))?;
    let projection = thread;
    let on_entry = Arc::new(Mutex::new(on_entry));

    let projection_for_handler = Arc::clone(&projection);
    let on_entry_for_handler = Arc::clone(&on_entry);
    let projection_for_input = Arc::clone(&projection);

    Client
        .v1()
        .name("aacode-acp-client")
        .on_receive_notification(
            async move |notification: v1::SessionNotification,
                        _conn: ConnectionTo<agent_client_protocol::Agent>| {
                let mut proj = projection_for_handler.lock().expect("projection 锁被污染");
                let changed = apply_v1(&mut proj, notification.update);
                // 回调在投影锁内调用：序号分配与入队必须原子，否则并发发布会让客户端看到倒序。
                for (sequence, entry) in changed {
                    if let Ok(mut callback) = on_entry_for_handler.lock() {
                        callback(sequence, entry);
                    }
                }
                drop(proj);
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
                    let prompt = acp_types::ElicitationPrompt::from_v1(&request);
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

            let mut follow_ups: Vec<String> = Vec::new();
            let mut turns: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();

            loop {
                // 空闲且有排队的 follow-up：发出去
                if turns.is_empty() && !follow_ups.is_empty() {
                    let text = follow_ups.remove(0);
                    spawn_v1_prompt(
                        &mut turns,
                        &connection,
                        &session_id,
                        text,
                        &cancel_rx,
                    );
                }

                tokio::select! {
                    // 某个回合结束（turn 可能是 steer 叠加的多个）
                    Some(result) = turns.join_next() => {
                        if let Err(error) = result {
                            eprintln!("prompt task 错误: {error}");
                        }
                    }
                    input = async {
                        let mut guard = input_rx.lock().await;
                        guard.recv().await
                    } => {
                        let Some(input) = input else { break };
                        match input {
                            Input::Stop => break,
                            Input::Prompt { text, mode } => {
                                record_user_text(&projection_for_input, &text);
                                match mode {
                                    PromptMode::Steer => {
                                        // steer：立即发，agent 会 hold 并插入当前回合
                                        spawn_v1_prompt(
                                            &mut turns,
                                            &connection,
                                            &session_id,
                                            text,
                                            &cancel_rx,
                                        );
                                    }
                                    PromptMode::FollowUp => {
                                        if turns.is_empty() {
                                            spawn_v1_prompt(
                                                &mut turns,
                                                &connection,
                                                &session_id,
                                                text,
                                                &cancel_rx,
                                            );
                                        } else {
                                            follow_ups.push(text);
                                        }
                                    }
                                }
                            }
                        }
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
/// `thread` 同 v1：由调用方持有，条目落在这份实体上。
pub async fn run_session_v2<F>(
    spec: &AcpAgentSpec,
    cwd: &Path,
    thread: Arc<Mutex<AcpThread>>,
    input_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<Input>>>,
    on_entry: F,
    cancel_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<()>>>,
    permission_client: Option<Arc<PermissionClient>>,
    elicitation_client: Option<Arc<crate::elicitation::ElicitationClient>>,
    on_other_session: Option<Arc<dyn Fn(v2::UpdateSessionNotification) + Send + Sync>>,
    on_capabilities: Option<Arc<dyn Fn(v2::AgentCapabilities) + Send + Sync>>,
    on_config_options: Option<Arc<dyn Fn(Vec<ConfigOption>) + Send + Sync>>,
    config_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<ConfigOptionChoice>>>,
    fork_from: Option<String>,
    resume_id: Option<String>,
    on_session: Option<Arc<dyn Fn(String) + Send + Sync>>,
) -> Result<(), SessionError>
where
    F: FnMut(u64, ThreadEntry) + Send + 'static,
{
    let agent = SpawnedAgent::spawn(spec).map_err(|error| SessionError::Spawn(error.to_string()))?;
    let projection = thread;
    let on_entry = Arc::new(Mutex::new(on_entry));
    let (idle_tx, mut idle_rx) = unbounded_channel::<Option<String>>();
    let (other_tx, mut other_rx) = unbounded_channel::<v2::UpdateSessionNotification>();
    let own_session_id: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    let projection_for_handler = Arc::clone(&projection);
    let on_entry_for_handler = Arc::clone(&on_entry);
    let projection_for_input = Arc::clone(&projection);
    let idle_for_handler = idle_tx.clone();
    let active = Arc::new(Mutex::new(false));
    let own_id_for_handler = Arc::clone(&own_session_id);
    let on_config_for_handler = on_config_options.clone();

    Client
        .v2()
        .name("aacode-acp-client")
        .on_receive_notification(
            async move |notification: v2::UpdateSessionNotification,
                        _conn: V2ConnectionTo<agent_client_protocol::Agent>| {
                // 按 child session 路由：非本 session 的 update 不当作父会话内容。
                // initialize / new_session / resume_session 期间还没拿到自己的 id，
                // 这时的 update 一律按本会话处理，不能误判成 subagent。
                let sid = notification.session_id.to_string();
                let is_own = own_id_for_handler.lock().expect("own id 锁被污染")
                    .as_deref().map(|own| own == sid.as_str()).unwrap_or(true);
                if !is_own {
                    let _ = other_tx.send(notification);
                    return Ok(());
                }
                let update = notification.update;
                if let v2::SessionUpdate::ConfigOptionUpdate(config_update) = &update {
                    if let Some(callback) = &on_config_for_handler {
                        callback(config_options_from_v2(&config_update.config_options));
                    }
                    return Ok(());
                }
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
                // 回调在投影锁内调用：序号分配与入队必须原子，否则并发发布会让客户端看到倒序。
                for (sequence, entry) in changed {
                    if let Ok(mut callback) = on_entry_for_handler.lock() {
                        callback(sequence, entry);
                    }
                }
                drop(proj);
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
                    let prompt = acp_types::ElicitationPrompt::from_v2(&request);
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
            if let Some(callback) = &on_capabilities {
                callback(init.capabilities.clone());
            }
            let (session_handle, initial_options) = if let Some(parent) = fork_from {
                let setup = connection.fork_session(v2::SessionId::new(parent), cwd)
                    .start_session().block_task().await?;
                let options = config_options_from_v2(&setup.response.config_options);
                (setup.session, options)
            } else if let Some(id) = resume_id {
                // 打开已有会话时要求全量重放：Zed 路线（内容只在 agent 侧），
                // 重放是客户端拿到历史的唯一来源；不重放时只能从当下开始。
                let request = v2::ResumeSessionRequest::new(v2::SessionId::new(id), cwd)
                    .replay_from(v2::ReplayFrom::Start(v2::ReplayFromStart::new()));
                let setup = connection
                    .resume_session_from(request)
                    .start_session()
                    .block_task()
                    .await?;
                let options = config_options_from_v2(&setup.response.config_options);
                (setup.session, options)
            } else {
                let setup = connection.build_session(cwd).start_session().block_task().await?;
                let options = config_options_from_v2(&setup.response.config_options);
                (setup.session, options)
            };
            let session = Arc::new(session_handle);
            if let Some(callback) = &on_config_options {
                callback(initial_options);
            }
            // 告知通知处理器本会话的 id；之后其它 session_id 的 update 走 subagent 路由。
            *own_session_id.lock().expect("own id 锁被污染") =
                Some(session.session_id().to_string());
            if let Some(callback) = &on_session {
                callback(session.session_id().to_string());
            }
            // 其它 session_id 的 update（subagent 内容）转给调用方，不混进父会话条目。
            if let Some(callback) = &on_other_session {
                let callback = Arc::clone(callback);
                let mut rx = other_rx;
                tokio::spawn(async move {
                    while let Some(notification) = rx.recv().await {
                        callback(notification);
                    }
                });
            }

            // 全局 cancel 监听：收到信号就取消当前活跃工作
            let cancel_session = Arc::clone(&session);
            let cancel_task = tokio::spawn(async move {
                let mut rx = cancel_rx;
                while rx.lock().await.recv().await.is_some() {
                    let _ = cancel_session.cancel_active_work();
                }
            });

            let mut follow_ups: Vec<String> = Vec::new();
            let mut idle_seen = true;
            loop {
                // 空闲时优先发排队的 follow-up
                let input = if idle_seen && !follow_ups.is_empty() {
                    Input::Prompt {
                        text: follow_ups.remove(0),
                        mode: PromptMode::FollowUp,
                    }
                } else {
                    let guard_future = async {
                        let mut guard = input_rx.lock().await;
                        guard.recv().await
                    };
                    tokio::select! {
                        stop = idle_rx.recv() => {
                            if let Some(reason) = stop {
                                eprintln!("[idle: {}]", reason.unwrap_or_else(|| "unknown".into()));
                            }
                            idle_seen = true;
                            continue;
                        }
                        input = guard_future => {
                            let Some(input) = input else { break };
                            input
                        }
                        choice = async {
                            let mut guard = config_rx.lock().await;
                            guard.recv().await
                        } => {
                            if let Some(choice) = choice {
                                let value = match choice.value {
                                    ConfigOptionValueChoice::Id { value } =>
                                        v2::SessionConfigOptionValue::id(v2::SessionConfigValueId::new(value)),
                                    ConfigOptionValueChoice::Boolean { value } =>
                                        v2::SessionConfigOptionValue::boolean(value),
                                };
                                let _ = session.set_config_option(
                                    v2::SessionConfigId::new(choice.config_id), value,
                                ).block_task().await;
                            }
                            continue;
                        }
                    }
                };

                match input {
                    Input::Stop => break,
                    Input::Prompt { text, mode } => {
                        // v2 的 session/prompt 在回合运行时也可发送，agent 会 hold 并在
                        // 下一次模型调用前插入（steering）。idle 由 handler 统一处理。
                        record_user_text(&projection_for_input, &text);
                        session.send_prompt(&text).block_task().await?;
                        idle_seen = false;
                        if mode == PromptMode::FollowUp {
                            // follow-up 已等到 idle 才发，无需额外处理
                        }
                    }
                }
            }
            cancel_task.abort();
            Ok(())
        })
        .await
        .map_err(SessionError::from)
}


/// 自动选协议：先 v2，agent 只支持 v1 时重启走 v1。
pub async fn run_session_auto<F>(
    spec: &AcpAgentSpec,
    cwd: &Path,
    thread: Arc<Mutex<AcpThread>>,
    input_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<Input>>>,
    on_entry: F,
    cancel_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<()>>>,
    permission_client: Option<Arc<PermissionClient>>,
    elicitation_client: Option<Arc<crate::elicitation::ElicitationClient>>,
    on_other_session: Option<Arc<dyn Fn(v2::UpdateSessionNotification) + Send + Sync>>,
    on_capabilities: Option<Arc<dyn Fn(v2::AgentCapabilities) + Send + Sync>>,
    on_config_options: Option<Arc<dyn Fn(Vec<ConfigOption>) + Send + Sync>>,
    config_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<ConfigOptionChoice>>>,
    fork_from: Option<String>,
    resume_id: Option<String>,
    on_session: Option<Arc<dyn Fn(String) + Send + Sync>>,
) -> Result<(), SessionError>
where
    F: FnMut(u64, ThreadEntry) + Send + 'static,
{
    // v2 会在 initialize 阶段就报版本不匹配；此时 input_rx 尚未消费任何回合，
    // 可以直接把同一个 receiver 交给 v1。
    let callback = Arc::new(Mutex::new(on_entry));
    let v2_callback = Arc::clone(&callback);

    match run_session_v2(
        spec,
        cwd,
        Arc::clone(&thread),
        Arc::clone(&input_rx),
        move |sequence, entry| {
            if let Ok(mut callback) = v2_callback.lock() {
                callback(sequence, entry);
            }
        },
        Arc::clone(&cancel_rx),
        permission_client.clone(),
        elicitation_client.clone(),
        on_other_session.clone(),
        on_capabilities.clone(),
        on_config_options.clone(),
        config_rx.clone(),
        fork_from.clone(),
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
                thread,
                input_rx,
                move |sequence, entry| {
                    if let Ok(mut callback) = callback.lock() {
                        callback(sequence, entry);
                    }
                },
                cancel_rx,
                permission_client,
                elicitation_client,
                None,
                None,
                resume_id,
                on_session,
            )
            .await
        }
        Err(error) => Err(error),
    }
}

/// 发一个 v1 prompt，在后台等 response。cancel 只作用于本回合。
fn spawn_v1_prompt(
    turns: &mut tokio::task::JoinSet<()>,
    connection: &ConnectionTo<agent_client_protocol::Agent>,
    session_id: &v1::SessionId,
    text: String,
    cancel_rx: &Arc<tokio::sync::Mutex<UnboundedReceiver<()>>>,
) {
    let connection = connection.clone();
    let session_id = session_id.clone();
    let cancel_rx = Arc::clone(cancel_rx);
    turns.spawn(async move {
        let cancel_conn = connection.clone();
        let cancel_sid = session_id.clone();
        let cancel_task = tokio::spawn(async move {
            if cancel_rx.lock().await.recv().await.is_some() {
                let _ = cancel_conn.send_notification(v1::CancelNotification::new(cancel_sid));
            }
        });
        let response = connection
            .send_request(v1::PromptRequest::new(
                session_id,
                vec![v1::ContentBlock::Text(v1::TextContent::new(text))],
            ))
            .block_task()
            .await;
        cancel_task.abort();
        match response {
            Ok(response) => eprintln!("[idle: {:?}]", response.stop_reason),
            Err(error) => eprintln!("prompt 错误: {error}"),
        }
    });
}
