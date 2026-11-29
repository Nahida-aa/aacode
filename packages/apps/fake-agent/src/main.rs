//! 可编程的 ACP v2 agent。
//!
//! 只实现协议，不连任何模型；用开关控制它声明的能力和发出的交互，
//! 专门用来把 aacode 的 v2-only 路径（fork / subagent / 权限 / 历史重放）实测一遍。
//! stdout 归 ACP JSON-RPC，所有诊断走 stderr。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use agent_client_protocol::v2::{ConnectionTo, Responder, schema};
use agent_client_protocol::{Agent, Client, Error, Result, Stdio, on_receive_notification, on_receive_request};

#[derive(Clone, Debug)]
struct Opts {
    fork: bool,
    permission: bool,
    subagent: bool,
    preload: usize,
}

impl Opts {
    fn from_args() -> Self {
        let mut opts = Self { fork: false, permission: false, subagent: false, preload: 0 };
        for arg in std::env::args().skip(1) {
            match arg.as_str() {
                "--fork" => opts.fork = true,
                "--permission" => opts.permission = true,
                "--subagent" => opts.subagent = true,
                other if other.starts_with("--preload=") => {
                    opts.preload = other.trim_start_matches("--preload=")
                        .parse().expect("--preload 需要数字");
                }
                other => eprintln!("忽略未知参数: {other}"),
            }
        }
        opts
    }
}

#[derive(Clone, Debug)]
struct Session {
    cwd: schema::AbsolutePath,
    title: Option<String>,
    history: Vec<schema::SessionUpdate>,
}

#[derive(Clone, Debug)]
struct FakeAgent {
    state: Arc<Mutex<State>>,
    opts: Arc<Opts>,
}

#[derive(Debug, Default)]
struct State {
    sessions: HashMap<schema::SessionId, Session>,
    next_session: u64,
    next_message: u64,
}

impl FakeAgent {
    fn create(&self, cwd: schema::AbsolutePath, title: Option<String>, copy_from: Option<&Session>) -> schema::SessionId {
        let mut state = self.state.lock().expect("state 锁被污染");
        state.next_session += 1;
        let id = schema::SessionId::new(format!("fake-s{}", state.next_session));
        let history = copy_from.map(|session| session.history.clone()).unwrap_or_default();
        state.sessions.insert(id.clone(), Session { cwd, title, history });
        id
    }

    fn next_message_id(&self) -> schema::MessageId {
        let mut state = self.state.lock().expect("state 锁被污染");
        state.next_message += 1;
        schema::MessageId::new(format!("fake-m{}", state.next_message))
    }

    fn record(&self, session_id: &schema::SessionId, update: schema::SessionUpdate) {
        self.state.lock().expect("state 锁被污染")
            .sessions.entry(session_id.clone())
            .or_insert_with(|| Session {
                cwd: schema::AbsolutePath::new("/tmp"),
                title: None,
                history: Vec::new(),
            })
            .history.push(update);
    }

    fn history(&self, session_id: &schema::SessionId) -> Vec<schema::SessionUpdate> {
        self.state.lock().expect("state 锁被污染")
            .sessions.get(session_id)
            .map(|session| session.history.clone())
            .unwrap_or_default()
    }

    fn list(&self) -> Vec<schema::SessionInfo> {
        let state = self.state.lock().expect("state 锁被污染");
        let mut sessions: Vec<_> = state.sessions.iter().map(|(id, session)| {
            schema::SessionInfo::new(id.clone(), session.cwd.clone()).title(session.title.clone())
        }).collect();
        sessions.sort_by(|a, b| a.session_id.to_string().cmp(&b.session_id.to_string()));
        sessions
    }
}

fn send_update(
    connection: &ConnectionTo<Client>,
    session_id: &schema::SessionId,
    update: schema::SessionUpdate,
) -> Result<()> {
    connection.send_notification(schema::UpdateSessionNotification::new(
        session_id.clone(),
        update,
    ))
}

fn text_block(text: &str) -> schema::ContentBlock {
    schema::ContentBlock::from(text.to_owned())
}

