//! 一次 ACP 会话：spawn agent → initialize → session/new → prompt → 等 idle。

use std::path::Path;

use agent_client_protocol::schema::{MaybeUndefined, ProtocolVersion};
use agent_client_protocol::v2::{ConnectionTo, Responder, schema};
use agent_client_protocol::{Client, Error};

use crate::spawn::{AcpAgentSpec, SpawnedAgent};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use crate::entries::ThreadProjection;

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

/// 与一个 stdio ACP agent 跑一次 prompt，返回投影后的 thread entries。
///
/// `command` 是启动 agent 的命令行（如 `rig acp`）。权限请求自动拒绝——
/// 交互审批是阶段 2 的事。
pub async fn spawn_prompt(
    spec: &AcpAgentSpec,
    cwd: &Path,
    prompt: &str,
) -> Result<Vec<crate::entries::ThreadEntry>, SessionError> {
    let agent = SpawnedAgent::spawn(spec).map_err(|error| SessionError::Spawn(error.to_string()))?;
    let (update_tx, mut update_rx) = unbounded_channel();

    Client
        .v2()
        .name("aacode-acp-client")
        .on_receive_notification(
            async move |notification: schema::UpdateSessionNotification,
                        _connection: ConnectionTo<agent_client_protocol::Agent>| {
                update_tx
                    .send(notification)
                    .map_err(Error::into_internal_error)
            },
            agent_client_protocol::on_receive_notification!(),
        )
        .on_receive_request(
            async move |request: schema::RequestPermissionRequest,
                        responder: Responder<schema::RequestPermissionResponse>,
                        _connection: ConnectionTo<agent_client_protocol::Agent>| {
                responder.respond(reject_permission(&request))
            },
            agent_client_protocol::on_receive_request!(),
        )
        .connect_with(agent.transport, async move |connection| {
            let initialize = connection
                .send_request(schema::InitializeRequest::new(
                    ProtocolVersion::V2,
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
            let session = opened.session;

            session.send_prompt(prompt).block_task().await?;
            let entries = wait_until_idle(&mut update_rx, session.session_id()).await?;
            session.close().block_task().await?;
            Ok(entries)
        })
        .await
        .map_err(SessionError::from)
}

async fn wait_until_idle(
    updates: &mut UnboundedReceiver<schema::UpdateSessionNotification>,
    session_id: &schema::SessionId,
) -> Result<Vec<crate::entries::ThreadEntry>, Error> {
    let mut projection = ThreadProjection::new();
    let mut observed_active = false;
    loop {
        let notification = updates
            .recv()
            .await
            .ok_or_else(|| Error::internal_error().data("agent disconnected"))?;
        if &notification.session_id != session_id {
            continue;
        }
        match notification.update {
            schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(idle)) => {
                if observed_active {
                    projection.apply(schema::SessionUpdate::StateUpdate(
                        schema::StateUpdate::Idle(idle),
                    ));
                    return Ok(projection.entries().to_vec());
                }
            }
            schema::SessionUpdate::StateUpdate(_) => {
                observed_active = true;
                projection.apply(notification.update);
            }
            update if observed_active => projection.apply(update),
            _ => {}
        }
    }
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

// 让 MaybeUndefined 在签名里被用到，提示后续阶段要处理快照语义。
#[allow(dead_code)]
fn _uses_maybe_undefined(_: MaybeUndefined<Vec<schema::ContentBlock>>) {}

/// 便捷入口：从命令行字符串启动 agent。
pub async fn spawn_prompt_command(
    command: &str,
    cwd: &Path,
    prompt: &str,
) -> Result<Vec<crate::entries::ThreadEntry>, SessionError> {
    spawn_prompt(&AcpAgentSpec::from_command(command), cwd, prompt).await
}
