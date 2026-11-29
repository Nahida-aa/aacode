//! 多 agent 的共享领域类型：协议层直接复用，不给每个 agent 写分支。

use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v2::ConnectionTo as V2ConnectionTo;
use agent_client_protocol::{Client, schema};

use crate::discovery::DiscoveredSession;
use crate::session::{SessionError, is_v1_only};
use crate::spawn::{AcpAgentSpec, SpawnedAgent};

/// server 配置的一个 agent。name 是给用户选的稳定标识。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentDescriptor {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
}

impl AgentDescriptor {
    pub fn spec(&self) -> AcpAgentSpec {
        let mut spec = AcpAgentSpec::from_command(&self.command);
        spec.args = self.args.clone();
        spec
    }
}

/// 某 agent 的一个已有会话。agent 名字一起带给客户端，选择时才知道连哪个。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiscoveredAgentSession {
    pub agent: String,
    #[serde(flatten)]
    pub session: DiscoveredSession,
}

/// 会话摘要：client 列会话/切换会话用的元信息。
/// 导入的会话 `archived = true`（对齐 Zed），与当前活跃会话分开呈现。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SessionSummary {
    pub session_id: String,
    /// 所属项目（命名后的工作目录）。
    pub project_id: Option<String>,
    /// agent 自己的 session id（ACP 的 id），fork / resume 时需要。
    pub agent_session_id: Option<String>,
    pub agent: String,
    pub cwd: String,
    pub title: Option<String>,
    /// agent 报告的最近活跃时间（RFC3339），用于 Zed 式相对时间显示。
    pub updated_at: Option<String>,
    pub archived: bool,
}

/// 一次导入选择：`agent` + 该 agent 上要导入的会话 id。
///
/// `session_ids` 为空 = 该 agent 的全部会话（Zed 的选择方式）。
/// 多个 selection 可以覆盖不同 agent 的任意多条会话。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ImportSelection {
    pub agent: String,
    pub session_ids: Vec<String>,
}

/// 导入结果。server 自动生成内部元数据并连接。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ImportedSession {
    pub agent: String,
    pub agent_session_id: String,
    pub session_id: String,
    pub cwd: String,
    pub title: Option<String>,
}

/// agent 声明的能力摘要。只透传，不推断、不伪造。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentCapabilitiesSummary {
    pub protocol: String,
    pub fork: bool,
}

/// 连上 agent 只做 initialize，读出它声明的能力后断开。
pub async fn probe_capabilities(spec: &AcpAgentSpec) -> Result<AgentCapabilitiesSummary, SessionError> {
    match probe_v2(spec).await {
        Ok(summary) => Ok(summary),
        Err(error) if is_v1_only(&error) => Ok(AgentCapabilitiesSummary {
            protocol: "v1".into(),
            fork: false,
        }),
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
            let fork = init.capabilities.session.as_ref()
                .and_then(|session| session.fork.as_ref())
                .is_some();
            Ok(AgentCapabilitiesSummary { protocol: "v2".into(), fork })
        })
        .await
        .map_err(SessionError::from)
}

/// 只为确认 v1 agent 能正常 initialize（能力全按不支持处理）。
#[allow(dead_code)]
async fn probe_v1(spec: &AcpAgentSpec) -> Result<(), SessionError> {
    use agent_client_protocol::v1::schema as acp_v1;

    let agent = SpawnedAgent::spawn(spec).map_err(|error| SessionError::Spawn(error.to_string()))?;
    Client
        .v1()
        .name("aacode-acp-client")
        .connect_with(agent.transport, async move |connection: ConnectionTo<agent_client_protocol::Agent>| {
            connection.send_request(acp_v1::InitializeRequest::new(
                schema::ProtocolVersion::V1,
            )).block_task().await?;
            Ok(())
        })
        .await
        .map_err(SessionError::from)
}
