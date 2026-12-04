//! 连接层的行为测试：进程内 fake agent（`Channel::duplex()`），不起子进程。
//!
//! 覆盖计划里要求的几件事：连接复用 / spec 变化 / 错误可重连、响应前暂存、
//! 按会话路由、per-session cancel、未注册会话报错、v1 一连接多会话。

use super::*;
use crate::connection::*;
use agent_client_protocol::v1::schema as v1;
use agent_client_protocol::v2::schema as v2;
use std::sync::{Arc, Mutex};
use agent_client_protocol::{Agent as AgentRole, Channel};
use std::sync::atomic::{AtomicUsize, Ordering};

/// fake agent 记下的东西：它能主动往客户端发通知（`connection` 在 initialize 时拿到）。
#[derive(Default)]
struct Recorded {
    connection: Option<agent_client_protocol::v2::ConnectionTo<agent_client_protocol::Client>>,
    sessions: Vec<String>,
    prompts: Vec<(String, String)>,
    cancels: Vec<String>,
    closed: Vec<String>,
}

type Recording = Arc<Mutex<Recorded>>;

fn recorded(recording: &Recording) -> std::sync::MutexGuard<'_, Recorded> {
    recording.lock().expect("记录锁被污染")
}

/// 起一个进程内 v2 agent：new 会话时先推一条 update 再响应（验证响应前暂存）。
fn fake_v2() -> (Channel, Recording) {
    let recording: Recording = Arc::new(Mutex::new(Recorded::default()));
    (fake_v2_recording(Arc::clone(&recording)), recording)
}

/// 用调用方给的记录起 v2 agent（测试要在外面读连接句柄/记录时用）。
fn fake_v2_recording(recording: Recording) -> Channel {
    fake_v2_builder(recording, false)
}

/// 带一个 model select option 的 v2 agent：`session/new` 报默认 `a`，
/// `session/set_config_option` 按请求值返回确认后的 options。
fn fake_v2_with_model(recording: Recording) -> Channel {
    fake_v2_builder(recording, true)
}

/// 模型 option：category 是 `model`，可选 `a` / `b`。
fn model_option(current: &str) -> v2::SessionConfigOption {
    v2::SessionConfigOption::select(
        "model",
        "Model",
        v2::SessionConfigValueId::new(current),
        v2::SessionConfigSelectOptions::Ungrouped(vec![
            v2::SessionConfigSelectOption::new(v2::SessionConfigValueId::new("a"), "A"),
            v2::SessionConfigSelectOption::new(v2::SessionConfigValueId::new("b"), "B"),
        ]),
    )
    .category(v2::SessionConfigOptionCategory::Model)
}

