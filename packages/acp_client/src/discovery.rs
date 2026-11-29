//! 发现 agent 设备上已有的会话（ACP `session/list`）。
//!
//! 只查询元信息，不启动回合、不读会话内容。会话内容始终归 agent 所有。
//! 对齐 Zed：分页拉全部、cwd + additional_directories 一起保存、不按 cwd 过滤。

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
    /// 会话工作目录（Zed 把它作为 work_dirs 第一项）。
    pub cwd: String,
    pub additional_directories: Vec<String>,
    pub title: Option<String>,
    pub updated_at: Option<String>,
}

impl From<acp_v2::SessionInfo> for DiscoveredSession {
    fn from(info: acp_v2::SessionInfo) -> Self {
        Self {
            id: info.session_id.to_string(),
            cwd: info.cwd.into_inner().to_string_lossy().into_owned(),
            additional_directories: info.additional_directories.into_iter()
                .map(|path| path.into_inner().to_string_lossy().into_owned())
                .collect(),
            title: info.title,
            updated_at: info.updated_at,
        }
    }
}

impl From<acp_v1::SessionInfo> for DiscoveredSession {
    fn from(info: acp_v1::SessionInfo) -> Self {
        Self {
            id: info.session_id.to_string(),
            cwd: info.cwd.to_string_lossy().into_owned(),
            additional_directories: info.additional_directories.into_iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
            title: info.title.map(|title| title.to_string()),
            updated_at: info.updated_at,
        }
    }
}

/// 连上 agent，列出它的全部会话，然后断开。
///
/// 先试 v1；agent 只支持 v2 时重启走 v2。两者都不支持时返回明确错误——不伪造列表。
pub async fn list_agent_sessions(spec: &AcpAgentSpec) -> Result<Vec<DiscoveredSession>, SessionError> {
    // 先 v2：v2-only agent 对 v1 initialize 会报 "Unsupported protocol version"，
    // 与「v1-only agent 拒绝 v2」的报错形状不同，不能靠后者识别。
    match list_v2(spec).await {
        Ok(sessions) => Ok(sessions),
        Err(error) if is_v1_only(&error) => list_v1(spec).await,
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
            let mut sessions = Vec::new();
            let mut cursor: Option<String> = None;
            loop {
                // 不按 cwd 过滤：导入场景要看到 agent 上所有项目的会话（对齐 Zed）。
                let response = connection.send_request(acp_v1::ListSessionsRequest::new()
                    .cursor(cursor.clone()))
                    .block_task().await?;
                sessions.extend(response.sessions.into_iter().map(DiscoveredSession::from));
                match response.next_cursor {
                    Some(next) if Some(&next) != cursor.as_ref() => cursor = Some(next),
                    _ => break,
                }
            }
            Ok(sessions)
        })
        .await
        .map_err(SessionError::from)
}

async fn list_v2(spec: &AcpAgentSpec) -> Result<Vec<DiscoveredSession>, SessionError> {
    let agent = SpawnedAgent::spawn(spec).map_err(|error| SessionError::Spawn(error.to_string()))?;

    Client
        .v2()
        .name("aacode-acp-client")
        .connect_with(agent.transport, async move |connection: V2ConnectionTo<agent_client_protocol::Agent>| {
            connection.send_request(acp_v2::InitializeRequest::new(
                schema::ProtocolVersion::V2,
                acp_v2::Implementation::new("aacode-acp-client", env!("CARGO_PKG_VERSION")),
            )).block_task().await?;
            let mut sessions = Vec::new();
            let mut cursor: Option<acp_v2::SessionListCursor> = None;
            loop {
                let response = connection.send_request(acp_v2::ListSessionsRequest::new()
                    .cursor(cursor.clone()))
                    .block_task().await?;
                sessions.extend(response.sessions.into_iter().map(DiscoveredSession::from));
                match response.next_cursor {
                    Some(next) if cursor.as_ref() != Some(&next) => cursor = Some(next),
                    _ => break,
                }
            }
            Ok(sessions)
        })
        .await
        .map_err(SessionError::from)
}
