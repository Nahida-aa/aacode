//! 会话循环：一条线程一个会话 task，连续处理多个 prompt。
//!
//! 连接（agent 进程）与路由在 `connection.rs`：这里只跑「一个会话」，
//! 不再有「连接级 input_rx」——input / cancel / config 全是会话自己的。
//! 与 `session.rs` 的 one-shot 不同，这里不每轮重启进程，模型上下文才连续。

use std::sync::{Arc, Mutex};

use agent_client_protocol::v1::{ConnectionTo as V1Connection, schema as v1};
use agent_client_protocol::v2::{ActiveSession, schema as v2};
use agent_client_protocol::Agent;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::Mutex as AsyncMutex;

use acp_types::{
    AcpThread, ConfigOption, ConfigOptionChoice, ConfigOptionKind, ConfigOptionValueChoice,
    ThreadEntry, config_options_from_v2,
};

use crate::connection::{
    Input, PromptMode, Protocol, Session, SessionDriver, SessionEvents, SessionHandle,
    SessionUpdate,
};
use crate::session::SessionError;
use crate::session_v1::apply_v1;

/// 从一个会话通道取一条消息：`Arc<Mutex<Receiver>>` 在 select 里必须先拿成 owned 值。
async fn recv<T>(receiver: &Arc<AsyncMutex<UnboundedReceiver<T>>>) -> Option<T> {
    receiver.lock().await.recv().await
}

/// 把用户输入记进线程实体：agent 只在重放历史时回放用户消息，实时回合不回显；
/// 不记的话别的客户端打开线程会缺用户发言。
///
/// 不回传给 `on_entry`：各客户端都在本地回显用户输入，再广播一条会重复。
fn record_user_text(thread: &Arc<Mutex<AcpThread>>, text: &str) {
    thread.lock().expect("thread 锁被污染").push_user_text(text.to_owned());
}

/// 把一次 config 选择应用到 v2 会话（`session/set_config_option`）。
///
/// 返回 agent 确认后的完整 options：协议规定响应里就带当前值，**必须**把它推给
/// 客户端。否则界面会停在 `session/new` 报的默认值上（用户选的模型其实已经生效），
/// 表现就是「发完消息后模型突然变成另一个」。
async fn apply_config_choice(
    driver: &ActiveSession<Agent>,
    choice: ConfigOptionChoice,
) -> Option<Vec<ConfigOption>> {
    let value = match choice.value {
        ConfigOptionValueChoice::Id { value } =>
            v2::SessionConfigOptionValue::id(v2::SessionConfigValueId::new(value)),
        ConfigOptionValueChoice::Boolean { value } =>
            v2::SessionConfigOptionValue::boolean(value),
    };
    // 客户端已校验模型属于当前 agent；agent 可能不支持该 config，失败就不推。
    let response = driver
        .set_config_option(v2::SessionConfigId::new(choice.config_id), value)
        .block_task()
        .await
        .ok()?;
    Some(config_options_from_v2(&response.config_options))
}

/// 把一版 options 推给界面。回调不跨 await 持有（`SessionCallbacks` 不是 `Sync`）。
fn publish_options(callbacks: &SessionCallbacks, options: &[ConfigOption]) {
    if let Some(callback) = &callbacks.on_config_options {
        callback(options.to_vec());
    }
}

/// 把「用户想用的模型值」翻译成一次 config 选择。
///
/// 模型只是 `category: "model"` 的 select option，config id 只有 agent 的 options
/// 里有；值不在可选列表里、或已经是当前值时不发（避免多余往返）。
fn model_choice(options: &[ConfigOption], wanted: &str) -> Option<ConfigOptionChoice> {
    let option = options.iter().find(|option| option.category == "model")?;
    let ConfigOptionKind::Select { current_value, options: choices } = &option.kind else {
        return None;
    };
    if current_value.as_deref() == Some(wanted) {
        return None;
    }
    if !choices.iter().any(|choice| choice.value == wanted) {
        return None;
    }
    Some(ConfigOptionChoice {
        config_id: option.config_id.clone(),
        value: ConfigOptionValueChoice::Id { value: wanted.to_owned() },
    })
}

/// 一条线程的会话回调。条目回调串行调用（同一 task 内），无需互斥。
pub struct SessionCallbacks {
    pub on_entry: Box<dyn FnMut(u64, ThreadEntry) + Send>,
    /// 子会话（v2 `SubagentUpdate`）流量：投给父线程，不建子线程。
    pub on_subagent: Option<Arc<dyn Fn(v2::UpdateSessionNotification) + Send + Sync>>,
    pub on_config_options: Option<Arc<dyn Fn(Vec<ConfigOption>) + Send + Sync>>,
}