fn fake_v2_builder(recording: Recording, advertise_model: bool) -> Channel {
    let (client, agent) = Channel::duplex();
    let counter = Arc::new(AtomicUsize::new(0));

    let for_init = Arc::clone(&recording);
    let for_new = Arc::clone(&recording);
    let for_prompt = Arc::clone(&recording);
    let for_cancel = Arc::clone(&recording);
    let for_close = Arc::clone(&recording);
    tokio::spawn(async move {
        AgentRole
            .v2()
            .name("fake-agent")
            .on_receive_request(
                async move |_request: v2::InitializeRequest,
                            responder: agent_client_protocol::v2::Responder<v2::InitializeResponse>,
                            connection: agent_client_protocol::v2::ConnectionTo<agent_client_protocol::Client>| {
                    recorded(&for_init).connection = Some(connection);
                    let capabilities = v2::AgentCapabilities::new()
                        .session(v2::SessionCapabilities::new());
                    responder.respond(v2::InitializeResponse::new(
                        agent_client_protocol::schema::ProtocolVersion::V2,
                        v2::Implementation::new("fake-agent", "0.1.0"),
                    ).capabilities(capabilities))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |_request: v2::NewSessionRequest,
                            responder: agent_client_protocol::v2::Responder<v2::NewSessionResponse>,
                            connection: agent_client_protocol::v2::ConnectionTo<agent_client_protocol::Client>| {
                    let session_id = format!("s{}", counter.fetch_add(1, Ordering::SeqCst) + 1);
                    recorded(&for_new).sessions.push(session_id.clone());
                    // 响应前先发一条：客户端必须靠「响应前暂存」才收得到。
                    let _ = connection.send_notification(v2::UpdateSessionNotification::new(
                        session_id.clone(),
                        v2::SessionUpdate::AgentMessage(v2::AgentMessage::new(format!(
                            "{session_id}-early"
                        ))),
                    ));
                    let response = v2::NewSessionResponse::new(session_id);
                    let response = if advertise_model {
                        response.config_options(vec![model_option("a")])
                    } else {
                        response
                    };
                    responder.respond(response)
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: v2::SetSessionConfigOptionRequest,
                            responder: agent_client_protocol::v2::Responder<v2::SetSessionConfigOptionResponse>,
                            _connection: agent_client_protocol::v2::ConnectionTo<agent_client_protocol::Client>| {
                    let current = match &request.value {
                        v2::SessionConfigOptionValue::Id { value } => value.to_string(),
                        other => panic!("模型是 id 值，实际 {other:?}"),
                    };
                    responder.respond(v2::SetSessionConfigOptionResponse::new(vec![
                        model_option(&current),
                    ]))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: v2::PromptRequest,
                            responder: agent_client_protocol::v2::Responder<v2::PromptResponse>,
                            connection: agent_client_protocol::v2::ConnectionTo<agent_client_protocol::Client>| {
                    let session_id = request.session_id.to_string();
                    recorded(&for_prompt).prompts.push((session_id.clone(), "prompt".to_owned()));
                    let _ = connection.send_notification(v2::UpdateSessionNotification::new(
                        session_id.clone(),
                        v2::SessionUpdate::AgentMessage(v2::AgentMessage::new(format!(
                            "{session_id}-reply"
                        ))),
                    ));
                    let _ = connection.send_notification(v2::UpdateSessionNotification::new(
                        session_id.clone(),
                        v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(
                            v2::IdleStateUpdate::new(),
                        )),
                    ));
                    responder.respond(v2::PromptResponse::new(format!("{session_id}-message")))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: v2::CloseSessionRequest,
                            responder: agent_client_protocol::v2::Responder<v2::CloseSessionResponse>,
                            _connection: agent_client_protocol::v2::ConnectionTo<agent_client_protocol::Client>| {
                    recorded(&for_close).closed.push(request.session_id.to_string());
                    responder.respond(v2::CloseSessionResponse::new())
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_notification(
                async move |notification: v2::CancelSessionNotification,
                            _connection: agent_client_protocol::v2::ConnectionTo<agent_client_protocol::Client>| {
                    recorded(&for_cancel).cancels.push(notification.session_id.to_string());
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            )
            .connect_to(agent)
            .await
    });
    client
}

/// 进程内 v1 agent：一连接多会话（validation: v1 不需要独占）。
fn fake_v1() -> (Channel, Recording) {
    let (client, agent) = Channel::duplex();
    let recording: Recording = Arc::new(Mutex::new(Recorded::default()));
    let counter = Arc::new(AtomicUsize::new(0));

    let for_new = Arc::clone(&recording);
    let for_prompt = Arc::clone(&recording);
    tokio::spawn(async move {
        AgentRole
            .v1()
            .name("fake-v1-agent")
            .on_receive_request(
                async move |_request: v1::InitializeRequest,
                            responder: agent_client_protocol::v1::Responder<v1::InitializeResponse>,
                            connection: agent_client_protocol::v1::ConnectionTo<
                                agent_client_protocol::Client,
                            >| {
                    let _ = &connection;
                    responder.respond(v1::InitializeResponse::new(
                        agent_client_protocol::schema::ProtocolVersion::V1,
                    ))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |_request: v1::NewSessionRequest,
                            responder: agent_client_protocol::v1::Responder<v1::NewSessionResponse>,
                            _connection: agent_client_protocol::v1::ConnectionTo<
                                agent_client_protocol::Client,
                            >| {
                    let session_id = format!("v{}", counter.fetch_add(1, Ordering::SeqCst) + 1);
                    recorded(&for_new).sessions.push(session_id.clone());
                    responder.respond(v1::NewSessionResponse::new(session_id))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async move |request: v1::PromptRequest,
                            responder: agent_client_protocol::v1::Responder<v1::PromptResponse>,
                            connection: agent_client_protocol::v1::ConnectionTo<
                                agent_client_protocol::Client,
                            >| {
                    let session_id = request.session_id.to_string();
                    recorded(&for_prompt).prompts.push((session_id.clone(), "prompt".to_owned()));
                    let _ = connection.send_notification(v1::SessionNotification::new(
                        v1::SessionId::new(session_id.clone()),
                        v1::SessionUpdate::AgentMessageChunk(v1::ContentChunk::new(
                            v1::ContentBlock::Text(v1::TextContent::new(format!(
                                "{session_id}-reply"
                            ))),
                        )),
                    ));
                    responder.respond(v1::PromptResponse::new(v1::StopReason::EndTurn))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_to(agent)
            .await
    });
    (client, recording)
}

fn request() -> ConnectionRequest {
    ConnectionRequest { agent: "fake".to_owned(), spec: AcpAgentSpec::new("fake") }
}

/// 只连不 spawn 的 store：每次调用都起一个新的进程内 fake agent。
fn in_memory_store(opened: Arc<AtomicUsize>) -> AgentConnectionStore {
    AgentConnectionStore::with_connector(Arc::new(move |request| {
        let opened = Arc::clone(&opened);
        Box::pin(async move {
            opened.fetch_add(1, Ordering::SeqCst);
            ConnectedAgent::connect(request, || Ok(fake_v2().0)).await
        })
    }))
}

/// 同上，但把 fake agent 的记录留给测试读（断言协议层行为时用）。
fn in_memory_store_recording(recording: Recording) -> AgentConnectionStore {
    in_memory_store_from(fake_v2_recording, recording)
}

/// 用指定的 fake agent 构造函数起连接（验证 config options 行为时用）。
fn in_memory_store_from(
    factory: fn(Recording) -> Channel,
    recording: Recording,
) -> AgentConnectionStore {
    AgentConnectionStore::with_connector(Arc::new(move |request| {
        let channel = factory(Arc::clone(&recording));
        Box::pin(async move {
            let mut channel = Some(channel);
            ConnectedAgent::connect(request, || {
                channel.take().ok_or_else(|| "只连一次".to_owned())
            })
            .await
        })
    }))
}

/// 一版 options 里 model option 的当前值。
fn model_current(options: &[acp_types::ConfigOption]) -> Option<String> {
    let option = options.iter().find(|option| option.category == "model")?;
    match &option.kind {
        acp_types::ConfigOptionKind::Select { current_value, .. } => current_value.clone(),
        _ => None,
    }
}

fn session_request() -> SessionRequest {
    SessionRequest {
        cwd: std::env::temp_dir(),
        resume: None,
        fork_from: None,
        permission: None,
        elicitation: None,
    }
}

#[tokio::test]
async fn store_reuses_connection_for_the_same_agent() {
    let opened = Arc::new(AtomicUsize::new(0));
    let store = in_memory_store(Arc::clone(&opened));
    let first = store.connection_for(&request()).await.expect("连接成功");
    let second = store.connection_for(&request()).await.expect("连接成功");
    assert!(Arc::ptr_eq(&first, &second), "同一 agent 必须复用连接");
    assert_eq!(opened.load(Ordering::SeqCst), 1);
    assert!(store.is_connected("fake"));
}

#[tokio::test]
async fn store_reopens_on_spec_change_without_killing_the_old_session() {
    let opened = Arc::new(AtomicUsize::new(0));
    let store = in_memory_store(Arc::clone(&opened));
    let old = store.connection_for(&request()).await.expect("连接成功");
    let session = old.open_session(session_request()).await.expect("开会话");

    let mut changed = request();
    changed.spec = AcpAgentSpec::new("fake").env("TOKEN", "new");
    let new = store.connection_for(&changed).await.expect("重新连接成功");
    assert!(!Arc::ptr_eq(&old, &new), "spec 变了要换新连接");
    assert_eq!(opened.load(Ordering::SeqCst), 2);
    // 旧连接不杀：它服务着的会话仍然在表里。
    assert_eq!(old.session_ids(), vec![session.handle.session_id.clone()]);
}

#[tokio::test]
async fn store_error_is_removed_so_next_request_reconnects() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let store = AgentConnectionStore::with_connector(Arc::new({
        let attempts = Arc::clone(&attempts);
        move |request| {
            let attempts = Arc::clone(&attempts);
            Box::pin(async move {
                if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Err("第一次连不上".to_owned());
                }
                ConnectedAgent::connect(request, || Ok(fake_v2().0)).await
            })
        }
    }));
    assert!(store.connection_for(&request()).await.is_err());
    // 错误不占键：条目被移除，状态回到 Disconnected（从未建立过连接），
    // 下一次请求可以重连。Failed 只用于「曾连上后断开」的场景。
    assert!(!store.is_connected("fake"));
    assert!(store.connection_for(&request()).await.is_ok());
    assert!(store.is_connected("fake"));
}

#[tokio::test]
async fn closed_connection_reports_disconnected_and_reconnects() {
    let opened = Arc::new(AtomicUsize::new(0));
    let store = in_memory_store(Arc::clone(&opened));
    let first = store.connection_for(&request()).await.expect("连接成功");
    assert!(store.is_connected("fake"));

    // 模拟 agent 进程退出：连接驱动结束，投影回到 Disconnected。
    first.shutdown();
    let mut disconnected = false;
    for _ in 0..100 {
        if !store.is_connected("fake") {
            disconnected = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(disconnected, "连接断开后状态应回到 Disconnected");

    // 下次请求重新建连接：断掉的连接不能再被复用。
    let second = store.connection_for(&request()).await.expect("重新连接成功");
    assert!(!Arc::ptr_eq(&first, &second));
    assert_eq!(opened.load(Ordering::SeqCst), 2);
    assert!(store.is_connected("fake"));
}

/// 连接断开时正在跑的会话要自己退出：连接对象可能还被连接表强持有，
/// 更新通道不会因此关闭，只能靠 `wait_closed`。
#[tokio::test]
async fn session_loop_exits_when_the_connection_dies() {
    let store = in_memory_store(Arc::new(AtomicUsize::new(0)));
    let connected = store.connection_for(&request()).await.expect("连接成功");
    let session = connected.open_session(session_request()).await.expect("开会话");
    let thread = Arc::new(Mutex::new(acp_types::AcpThread::new()));
    let task = tokio::spawn(crate::session_loop::run_session(
        session,
        thread,
        crate::session_loop::SessionCallbacks {
            on_entry: Box::new(|_, _| {}),
            on_subagent: None,
            on_config_options: None,
        },
        None,
    ));
    connected.shutdown();
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .expect("连接断开后会话循环必须退出")
        .expect("任务不应 panic");
    assert!(result.is_ok(), "连接断开是正常结束：{result:?}");
}

#[tokio::test]
async fn updates_sent_before_the_response_are_delivered_in_order() {
    let store = in_memory_store(Arc::new(AtomicUsize::new(0)));
    let connected = store.connection_for(&request()).await.expect("连接成功");
    let session = connected.open_session(session_request()).await.expect("开会话");
    let mut updates = session.events.updates.lock().await;
    let first = updates.recv().await.expect("响应前的 update 不能丢");
    let SessionUpdate::V2(notification) = first else { panic!("应当是 v2 update") };
    let text = match notification.update {
        v2::SessionUpdate::AgentMessage(message) => format!("{:?}", message.message_id),
        other => panic!("应当是 agent message，实际 {other:?}"),
    };
    assert!(text.contains("early"), "暂存的 update 必须按到达顺序投递：{text}");
}

#[tokio::test]
async fn updates_route_by_session_and_cancel_is_per_session() {
    let recording: Recording = Arc::new(Mutex::new(Recorded::default()));
    let store = in_memory_store_recording(Arc::clone(&recording));
    let connected = store.connection_for(&request()).await.expect("连接成功");
    let first = connected.open_session(session_request()).await.expect("开会话");
    let second = connected.open_session(session_request()).await.expect("开会话");
    let first_id = first.handle.session_id.clone();
    let second_id = second.handle.session_id.clone();
    assert_ne!(first_id, second_id);
    assert_eq!(connected.session_ids().len(), 2);

    let SessionDriver::V2(first_driver) = first.handle.driver().clone() else {
        panic!("应当是 v2 驱动")
    };
    let SessionDriver::V2(second_driver) = second.handle.driver().clone() else {
        panic!("应当是 v2 驱动")
    };
    first_driver.send_prompt("a").block_task().await.expect("prompt");
    second_driver.send_prompt("b").block_task().await.expect("prompt");

    // 每个会话只收到自己的 update。
    let mut first_updates = first.events.updates.lock().await;
    let mut second_updates = second.events.updates.lock().await;
    let mut first_seen = Vec::new();
    let mut second_seen = Vec::new();
    for _ in 0..3 {
        let update = first_updates.recv().await.expect("自有 update");
        first_seen.push(update.session_id());
    }
    for _ in 0..3 {
        let update = second_updates.recv().await.expect("自有 update");
        second_seen.push(update.session_id());
    }
    assert!(first_seen.iter().all(|id| *id == first_id));
    assert!(second_seen.iter().all(|id| *id == second_id));

    // cancel 只作用于自己：驱动自带 session id，不会碰到别的会话。
    first_driver.cancel_active_work();
    drop(first_updates);
    drop(second_updates);
    let mut cancels = Vec::new();
    for _ in 0..100 {
        if !recorded(&recording).cancels.is_empty() {
            cancels = recorded(&recording).cancels.clone();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(cancels, vec![first_id.clone()], "cancel 只能发给自己的会话");
    assert_eq!(connected.session_ids().len(), 2);
}

#[tokio::test]
async fn unregistered_session_update_is_rejected_and_closed() {
    let recording: Recording = Arc::new(Mutex::new(Recorded::default()));
    let store = AgentConnectionStore::with_connector(Arc::new({
        let recording = Arc::clone(&recording);
        move |request| {
            let channel = fake_v2_recording(Arc::clone(&recording));
            Box::pin(async move {
                let mut channel = Some(channel);
                ConnectedAgent::connect(request, || {
                    channel.take().ok_or_else(|| "只连一次".to_owned())
                })
                .await
            })
        }
    }));
    let connected = store.connection_for(&request()).await.expect("连接成功");
    let session = connected.open_session(session_request()).await.expect("开会话");
    let session_id = session.handle.session_id.clone();

    // 用 agent 侧连接注入一条「未知会话」的 update：不能投给任何已有会话。
    let connection = recorded(&recording).connection.clone().expect("initialize 后拿到连接");
    connection
        .send_notification(v2::UpdateSessionNotification::new(
            "ghost",
            v2::SessionUpdate::AgentMessage(v2::AgentMessage::new("ghost-message")),
        ))
        .expect("注入 update");

    let mut closed = false;
    for _ in 0..100 {
        if recorded(&recording).closed.iter().any(|id| id == "ghost") {
            closed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(closed, "未注册会话应当被关掉");
    assert!(!connected.session_ids().contains(&"ghost".to_owned()));
    // 已注册会话没被污染：收到的只有自己那条响应前 update。
    let mut updates = session.events.updates.lock().await;
    assert_eq!(updates.recv().await.expect("自有 update").session_id(), session_id);
    assert!(updates.try_recv().is_err(), "未知会话的 update 不能投给已有会话");
}

#[tokio::test]
async fn v1_connection_serves_multiple_sessions() {
    let (client, recording) = fake_v1();
    let connected = ConnectedAgent::connect_v1(request(), client).await.expect("v1 连接");
    let first = connected.open_session(session_request()).await.expect("开会话");
    let second = connected.open_session(session_request()).await.expect("开会话");
    let first_id = first.handle.session_id.clone();
    let second_id = second.handle.session_id.clone();
    assert_ne!(first_id, second_id);

    for session in [&first, &second] {
        let SessionDriver::V1 { connection, session_id } = session.handle.driver().clone() else {
            panic!("应当是 v1 驱动")
        };
        connection
            .send_request(v1::PromptRequest::new(
                session_id,
                vec![v1::ContentBlock::Text(v1::TextContent::new("hi"))],
            ))
            .block_task()
            .await
            .expect("prompt");
    }
    let mut first_updates = first.events.updates.lock().await;
    let mut second_updates = second.events.updates.lock().await;
    assert_eq!(first_updates.recv().await.expect("自有 update").session_id(), first_id);
    assert_eq!(second_updates.recv().await.expect("自有 update").session_id(), second_id);
    assert_eq!(recorded(&recording).prompts.len(), 2);
}

/// 线程记着的模型必须**先生效再发布**：否则界面会先闪一版 agent 默认模型，
/// 看起来就像「发完消息后模型突然变成另一个」。
#[tokio::test]
async fn wanted_model_is_applied_before_the_options_are_published() {
    let recording: Recording = Arc::new(Mutex::new(Recorded::default()));
    let store = in_memory_store_from(fake_v2_with_model, Arc::clone(&recording));
    let connected = store.connection_for(&request()).await.expect("连接成功");
    let session = connected.open_session(session_request()).await.expect("开会话");

    let (options_tx, mut options_rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(crate::session_loop::run_session(
        session,
        Arc::new(Mutex::new(acp_types::AcpThread::new())),
        crate::session_loop::SessionCallbacks {
            on_entry: Box::new(|_, _| {}),
            on_subagent: None,
            on_config_options: Some(Arc::new(move |options| {
                let _ = options_tx.send(options);
            })),
        },
        Some(acp_types::ModelSelection::new("fake", "b")),
    ));

    let published = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        options_rx.recv(),
    )
    .await
    .expect("建立会话后必须发布 options")
    .expect("回调通道还活着");
    assert_eq!(
        model_current(&published).as_deref(),
        Some("b"),
        "第一版就必须是线程记着的模型，不能先发 agent 默认值"
    );
    assert!(options_rx.try_recv().is_err(), "只应发布应用后的那一版");
    task.abort();
}

/// 用户切模型后必须把 agent 确认的 options 推给界面：`session/set_config_option`
/// 的响应里就带当前值，丢掉它界面会一直停在旧模型。
#[tokio::test]
async fn config_choice_publishes_the_agents_confirmed_options() {
    let recording: Recording = Arc::new(Mutex::new(Recorded::default()));
    let store = in_memory_store_from(fake_v2_with_model, Arc::clone(&recording));
    let connected = store.connection_for(&request()).await.expect("连接成功");
    let session = connected.open_session(session_request()).await.expect("开会话");
    let config_tx = session.handle.config_tx.clone();

    let (options_tx, mut options_rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(crate::session_loop::run_session(
        session,
        Arc::new(Mutex::new(acp_types::AcpThread::new())),
        crate::session_loop::SessionCallbacks {
            on_entry: Box::new(|_, _| {}),
            on_subagent: None,
            on_config_options: Some(Arc::new(move |options| {
                let _ = options_tx.send(options);
            })),
        },
        None,
    ));

    let initial = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        options_rx.recv(),
    )
    .await
    .expect("建立会话后必须发布 options")
    .expect("回调通道还活着");
    assert_eq!(model_current(&initial).as_deref(), Some("a"), "没有选择时用 agent 默认值");

    config_tx
        .send(acp_types::ConfigOptionChoice {
            config_id: "model".to_owned(),
            value: acp_types::ConfigOptionValueChoice::Id { value: "b".to_owned() },
        })
        .expect("发送模型选择");

    let confirmed = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        options_rx.recv(),
    )
    .await
    .expect("应用选择后必须推送确认后的 options")
    .expect("回调通道还活着");
    assert_eq!(
        model_current(&confirmed).as_deref(),
        Some("b"),
        "必须推送 agent 确认后的当前值"
    );
    task.abort();
}
