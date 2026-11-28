//! ACP v1 会话路径。opencode 等稳定版 agent 用 v1；v2 是 draft。
//!
//! v1 的 prompt 请求完成时才带回 stop_reason，但 entry 仍然是实时通知的。

use std::path::Path;
use std::sync::{Arc, Mutex};

use agent_client_protocol::v1::schema as v1;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::{Client, Error};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::entries::{ThreadEntry, ThreadProjection};
use crate::permission::{
    PermissionClient, PermissionDecision, PermissionPrompt,
};
use crate::spawn::{AcpAgentSpec, SpawnedAgent};
use crate::session::{PromptOutcome, SessionError};

pub(crate) fn send_update(
    connection: &ConnectionTo<agent_client_protocol::Agent>,
    session_id: &v1::SessionId,
    update: v1::SessionUpdate,
) -> Result<(), Error> {
    connection.send_notification(v1::SessionNotification::new(session_id.clone(), update))
}

pub(crate) fn text_content(block: &v1::ContentBlock) -> String {
    match block {
        v1::ContentBlock::Text(text) => text.text.clone(),
        v1::ContentBlock::Image(_) => "[image]".into(),
        v1::ContentBlock::Audio(_) => "[audio]".into(),
        v1::ContentBlock::Resource(_) => "[resource]".into(),
        v1::ContentBlock::ResourceLink(link) => link.uri.clone(),
        _ => "[unsupported content]".into(),
    }
}

/// 把 v1 的 SessionUpdate 投影到统一的 ThreadEntry。
pub(crate) fn apply_v1(projection: &mut ThreadProjection, update: v1::SessionUpdate) -> Vec<ThreadEntry> {
    let mut entries = Vec::new();
    match update {
        v1::SessionUpdate::UserMessageChunk(chunk) => {
            entries.extend(projection.push_user_text(text_content(&chunk.content)));
        }
        v1::SessionUpdate::AgentMessageChunk(chunk) => {
            entries.extend(projection.push_agent_text(
                chunk.message_id.as_ref().map(|id| id.to_string()).unwrap_or_else(|| "v1-agent".into()),
                text_content(&chunk.content),
            ));
        }
        v1::SessionUpdate::ToolCall(call) => {
            entries.extend(projection.push_tool(
                call.tool_call_id.to_string(),
                call.title,
                crate::entries::ToolStatus::Pending,
            ));
        }
        v1::SessionUpdate::ToolCallUpdate(update) => {
            entries.extend(projection.push_tool(
                update.tool_call_id.to_string(),
                update.fields.title.clone().unwrap_or_default(),
                update.fields.status.map(|status| match status {
                    v1::ToolCallStatus::Pending => crate::entries::ToolStatus::Pending,
                    v1::ToolCallStatus::InProgress => crate::entries::ToolStatus::InProgress,
                    v1::ToolCallStatus::Completed => crate::entries::ToolStatus::Completed,
                    v1::ToolCallStatus::Failed => crate::entries::ToolStatus::Failed,
                    _ => crate::entries::ToolStatus::InProgress,
                }).unwrap_or(crate::entries::ToolStatus::InProgress),
            ));
        }
        _ => {}
    }
    entries
}

/// 用 v1 协议跑一次 prompt。API 形状与 v2 的 `run_prompt` 保持一致。
pub async fn run_prompt_v1<F>(
    spec: &AcpAgentSpec,
    cwd: &Path,
    prompt: &str,
    on_entry: F,
    cancel_rx: Arc<tokio::sync::Mutex<UnboundedReceiver<()>>>,
    permission_client: Option<Arc<PermissionClient>>,
) -> Result<PromptOutcome, SessionError>
where
    F: FnMut(ThreadEntry) + Send + 'static,
{
    let agent = SpawnedAgent::spawn(spec).map_err(|error| SessionError::Spawn(error.to_string()))?;
    let collected: Arc<Mutex<Vec<ThreadEntry>>> = Arc::new(Mutex::new(Vec::new()));
    let on_entry = Arc::new(Mutex::new(on_entry));

    let collected_for_handler = Arc::clone(&collected);
    let on_entry_for_handler = Arc::clone(&on_entry);
    let projection = Arc::new(Mutex::new(ThreadProjection::new()));

    Client
        .v1()
        .name("aacode-acp-client")
        .on_receive_notification(
            async move |notification: v1::SessionNotification,
                        _conn: ConnectionTo<agent_client_protocol::Agent>| {
                let mut proj = projection.lock().expect("projection 锁被污染");
                let changed = apply_v1(&mut proj, notification.update);
                drop(proj);
                for entry in changed {
                    if let Ok(mut list) = collected_for_handler.lock() {
                        list.push(entry.clone());
                    }
                    if let Ok(mut callback) = on_entry_for_handler.lock() {
                        callback(entry.clone());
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
                                            v1::SelectedPermissionOutcome::new(
                                                v1::PermissionOptionId::new(id),
                                            ),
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

            // v1 取消是 notification
            let conn_for_cancel = connection.clone();
            let sid_for_cancel = session_id.clone();
            let cancel_task = tokio::spawn(async move {
                while cancel_rx.lock().await.recv().await.is_some() {
                    let _ = conn_for_cancel.send_notification(v1::CancelNotification::new(sid_for_cancel.clone()));
                }
            });

            let response = connection.send_request(v1::PromptRequest::new(
                session_id,
                vec![v1::ContentBlock::Text(v1::TextContent::new(prompt))],
            )).block_task().await?;
            cancel_task.abort();

            let entries = collected.lock().expect("entry 锁被污染").clone();
            Ok(PromptOutcome {
                entries,
                stop_reason: Some(format!("{:?}", response.stop_reason)),
            })
        })
        .await
        .map_err(SessionError::from)
}