fn model_option(current: &str) -> schema::SessionConfigOption {
    let choices = vec![
        schema::SessionConfigSelectOption::new("m1", "Fake Model 1"),
        schema::SessionConfigSelectOption::new("m2", "Fake Model 2"),
    ];
    schema::SessionConfigOption::select(
        "model",
        "Model",
        current,
        schema::SessionConfigSelectOptions::Ungrouped(choices),
    )
    .description("fake agent 的模型列表")
    .category(schema::SessionConfigOptionCategory::Model)
}

fn invalid_params(message: impl ToString) -> Error {
    Error::invalid_params().data(message.to_string())
}

#[tokio::main]
async fn main() -> Result<()> {
    let opts = Arc::new(Opts::from_args());
    let agent = FakeAgent {
        opts: Arc::clone(&opts),
        state: Arc::new(Mutex::new(State::default())),
    };
    // 预置一些会话，供 server 的 session/list 导入路径查询。
    for i in 0..opts.preload {
        agent.create(
            schema::AbsolutePath::new("/tmp"),
            Some(format!("preloaded-{i}")),
            None,
        );
    }
    eprintln!("fake agent 启动: fork={} permission={} subagent={} preload={}",
        opts.fork, opts.permission, opts.subagent, opts.preload);

    let init_agent = agent.clone();
    let new_agent = agent.clone();
    let list_agent = agent.clone();
    let resume_agent = agent.clone();
    let fork_agent = agent.clone();
    let prompt_agent = agent.clone();

    Agent
        .v2()
        .name("aacode-fake-agent")
        .on_receive_request(
            async move |request: schema::InitializeRequest,
                        responder: Responder<schema::InitializeResponse>,
                        _connection: ConnectionTo<Client>| {
                let mut session_caps = schema::SessionCapabilities::new();
                if init_agent.opts.fork {
                    session_caps = session_caps.fork(schema::SessionForkCapabilities::new());
                }
                responder.respond(
                    schema::InitializeResponse::new(
                        request.protocol_version,
                        schema::Implementation::new("aacode-fake-agent", env!("CARGO_PKG_VERSION")),
                    )
                    .capabilities(schema::AgentCapabilities::new().session(session_caps)),
                )
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |request: schema::NewSessionRequest,
                        responder: Responder<schema::NewSessionResponse>,
                        connection: ConnectionTo<Client>| {
                let id = new_agent.create(request.cwd.clone(), None, None);
                responder.respond(
                    schema::NewSessionResponse::new(id.clone())
                        .config_options(vec![model_option("m1")]),
                )?;
                send_update(&connection, &id,
                    schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(
                        schema::IdleStateUpdate::new(),
                    )))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |_request: schema::ListSessionsRequest,
                        responder: Responder<schema::ListSessionsResponse>,
                        _connection: ConnectionTo<Client>| {
                responder.respond(schema::ListSessionsResponse::new(list_agent.list()))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |request: schema::ResumeSessionRequest,
                        responder: Responder<schema::ResumeSessionResponse>,
                        connection: ConnectionTo<Client>| {
                let history = resume_agent.history(&request.session_id);
                responder.respond(schema::ResumeSessionResponse::new())?;
                for update in history {
                    send_update(&connection, &request.session_id, update)?;
                }
                send_update(&connection, &request.session_id,
                    schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(
                        schema::IdleStateUpdate::new(),
                    )))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |request: schema::ForkSessionRequest,
                        responder: Responder<schema::ForkSessionResponse>,
                        connection: ConnectionTo<Client>| {
                if !fork_agent.opts.fork {
                    return responder.respond_with_error(invalid_params("fork 未启用"));
                }
                let parent = fork_agent.history(&request.session_id);
                let parent_session = fork_agent.state.lock().expect("state 锁被污染")
                    .sessions.get(&request.session_id).cloned();
                let id = fork_agent.create(
                    request.cwd.clone(),
                    Some(format!("fork of {}", request.session_id)),
                    parent_session.as_ref(),
                );
                responder.respond(schema::ForkSessionResponse::new(id.clone()))?;
                for update in parent {
                    send_update(&connection, &id, update)?;
                }
                send_update(&connection, &id,
                    schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(
                        schema::IdleStateUpdate::new(),
                    )))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |request: schema::SetSessionConfigOptionRequest,
                        responder: Responder<schema::SetSessionConfigOptionResponse>,
                        connection: ConnectionTo<Client>| {
                let value = match request.value {
                    schema::SessionConfigOptionValue::Id { value } => value.to_string(),
                    schema::SessionConfigOptionValue::Boolean { value } => value.to_string(),
                    _ => "unknown".to_owned(),
                };
                eprintln!("fake agent 收到 set_config_option: {} = {}", request.config_id, value);
                let options = vec![model_option(&value)];
                let _ = send_update(&connection, &request.session_id,
                    schema::SessionUpdate::ConfigOptionUpdate(
                        schema::ConfigOptionUpdate::new(options.clone()),
                    ));
                responder.respond(schema::SetSessionConfigOptionResponse::new(options))
            },
            on_receive_request!(),
        )
        .on_receive_request(
            async move |request: schema::PromptRequest,
                        responder: Responder<schema::PromptResponse>,
                        connection: ConnectionTo<Client>| {
                let session_id = request.session_id;
                let user_id = prompt_agent.next_message_id();
                let prompt_text = request.prompt.iter().find_map(|block| match block {
                    schema::ContentBlock::Text(text) => Some(text.text.clone()),
                    _ => None,
                }).unwrap_or_default();

                let user_update = schema::SessionUpdate::UserMessage(
                    schema::UserMessage::new(user_id.clone()).content(vec![text_block(&prompt_text)]),
                );
                prompt_agent.record(&session_id, user_update.clone());
                send_update(&connection, &session_id,
                    schema::SessionUpdate::StateUpdate(schema::StateUpdate::Running(
                        schema::RunningStateUpdate::new(),
                    )))?;
                send_update(&connection, &session_id, user_update)?;

                // SDK 禁止在 incoming handler 内 await send_request（会死锁）。
                // 权限/子 agent/回复全部放到独立 task，prompt 先应答。
                let turn_agent = prompt_agent.clone();
                let turn_conn = connection.clone();
                let turn_sid = session_id.clone();
                let turn_text = prompt_text.clone();
                let turn_permission = prompt_agent.opts.permission;
                let turn_subagent = prompt_agent.opts.subagent;
                tokio::spawn(async move {
                    if turn_permission {
                        let options = vec![
                            schema::PermissionOption::new(
                                schema::PermissionOptionId::new("allow"),
                                "Allow",
                                schema::PermissionOptionKind::AllowOnce,
                            ),
                            schema::PermissionOption::new(
                                schema::PermissionOptionId::new("reject"),
                                "Reject",
                                schema::PermissionOptionKind::RejectOnce,
                            ),
                        ];
                        let result = turn_conn.send_request(
                            schema::RequestPermissionRequest::new(
                                turn_sid.clone(),
                                "fake agent 请求权限",
                                options,
                            ),
                        ).block_task().await;
                        eprintln!("权限决策返回: {result:?}");
                    }
                    if turn_subagent {
                        let child = schema::SessionId::new(format!("{turn_sid}-child"));
                        let _ = send_update(&turn_conn, &turn_sid,
                            schema::SessionUpdate::SubagentUpdate(
                                schema::SubagentUpdate::new(child.clone())
                                    .title("fake child agent".to_owned()),
                            ));
                        let _ = send_update(&turn_conn, &child,
                            schema::SessionUpdate::AgentMessageChunk(
                                schema::ContentChunk::new(
                                    text_block("child says hi"),
                                    turn_agent.next_message_id(),
                                ),
                            ));
                    }
                    let answer = format!("fake: {turn_text}");
                    let agent_update = schema::SessionUpdate::AgentMessageChunk(
                        schema::ContentChunk::new(text_block(&answer), turn_agent.next_message_id()),
                    );
                    turn_agent.record(&turn_sid, agent_update.clone());
                    let _ = send_update(&turn_conn, &turn_sid, agent_update);
                    let _ = send_update(&turn_conn, &turn_sid,
                        schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(
                            schema::IdleStateUpdate::new(),
                        )));
                });

                responder.respond(schema::PromptResponse::new(user_id))
            },
            on_receive_request!(),
        )
        .on_receive_notification(
            async move |notification: schema::CancelSessionNotification,
                        _connection: ConnectionTo<Client>| {
                eprintln!("收到 cancel: {}", notification.session_id);
                Ok(())
            },
            on_receive_notification!(),
        )
        .connect_to(Stdio::new())
        .await
}