/// 跑一个会话，直到输入结束或连接断开。
///
/// `wanted_model` 是线程记着的模型值（用户建线程 / 上次切模型时选的）。会话建立后
/// 先把它应用成 config option，再发布 options——界面因此不会先闪一版 agent 默认模型。
pub async fn run_session(
    session: Session,
    thread: Arc<Mutex<AcpThread>>,
    mut callbacks: SessionCallbacks,
    wanted_model: Option<String>,
) -> Result<(), SessionError> {
    let Session { handle, events } = session;
    match handle.protocol() {
        Protocol::V1 => {
            // v1 没有 config options；回调照旧给一版空列表，调用方不必区分协议。
            if let Some(callback) = &callbacks.on_config_options {
                callback(Vec::new());
            }
            run_v1_session(handle, events, thread, callbacks).await
        }
        Protocol::V2 =>
            run_v2_session(handle, events, thread, &mut callbacks, wanted_model).await,
    }
}

/// v2：回合结束靠 `StateUpdate::Idle`，prompt 请求只回 acceptance。
async fn run_v2_session(
    handle: SessionHandle,
    events: SessionEvents,
    thread: Arc<Mutex<AcpThread>>,
    callbacks: &mut SessionCallbacks,
    wanted_model: Option<String>,
) -> Result<(), SessionError> {
    let driver = match handle.driver() {
        SessionDriver::V2(session) => session.clone(),
        SessionDriver::V1 { .. } => {
            return Err(SessionError::Protocol("会话不是 ACP v2".to_owned()));
        }
    };
    // 第一版 options：agent 在 session/new 报的默认值；线程有模型选择就立刻应用，
    // 只发布应用后的那一版（否则界面会先闪默认模型再跳回用户选的）。
    let mut options = events.config_options;
    if let Some(wanted) = wanted_model
        && let Some(choice) = model_choice(&options, &wanted)
        && let Some(confirmed) = apply_config_choice(&driver, choice).await
    {
        options = confirmed;
    }
    publish_options(callbacks, &options);
    let own_session_id = handle.session_id.clone();
    // 连接断开时退出：连接对象可能还被连接表强持有，通道不会自己关掉。
    let agent = handle.agent().clone();
    let closed = agent.wait_closed();
    tokio::pin!(closed);
    let mut follow_ups: Vec<String> = Vec::new();
    // 只有「本回合已经动过」之后的 idle 才算回合终态（启动期的 idle 不算）。
    let mut active = false;
    let mut idle_seen = true;

    loop {
        // 空闲时优先发排队的 follow-up
        if idle_seen && !follow_ups.is_empty() {
            let text = follow_ups.remove(0);
            record_user_text(&thread, &text);
            driver.send_prompt(&text).block_task().await.map_err(SessionError::from)?;
            idle_seen = false;
            continue;
        }
        tokio::select! {
            _ = &mut closed => break,
            update = recv(&events.updates) => {
                let Some(update) = update else { break };
                let SessionUpdate::V2(notification) = update else { continue };
                // 子会话的流量走父线程的 subagent 通道，不算本会话条目。
                if notification.session_id.to_string() != own_session_id {
                    if let Some(callback) = &callbacks.on_subagent {
                        callback(notification);
                    }
                    continue;
                }
                let update = notification.update;
                if let v2::SessionUpdate::ConfigOptionUpdate(config_update) = &update {
                    options = config_options_from_v2(&config_update.config_options);
                    publish_options(callbacks, &options);
                    continue;
                }
                let is_idle = matches!(
                    update,
                    v2::SessionUpdate::StateUpdate(v2::StateUpdate::Idle(_))
                );
                let is_state = matches!(update, v2::SessionUpdate::StateUpdate(_));
                if is_idle && !active {
                    continue;
                }
                if is_state && !is_idle {
                    active = true;
                }
                let mut thread = thread.lock().expect("thread 锁被污染");
                let changed = thread.apply_with_changes(update.clone());
                // 回调在投影锁内调用：序号分配与入队必须原子，否则并发发布会让客户端看到倒序。
                for (sequence, entry) in changed {
                    (callbacks.on_entry)(sequence, entry);
                }
                drop(thread);
                if is_idle {
                    idle_seen = true;
                }
            }
            input = recv(&events.input) => {
                let Some(input) = input else { break };
                match input {
                    Input::Stop => break,
                    Input::Prompt { text, mode, model } => {
                        // 草稿模型随本条输入提交：先改 config option，再发 prompt，
                        // 保证这一回合就用新模型（两条通道各自 select，不能分开送）。
                        if let Some(wanted) = model
                            && let Some(choice) = model_choice(&options, &wanted)
                            && let Some(confirmed) = apply_config_choice(&driver, choice).await
                        {
                            options = confirmed;
                            publish_options(callbacks, &options);
                        }
                        // v2 的 session/prompt 在回合运行时也可发送，agent 会 hold 并在
                        // 下一次模型调用前插入（steering）；idle 由更新流统一处理。
                        record_user_text(&thread, &text);
                        driver.send_prompt(&text).block_task().await.map_err(SessionError::from)?;
                        idle_seen = false;
                        // follow-up 是排队等 idle 之后才走到这里的，发送方式没有区别。
                        let _ = mode;
                    }
                }
            }
            cancel = recv(&events.cancel) => {
                if cancel.is_none() { break }
                // 只影响本会话：`ActiveSession` 自带宽窄，不会碰到别的会话。
                let _ = driver.cancel_active_work();
                idle_seen = true;
            }
            choice = recv(&events.config) => {
                let Some(choice) = choice else { break };
                if let Some(confirmed) = apply_config_choice(&driver, choice).await {
                    options = confirmed;
                    publish_options(callbacks, &options);
                }
            }
        }
    }
    Ok(())
}

