//! client↔server 的 UI 同步协议。
//! 载荷直接复用 acp_types 领域类型；server / CLI / GUI 共用这一份。

use acp_types::{
    AgentCapabilitiesSummary, AgentDescriptor, AgentProviderInstance, ConfigOption,
    ConfigOptionValueChoice, DiscoveredAgentSession, ImportedSession, ImportSelection,
    SessionSummary, ElicitationDecision, ElicitationPrompt, PermissionDecision, PermissionPrompt,
    ThreadEntry,
};
use serde::{Deserialize, Serialize};

/// 项目所在 git 仓库的摘要（server 用 `aacode_worktree` 探测，随 `Project` 下发）。
///
/// 不落盘：分支和工作树随时会变，每次下发前由 server 重新探测。
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct RepositorySummary {
    /// 工作树根目录（server 所在设备上的绝对路径）。
    pub root: String,
    /// 默认分支：`origin/HEAD` 指向的分支；没有远端时回退当前分支。
    pub default_branch: String,
    /// 当前检出的分支（detached 时是 `HEAD`）。
    pub current_branch: String,
    /// 是否 `git worktree add` 出来的 linked worktree（主检出为 false）。
    /// 菜单里主检出的 worktree 名显示 `main`，linked worktree 显示目录名。
    #[serde(default)]
    pub is_linked_worktree: bool,
}

/// 项目 = 命名后的工作目录，server 端持有并持久化。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Project {
    pub id: String,
    pub path: String,
    pub title: String,
    pub created_at: String,
    /// 仓库摘要；不在 git 仓库内为 None（对应 Zed `repositories().is_empty()`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<RepositorySummary>,
}

/// 目录条目（供远程 GUI 选路径）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProjectEntry {
    pub name: String,
    pub path: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// 认证：配对码 + 客户端的工作目录（同设备时用它作默认 cwd；server 校验后才采纳）。
    Auth { code: String, cwd: Option<String> },
    /// 列出会话。
    SessionList,
    /// 列出 server 配置的 agent。
    AgentList,
    /// 运行时添加一个未注册的 ACP agent（command + args）。
    AgentAdd { command: String, args: Vec<String>, name: Option<String> },
    /// 全量替换 server 的 agent provider 实例
    /// （写回 settings.jsonc 的 `agent_provider_instances` 段并重新解析）。
    AgentProviderInstancesSet {
        instances: Vec<AgentProviderInstance>,
    },
    /// 查询某个 agent 声明的 ACP 能力。
    Capabilities { agent: String },
    /// 从已有会话分叉（agent 必须声明 fork 能力）。
    SessionFork { agent: String, parent_session_id: String },
    /// 查询一个或多个 agent 设备上的会话列表（names 为空 = 全部）。
    AgentListSessions { agents: Vec<String> },
    /// 批量导入：每个 selection 是「agent + 若干会话 id」；
    /// session_ids 为空 = 该 agent 的全部会话；selections 为空 = 所有 agent 的全部会话。
    SessionImport { selections: Vec<ImportSelection> },
    /// 用某个 agent 在某个项目（命名后的工作目录）新建会话。
    SessionNew { agent: String, project_id: String, model: Option<String> },
    /// 列出项目；after_sequence 表示客户端已有的版本号（断线续传用）。
    ProjectList { after_sequence: Option<u64> },
    /// 添加项目（path 在 server 所在设备上校验）。
    ProjectAdd { path: String, title: Option<String> },
    /// 改项目标题。
    ProjectUpdate { id: String, title: String },
    /// 删除项目（不删磁盘目录）。
    ProjectRemove { id: String },
    /// 在项目所在仓库新建 linked worktree，并登记成新项目。
    /// `name` 同时用作目录名与分支名；`base_branch` 为空表示基于 HEAD。
    WorktreeCreate {
        project_id: String,
        name: String,
        base_branch: String,
    },
    /// 浏览 server 所在设备的目录（远程 GUI 选路径用）。
    ProjectBrowse { path: String },
    /// 发一条 prompt（默认 steer：插入当前回合）。
    Prompt { session_id: String, text: String, steer: bool },
    /// 权限选择。
    PermissionDecision {
        session_id: String,
        decision: PermissionDecision,
    },
    /// elicitation 回答。
    ElicitationDecision {
        session_id: String,
        decision: ElicitationDecision,
    },
    /// 选择 session config option（模型 / 思考等级等）。
    ConfigOptionSelect {
        session_id: String,
        config_id: String,
        value: ConfigOptionValueChoice,
    },
    /// 取消当前回合。
    Cancel { session_id: String },
    /// 关闭会话（结算所有 pending 交互）。
    SessionClose { session_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMessage {
    /// 配对结果。
    AuthResult {
        ok: bool,
        reason: Option<String>,
        client_id: Option<String>,
        default_cwd: String,
        /// 认证成功后下发的长效令牌，供客户端下次启动自动连接。
        access_token: Option<String>,
    },
    /// 会话列表。
    SessionListed { sessions: Vec<SessionSummary> },
    /// server 的 agent 列表（配置变更 / 后台探测完成后整体广播一次）。
    /// `revision` 单调递增：客户端丢弃比已收到的更旧的结果（先旧后新）。
    Agents { agents: Vec<AgentDescriptor>, revision: u64 },
    /// agent 声明的能力。
    CapabilitiesResult { agent: String, capabilities: AgentCapabilitiesSummary },
    /// 一个或多个 agent 设备上的会话列表。
    AgentSessions { sessions: Vec<DiscoveredAgentSession> },
    /// 批量导入结果。
    SessionsImported { sessions: Vec<ImportedSession> },
    /// 项目快照；sequence 与增量共用，用于判断新旧。
    Projects { projects: Vec<Project>, recent: Vec<String>, sequence: u64 },
    /// 项目新增/更新（按 id upsert）。origin 只有发起方切当前项目。
    ProjectAdded { project: Project, origin: Option<String>, sequence: u64 },
    /// worktree 已创建并登记成项目；只发给发起方，用来切过去并新建会话。
    WorktreeCreated { project: Project, sequence: u64 },
    /// 项目删除。
    ProjectRemoved { project_id: String, origin: Option<String>, sequence: u64 },
    /// 目录浏览结果。
    ProjectEntries { entries: Vec<ProjectEntry>, truncated: bool },
    /// 新会话已创建。
    SessionCreated { session_id: String, origin: Option<String>, summary: SessionSummary },
    /// 会话结束（正常/错误/取消），所有 pending 交互已结算。
    SessionEnded { session_id: String, reason: Option<String> },
    /// 新条目（流式渲染）。
    Entry { session_id: String, entry: ThreadEntry },
    /// 权限请求。
    PermissionRequest {
        session_id: String,
        prompt: PermissionPrompt,
    },
    /// elicitation 请求。
    ElicitationRequest {
        session_id: String,
        prompt: ElicitationPrompt,
    },
    /// session 的 config options（agent 上报的模型/选项列表，整体替换）。
    SessionConfigOptions { session_id: String, options: Vec<ConfigOption> },
    /// 回合结束。
    TurnEnd { session_id: String, stop_reason: Option<String> },
    /// 子 agent 的会话更新（按 child session id 路由，不混进父会话条目）。
    SubagentUpdate {
        parent_session_id: String,
        child_session_id: String,
        title: Option<String>,
        state: Option<String>,
    },
    /// 错误。
    Error { message: String },
}

impl HostMessage {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("协议消息可序列化")
    }

    pub fn from_json(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }
}

