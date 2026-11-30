//! 多 agent 的共享领域类型：协议层直接复用，不给每个 agent 写分支。

use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v2::ConnectionTo as V2ConnectionTo;
use agent_client_protocol::{Client, schema};

use crate::discovery::DiscoveredSession;
use crate::session::{SessionError, is_v1_only};
use crate::spawn::{AcpAgentSpec, SpawnedAgent};

/// agent 的来源：`local` = 本机命令（未在 ACP Registry 登记），
/// `registry` = ACP Registry 里登记的 agent。对齐 t3code 的 `source`。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSource {
    #[default]
    Local,
    Registry,
}

/// agent 当前能不能用。对齐 t3code `inspect()` 的状态机，收敛成启动前可判定的几种。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    #[default]
    Ready,
    /// 找不到可执行文件，或 registry 里没有这个 agent_id。
    NotFound,
    /// 分发方式需要的启动器（npx / uvx）不在 PATH 里。
    MissingRunner,
    /// 配置不完整，或当前平台无法按该分发方式启动。
    Unprepared,
}

/// registry agent 的分发方式偏好（对齐 t3code 的 `distribution`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DistributionPreference {
    /// 优先 npx，其次 uvx。
    #[default]
    Auto,
    Binary,
    Npx,
    Uvx,
}

/// `settings.jsonc` 的 `agent_provider_instances` 段里的一条 agent provider 实例：
/// server 侧的唯一来源。
///
/// 只放用户显式配置的实例；PATH 探测 / 默认值只是运行态兜底，不落盘。
/// 兼容旧写法（只有 `id` / `command` / `args`）：字段缺省时按 `local` 处理。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentProviderInstance {
    /// 稳定标识（会话与协议里都记它）。
    pub id: String,
    /// 展示名（缺省时用 id）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// `false` = 保留配置但不启动、不上报（方便临时停用）。
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default)]
    pub source: AgentSource,
    /// registry 的 agent id（`source` 为 registry 时必填）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    /// local 的启动命令；registry 时作为可执行文件覆盖（保留 registry 的 args / env）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub distribution: DistributionPreference,
}

fn enabled_by_default() -> bool {
    true
}

impl Default for AgentProviderInstance {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: None,
            enabled: true,
            source: AgentSource::Local,
            agent_id: String::new(),
            command: String::new(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            distribution: DistributionPreference::Auto,
        }
    }
}

impl AgentProviderInstance {
    /// 未注册的 ACP：一条命令 + 参数。
    pub fn local(
        id: impl Into<String>,
        command: impl Into<String>,
        args: Vec<String>,
    ) -> Self {
        Self {
            id: id.into(),
            command: command.into(),
            args,
            ..Self::default()
        }
    }
}

/// server 解析出的一个可启动 agent。`name` 来自实例的 `id`，是给用户选的稳定标识。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentDescriptor {
    pub name: String,
    /// 实际启动命令（registry agent 解析后是 npx / uvx 或覆盖的可执行文件）。
    pub command: String,
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub source: AgentSource,
    /// registry agent id；local 为空。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub status: AgentStatus,
    /// `status` 不是 ready 时的原因，直接展示给用户。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_detail: Option<String>,
    /// 是否由 server 从 PATH 自动探测得到（不是用户配置，不会写回设置）。
    #[serde(default)]
    pub discovered: bool,
}

impl AgentDescriptor {
    /// 未注册的 ACP（状态默认 ready）。
    pub fn local(
        name: impl Into<String>,
        command: impl Into<String>,
        args: Vec<String>,
    ) -> Self {
        Self {
            name: name.into(),
            command: command.into(),
            args,
            label: None,
            source: AgentSource::Local,
            agent_id: String::new(),
            env: std::collections::BTreeMap::new(),
            status: AgentStatus::Ready,
            status_detail: None,
            discovered: false,
        }
    }

    pub fn spec(&self) -> AcpAgentSpec {
        let mut spec = AcpAgentSpec::from_command(&self.command);
        spec.args = self.args.clone();
        spec.env = self.env.clone();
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

/// agent 声明的能力摘要。只透传 initialize 的声明，不推断、不伪造。
///
/// v1/v2 字段名对齐 ACP schema：v1 的 `loadSession` 是顶层 bool，
/// `list/delete/fork/resume/close` 是 `sessionCapabilities` 子字段；
/// v2 的 `session` 整体存在即表示 baseline（含 list/resume/close），`delete` 是子能力。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentCapabilitiesSummary {
    pub protocol: String,
    pub load: bool,
    pub list: bool,
    pub resume: bool,
    pub close: bool,
    pub delete: bool,
    pub fork: bool,
}

impl Default for AgentCapabilitiesSummary {
    fn default() -> Self {
        Self {
            protocol: String::new(),
            load: false,
            list: false,
            resume: false,
            close: false,
            delete: false,
            fork: false,
        }
    }
}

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
