//! 发现 agent 设备上已有的会话（ACP `session/list`）。
//!
//! 只查询元信息，不启动回合、不读会话内容。会话内容始终归 agent 所有。

use std::path::Path;

use agent_client_protocol::v1::schema as acp_v1;
use agent_client_protocol::v2::schema as acp_v2;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v2::ConnectionTo as V2ConnectionTo;
use agent_client_protocol::{Client, schema};

use crate::spawn::{AcpAgentSpec, SpawnedAgent};
use crate::session::{SessionError, is_v1_only};

/// agent 上一个可连接的会话元信息。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiscoveredSession {
    pub id: String,
    pub cwd: String,
    pub title: Option<String>,
}

impl From<acp_v2::SessionInfo> for DiscoveredSession {
    fn from(info: acp_v2::SessionInfo) -> Self {
        Self {
            id: info.session_id.to_string(),
            cwd: info.cwd.into_inner().to_string_lossy().into_owned(),
            title: info.title,
        }
    }
}

impl From<acp_v1::SessionInfo> for DiscoveredSession {
    fn from(info: acp_v1::SessionInfo) -> Self {
        Self {
            id: info.session_id.to_string(),
            cwd: info.cwd.to_string_lossy().into_owned(),
            title: info.title.map(|title| title.to_string()),
        }
    }
}

/// 连上 agent，列出它的会话，然后断开。
///
/// 先试 v1；agent 只支持 v2 时重启走 v2。两者都不支持时返回明确错误——不伪造列表。
pub async fn list_agent_sessions(
    spec: &AcpAgentSpec,
    cwd: &Path,
) -> Result<Vec<DiscoveredSession>, SessionError> {
    match list_v1(spec).await {
        Ok(sessions) => Ok(sessions),
        Err(error) if is_v1_only(&error) => list_v2(spec, cwd).await,
        Err(error) => Err(error),
    }
}

async fn list_v1(spec: &AcpAgentSpec) -> Result<Vec<DiscoveredSession>, SessionError> {
    let agent = SpawnedAgent::spawn(spec).map_err(|error| SessionError::Spawn(error.to_string()))?;

    Client
        .v1()
        .name("aacode-acp-client")
        .connect_with(agent.transport, async move |connection: ConnectionTo<agent_client_protocol::Agent>| {
            connection.send_request(acp_v1::InitializeRequest::new(
                schema::ProtocolVersion::V1,
            )).block_task().await?;
            let response = connection.send_request(acp_v1::ListSessionsRequest::new())
                .block_task().await?;
            Ok(response.sessions.into_iter().map(DiscoveredSession::from).collect())
        })
        .await
        .map_err(SessionError::from)
}

async fn list_v2(spec: &AcpAgentSpec, cwd: &Path) -> Result<Vec<DiscoveredSession>, SessionError> {
    let agent = SpawnedAgent::spawn(spec).map_err(|error| SessionError::Spawn(error.to_string()))?;
    let cwd = cwd.to_path_buf();

    Client
        .v2()
        .name("aacode-acp-client")
        .connect_with(agent.transport, async move |connection: V2ConnectionTo<agent_client_protocol::Agent>| {
            connection.send_request(acp_v2::InitializeRequest::new(
                schema::ProtocolVersion::V2,
                acp_v2::Implementation::new("aacode-acp-client", env!("CARGO_PKG_VERSION")),
            )).block_task().await?;
            let response = connection.send_request(acp_v2::ListSessionsRequest::new()
                .cwd(acp_v2::AbsolutePath::new(cwd.to_string_lossy().into_owned())))
                .block_task().await?;
            Ok(response.sessions.into_iter().map(DiscoveredSession::from).collect())
        })
        .await
        .map_err(SessionError::from)
}