/// v1：回合结束靠 prompt 响应（stop_reason），cancel 是 `session/cancel` 通知。
async fn run_v1_session(
    handle: SessionHandle,
    events: SessionEvents,
    thread: Arc<Mutex<AcpThread>>,
    mut callbacks: SessionCallbacks,
) -> Result<(), SessionError> {
    let (connection, session_id) = match handle.driver() {
        SessionDriver::V1 { connection, session_id } => (connection.clone(), session_id.clone()),
        SessionDriver::V2(_) => {
            return Err(SessionError::Protocol("会话不是 ACP v1".to_owned()));
        }
    };
    let mut follow_ups: Vec<String> = Vec::new();
    // 连接断开时退出（同 v2）。
    let agent = handle.agent().clone();
    let closed = agent.wait_closed();
    tokio::pin!(closed);
    let mut turns: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();

    loop {
        // 空闲且有排队的 follow-up：发出去
        if turns.is_empty() && !follow_ups.is_empty() {
            let text = follow_ups.remove(0);
            spawn_v1_prompt(&mut turns, &connection, &session_id, text, &events.cancel);
        }
        tokio::select! {
            _ = &mut closed => break,
            joined = turns.join_next(), if !turns.is_empty() => {
                if let Some(Err(error)) = joined {
                    tracing::error!("prompt task 错误: {error}");
                }
            }
            update = recv(&events.updates) => {
                let Some(update) = update else { break };
                let SessionUpdate::V1(notification) = update else { continue };
                let mut thread = thread.lock().expect("thread 锁被污染");
                let changed = apply_v1(&mut thread, notification.update);
                // 回调在投影锁内调用：序号分配与入队必须原子，否则并发发布会让客户端看到倒序。
                for (sequence, entry) in changed {
                    (callbacks.on_entry)(sequence, entry);
                }
            }
            input = recv(&events.input) => {
                let Some(input) = input else { break };
                match input {
                    Input::Stop => break,
                    Input::Prompt { text, mode, model: _ } => {
                        record_user_text(&thread, &text);
                        match mode {
                            // steer：立即发，agent 会 hold 并插入当前回合
                            PromptMode::Steer =>
                                spawn_v1_prompt(&mut turns, &connection, &session_id, text, &events.cancel),
                            PromptMode::FollowUp => {
                                if turns.is_empty() {
                                    spawn_v1_prompt(&mut turns, &connection, &session_id, text, &events.cancel);
                                } else {
                                    follow_ups.push(text);
                                }
                            }
                        }
                    }
                }
            }
            // v1 没有 config options；通道仍在（调用方可能建了），收到就忽略。
            choice = recv(&events.config) => {
                if choice.is_none() { break }
            }
        }
    }
    turns.abort_all();
    Ok(())
}

/// 发一个 v1 prompt，在后台等 response。cancel 只作用于本会话的这一回合。
fn spawn_v1_prompt(
    turns: &mut tokio::task::JoinSet<()>,
    connection: &V1Connection<agent_client_protocol::Agent>,
    session_id: &v1::SessionId,
    text: String,
    cancel_rx: &Arc<AsyncMutex<UnboundedReceiver<()>>>,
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
            Ok(response) => tracing::debug!("[idle: {:?}]", response.stop_reason),
            Err(error) => tracing::error!("prompt 错误: {error}"),
        }
    });
}
