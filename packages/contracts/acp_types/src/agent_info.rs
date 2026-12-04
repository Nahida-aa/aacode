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
/// [`AgentDescriptor`] 区分开。
///
/// 只放用户显式配置的实例；PATH 探测 / 默认值只是运行态兜底，不落盘。
/// 兼容旧写法（只有 `id` / `command` / `args`）：字段缺省时按 `custom` 处理。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentProviderInstanceSettings {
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
    /// 对应的 ACP Registry agent id：registry 来源（含 PATH 自动发现的条目）必填；
    /// 用户自定义 custom 条目为空。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_id: String,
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
            id: String::new(),
            label: None,
            enabled: true,
            source: AgentSource::Custom,
            agent_id: String::new(),
            command: String::new(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            distribution: DistributionPreference::Auto,
        }
    }
}

impl AgentProviderInstanceSettings {
    /// 用户自定义 ACP：一条命令 + 参数。
    pub fn custom(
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
    /// 对应的 ACP Registry agent id（用于品牌图标与元数据）。
    /// 空 = 不在 registry 里的用户自定义 ACP；非空 = registry agent
    /// （含 PATH 自动发现、用本地可执行文件启动的条目）。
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
    /// 用户自定义 ACP（状态默认 ready）。
    pub fn custom(
        name: impl Into<String>,
        command: impl Into<String>,
        args: Vec<String>,
    ) -> Self {
        Self {
            name: name.into(),
            command: command.into(),
            args,
            label: None,
            source: AgentSource::Custom,
            agent_id: String::new(),
            env: std::collections::BTreeMap::new(),
            status: AgentStatus::Ready,
            status_detail: None,
            discovered: false,
        }
    }
}

/// 某 agent 的一个已有会话。agent 名字一起带给客户端，选择时才知道连哪个。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiscoveredAgentSession {
    pub agent: String,
    #[serde(flatten)]
    pub session: DiscoveredSession,
}