impl ClientMessage {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("协议消息可序列化")
    }

    pub fn from_json(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }
}

/// client↔server 协议版本；不兼容时客户端应明确报错。
pub const PROTOCOL_VERSION: u32 = 1;

/// 客户端支持的最低协议版本（含）。
///
/// 用区间而不是等值判断：只要协议改动是向后兼容的（加字段、加可选消息），
/// 就把上限抬高，旧 server 仍可被新客户端连接，不必把所有旧版本一起踢掉。
pub const SUPPORTED_PROTOCOL_MIN: u32 = 1;

/// server 声明的协议版本是否在客户端支持区间内。
pub fn protocol_compatible(server_protocol: u32) -> bool {
    (SUPPORTED_PROTOCOL_MIN..=PROTOCOL_VERSION).contains(&server_protocol)
}

/// 比较两个应用版本（`YYYY.M.D` 或 `YYYY.M.D-dev.H.M`）。
///
/// 返回 `None` 表示不是本项目的版本格式（调用方据此不提示，而不是猜）。
/// 与协议兼容性无关：版本只回答「谁更新」。
pub fn compare_versions(left: &str, right: &str) -> Option<std::cmp::Ordering> {
    let (left_core, left_clock) = parse_app_version(left)?;
    let (right_core, right_clock) = parse_app_version(right)?;
    Some(match left_core.cmp(&right_core) {
        std::cmp::Ordering::Equal => match (left_clock, right_clock) {
            (None, None) => std::cmp::Ordering::Equal,
            // 同一天的 dev 构建早于正式发布（semver 的预发布语义）。
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (Some(left), Some(right)) => left.cmp(&right),
        },
        other => other,
    })
}

