//! 长连接的会话循环：一个 agent 进程 + 一个 session，连续处理多个 prompt。
//!
//! 与 `session.rs` 的 one-shot 不同，这里不每轮重启进程，模型上下文才连续。

use std::path::Path;
use std::sync::{Arc, Mutex};

use agent_client_protocol::v1::schema as v1;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::{Client, Error};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::entries::ThreadEntry;
use crate::permission::{PermissionClient, PermissionDecision, PermissionPrompt};
use crate::session::SessionError;
use crate::session_v1::{apply_v1, text_content};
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
    input_rx: UnboundedReceiver<Input>,
    on_entry: F,
    cancel_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<()>>>,
    permission_client: Option<Arc<PermissionClient>>,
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
        .connect_with(agent.transport, async move |connection| {
            connection.send_request(v1::InitializeRequest::new(
                agent_client_protocol::schema::ProtocolVersion::V1,
            )).block_task().await?;
            let opened = connection.send_request(v1::NewSessionRequest::new(cwd.to_path_buf()))
                .block_task().await?;
            let session_id = opened.session_id;

            let mut input_rx = input_rx;
            loop {
                let Some(input) = input_rx.recv().await else { break };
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
