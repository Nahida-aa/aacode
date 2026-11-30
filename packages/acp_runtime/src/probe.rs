//! 能力探测：连上 agent 只做 initialize，读出它声明的能力后断开。

use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v2::ConnectionTo as V2ConnectionTo;
use agent_client_protocol::{Client, schema};

use acp_types::AgentCapabilitiesSummary;

use crate::session::{SessionError, is_v1_only};
use crate::spawn::{AcpAgentSpec, SpawnedAgent};

/// 连上 agent 只做 initialize，读出它声明的能力后断开。
pub async fn probe_capabilities(spec: &AcpAgentSpec) -> Result<AgentCapabilitiesSummary, SessionError> {
    match probe_v2(spec).await {
        Ok(summary) => Ok(summary),
        Err(error) if is_v1_only(&error) => probe_v1(spec).await,
        Err(error) => Err(error),
    }
}

async fn probe_v2(spec: &AcpAgentSpec) -> Result<AgentCapabilitiesSummary, SessionError> {
    use agent_client_protocol::v2::schema as acp_v2;

    let agent = SpawnedAgent::spawn(spec).map_err(|error| SessionError::Spawn(error.to_string()))?;
    Client
        .v2()
        .name("aacode-acp-client")
        .connect_with(agent.transport, async move |connection: V2ConnectionTo<agent_client_protocol::Agent>| {
            let init = connection.send_request(acp_v2::InitializeRequest::new(
                schema::ProtocolVersion::V2,
                acp_v2::Implementation::new("aacode-acp-client", env!("CARGO_PKG_VERSION")),
            )).block_task().await?;
            let mut summary = AgentCapabilitiesSummary {
                protocol: "v2".into(),
                ..Default::default()
            };
            if let Some(session) = init.capabilities.session.as_ref() {
                // v2 baseline: session/new, list, resume, close, prompt, cancel, update.
                summary.list = true;
                summary.resume = true;
                summary.close = true;
                summary.delete = session.delete.is_some();
                summary.fork = session.fork.is_some();
            }
            Ok(summary)
        })
        .await
        .map_err(SessionError::from)
}

/// v1 agent：initialize 后读顶层 loadSession 与 sessionCapabilities 子能力。
async fn probe_v1(spec: &AcpAgentSpec) -> Result<AgentCapabilitiesSummary, SessionError> {
    use agent_client_protocol::v1::schema as acp_v1;

    let agent = SpawnedAgent::spawn(spec).map_err(|error| SessionError::Spawn(error.to_string()))?;
    Client
        .v1()
        .name("aacode-acp-client")
        .connect_with(agent.transport, async move |connection: ConnectionTo<agent_client_protocol::Agent>| {
            let init = connection.send_request(acp_v1::InitializeRequest::new(
                schema::ProtocolVersion::V1,
            )).block_task().await?;
            let mut summary = AgentCapabilitiesSummary {
                protocol: "v1".into(),
                ..Default::default()
            };
            summary.load = init.agent_capabilities.load_session;
            let session = &init.agent_capabilities.session_capabilities;
            summary.list = session.list.is_some();
            summary.delete = session.delete.is_some();
            summary.fork = session.fork.is_some();
            summary.resume = session.resume.is_some();
            summary.close = session.close.is_some();
            Ok(summary)
        })
        .await
        .map_err(SessionError::from)
}