/// `YYYY.M.D[-dev.H.M]` → (年, 月, 日, dev 的 (时, 分))。
fn parse_app_version(text: &str) -> Option<((u64, u64, u64), Option<(u64, u64)>)> {
    let (core, pre) = match text.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (text, None),
    };
    let mut parts = core.split('.');
    let year = parts.next()?.parse().ok()?;
    let month = parts.next()?.parse().ok()?;
    let day = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    // 只认日期形状：`0.1.0` 这类旧 semver 不能被误当成 0000 年。
    if !(2000..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let clock = match pre {
        None => None,
        Some(pre) => {
            // 只认自家 dev 形式；别的后缀（例如未来的 -beta）不参与新旧比较。
            let mut segments = pre.split('.');
            if segments.next()? != "dev" {
                return None;
            }
            let hour = segments.next()?.parse().ok()?;
            let minute = segments.next()?.parse().ok()?;
            if segments.next().is_some() || hour > 23 || minute > 59 {
                return None;
            }
            Some((hour, minute))
        }
    };
    Some(((year, month, day), clock))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerCapabilities {
    pub agents: bool,
    pub session_import: bool,
    pub session_fork: bool,
    pub steering: bool,
}

/// server 的发布通道：`dev` = 本地/开发构建，`stable` = 正式发布。
///
/// 版本号里也带通道信息（dev 是 `x.y.z-dev.<构建时间戳>`），这里单列是为了让
/// 客户端不必解析版本串就能决定「要不要提示版本不一致」。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerChannel {
    #[default]
    Stable,
    Dev,
}

/// 未认证的 server 描述（GET /environment）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerDescriptor {
    pub server_id: String,
    pub label: String,
    /// OS 类型（ linux / macos / windows ...）。
    pub platform: String,
    /// 设备类型（t3code EnvironmentMachineKind）：server / cloud / linux /
    /// desktop / laptop / mac-mini / mac-studio。None = 未知，客户端回退 server。
    #[serde(default)]
    pub machine: Option<String>,
    pub version: String,
    /// 缺省按 stable 处理（老 server 不带这个字段）。
    #[serde(default)]
    pub channel: ServerChannel,
    pub protocol_version: u32,
    pub capabilities: ServerCapabilities,
}

/// 同机 server 的免配对码引导信息（server 写文件，GUI 读取）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LocalBootstrap {
    pub server_id: String,
    /// 实际监听的本机地址（含端口），避免连错端口上的其它服务。
    pub host: String,
    pub token: String,
    /// 该 server 进程的 pid：dev 用来停掉旧实例、以及显示「连的是哪一个」。
    /// 老文件没有这个字段，按 None 处理。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

#[cfg(test)]
mod tests {
    use super::{ServerChannel, ServerDescriptor, compare_versions, protocol_compatible};

    fn descriptor_json() -> serde_json::Value {
        serde_json::json!({
            "server_id": "s",
            "label": "l",
            "platform": "linux",
            "version": "2027.11.5",
            "protocol_version": 1,
            "capabilities": {
                "agents": true,
                "session_import": true,
                "session_fork": true,
                "steering": true
            }
        })
    }

    /// 不带 channel 的老描述按 stable 解析，避免握手直接失败。
    #[test]
    fn missing_channel_defaults_to_stable() {
        let descriptor: ServerDescriptor = serde_json::from_value(descriptor_json()).unwrap();
        assert_eq!(descriptor.channel, ServerChannel::Stable);
    }

    #[test]
    fn protocol_version_must_be_in_supported_range() {
        assert!(protocol_compatible(1));
        assert!(!protocol_compatible(0));
        assert!(!protocol_compatible(super::PROTOCOL_VERSION + 1));
    }

    /// 日期版本按数值比较；同日 dev 早于正式发布，dev 之间按时刻比较。
    #[test]
    fn compares_date_versions() {
        use std::cmp::Ordering;
        assert_eq!(compare_versions("2027.11.5", "2027.11.5"), Some(Ordering::Equal));
        assert_eq!(compare_versions("2027.11.5", "2027.11.4"), Some(Ordering::Greater));
        assert_eq!(
            compare_versions("2027.11.5", "2028.1.1"),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_versions("2027.11.5-dev.5.33", "2027.11.5"),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_versions("2027.11.5-dev.5.33", "2027.11.5-dev.13.1"),
            Some(Ordering::Less)
        );
        assert_eq!(
            compare_versions("2027.11.5-dev.5.4", "2027.11.5-dev.5.33"),
            Some(Ordering::Less)
        );
    }

    /// 不是我们的版本格式就返回 None，调用方不做提示。
    #[test]
    fn unparsable_versions_are_not_compared() {
        assert_eq!(compare_versions("0.1.0", "0.1.0"), None);
        assert_eq!(compare_versions("2027.11.5-beta.1", "2027.11.5"), None);
    }
}
