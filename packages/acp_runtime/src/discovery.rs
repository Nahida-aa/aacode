//! 发现 agent 设备上已有的会话（ACP `session/list`）。
//!
//! 只查询元信息，不启动回合、不读会话内容。会话内容始终归 agent 所有。
//! 对齐 Zed：分页拉全部、cwd + additional_directories 一起保存、不按 cwd 过滤。

use agent_client_protocol::v1::schema as acp_v1;
use agent_client_protocol::v2::schema as acp_v2;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v2::ConnectionTo as V2ConnectionTo;
use agent_client_protocol::{Client, schema};

use acp_types::DiscoveredSession;

use crate::session::{SessionError, is_v1_only};
use crate::spawn::{AcpAgentSpec, SpawnedAgent};

/// 连上 agent，列出它的全部会话，然后断开。
///
/// 先试 v2；agent 只支持 v1 时重启走 v1。两者都不支持时返回明确错误——不伪造列表。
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
