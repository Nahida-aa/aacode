//! agent 的配置与发现类型：provider 实例、启动描述、来源/状态。
//!
//! 线程与模型是独立领域（见 `thread` / `model`），不放在这里。

use crate::discovery::DiscoveredSession;

/// agent 的来源，只有两种：
/// - `registry`：ACP Registry 里登记的 agent（含 PATH 自动发现的本地安装）；
/// - `custom`：用户自己写的、不在 Registry 里的 ACP。
/// 对齐 t3code 的 `source`（那边的无品牌自定义端点是另一回事）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSource {
    #[default]
    Custom,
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

/// `settings.jsonc` 的 `agent_provider_instances` 段里的一条设置：
/// server 侧的唯一来源。
///
/// 名字带 `Settings`：它是用户配置的持久化表示，与运行态解析出来的
/// [`AgentProvider`] 区分开。
///
/// 只放用户显式配置的实例；PATH 探测 / 默认值只是运行态兜底，不落盘。
/// 启动规格（`command` / `args` / `env`）只在这里出现，不下发客户端。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentProviderInstanceSettings {
    /// 唯一标识（会话与协议里都记它）：registry agent 用 registry id，
    /// 自定义 ACP 由用户指定——角色对应 t3code 的 `instanceId`。
    pub agent_id: String,
    /// 展示名（缺省时用 agent_id）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// `false` = 保留配置但不启动、不上报（方便临时停用）。
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default)]
    pub source: AgentSource,
    /// 启动命令：custom 必填；registry 条目填了就走本机可执行文件（如 PATH 自动发现）。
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

impl Default for AgentProviderInstanceSettings {
    fn default() -> Self {
        Self {
            agent_id: String::new(),
            label: None,
            enabled: true,
            source: AgentSource::Custom,
            command: String::new(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            distribution: DistributionPreference::Auto,
        }
    }
}

impl AgentProviderInstanceSettings {
    /// 用户自定义 ACP：一个标识 + 一条命令。
    pub fn custom(
        agent_id: impl Into<String>,
        command: impl Into<String>,
        args: Vec<String>,
    ) -> Self {
        Self {
            agent_id: agent_id.into(),
            command: command.into(),
            args,
            ..Self::default()
        }
    }
}

/// 一个可启动 agent 的展示投影（下发给客户端）。
///
/// `agent_id` 是唯一标识：registry agent 是 registry 里的 id，自定义 ACP 是
/// 用户指定的 id（角色对应 t3code 的 `instanceId`）。
/// 启动规格（command / args / env）只留在 server 内部，见 [`ResolvedAgent`]。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentProvider {
    /// 唯一标识：会话、设置和协议里都记它。
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default)]
    pub source: AgentSource,
    #[serde(default)]
    pub status: AgentStatus,
    /// `status` 不是 ready 时的原因，直接展示给用户。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_detail: Option<String>,
    /// 是否由 server 从 PATH 自动探测得到（不是用户配置，不会写回设置）。
    #[serde(default)]
    pub discovered: bool,
}

impl AgentProvider {
    /// 用户自定义 ACP（状态默认 ready）。
    pub fn custom(agent_id: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            label: None,
            source: AgentSource::Custom,
            status: AgentStatus::Ready,
            status_detail: None,
            discovered: false,
        }
    }
}

/// 解析后的 agent：展示投影 + 启动规格。
///
/// 只在 server 进程内使用（解析命令、起进程），不序列化给客户端——
/// 客户端只拿到 [`AgentProvider`]。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAgent {
    pub provider: AgentProvider,
    /// 实际启动命令（registry agent 解析后是 npx / uvx 或覆盖的可执行文件）。
    pub command: String,
    pub args: Vec<String>,
    pub env: std::collections::BTreeMap<String, String>,
}

/// 某 agent 的一个已有会话。agent 名字一起带给客户端，选择时才知道连哪个。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiscoveredAgentSession {
    pub agent: String,
    #[serde(flatten)]
    pub session: DiscoveredSession,
}
