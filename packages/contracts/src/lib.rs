//! client↔server 的 wire 契约。
//! 载荷直接复用 acp_types 领域类型；server / CLI / GUI 共用这一份，两端都依赖它。

use acp_types::{
    AcpConfigurationProbeResult, AgentDescriptor, AgentProviderInstance, ConfigOption,
    ConfigOptionValueChoice, DiscoveredAgentSession, ImportedThread, ImportSelection,
    ThreadSummary, ElicitationDecision, ElicitationPrompt, PermissionDecision, PermissionPrompt,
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

/// 客户端类型。只用于「谁连过」列表展示，不参与认证判定：
/// 认证强度由 server 的可达性决定，不按客户端类型开分支（ADR 0006）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    Desktop,
    Cli,
    Web,
    Mobile,
    /// 未声明（老客户端）。
    #[default]
    Unknown,
}

impl ClientKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Desktop => "desktop",
            Self::Cli => "cli",
            Self::Web => "web",
            Self::Mobile => "mobile",
            Self::Unknown => "unknown",
        }
    }
}

/// 客户端自报的身份信息。server 只把它落进客户端登记表，不做任何信任判定。
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ClientInfo {
    /// 展示名（设备名或客户端名）。
    pub label: String,
    pub kind: ClientKind,
    /// 客户端应用版本（`YYYY.M.D`），只用于展示「谁更新」。
    pub version: String,
    /// 客户端支持的协议版本。由传输层填写（`aacode_transport` 用本 crate 的常量），
    /// 调用方不要自己猜。
    pub protocol_version: u32,
}

/// 认证失败原因。分类稳定、可区分（需求 R6），且不含凭据或可枚举提示。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AuthFailure {
    /// 配对码错误、已过期、已被使用，或尝试次数过多。
    /// 这几种不分开：区分它们只会给爆破者更多反馈。
    InvalidPairingCode,
    /// 客户端凭据未知或已被撤销：需要重新配对。
    RevokedCredential,
    /// server 要求凭据，但客户端没带。
    CredentialRequired,
    /// 协议版本不在 server 支持区间。
    UnsupportedProtocol { server_protocol: u32 },
}

impl AuthFailure {
    /// 给人看的文案：三类失败可区分，且不包含任何正确凭据或提示。
    pub fn message(&self) -> String {
        match self {
            Self::InvalidPairingCode => "配对码错误、已过期或已被使用".to_owned(),
            Self::RevokedCredential => "凭据已失效（可能已被 server 撤销），需要重新配对".to_owned(),
            Self::CredentialRequired => "该 server 要求配对：请提供配对码".to_owned(),
            Self::UnsupportedProtocol { server_protocol } => {
                format!("协议版本不兼容：server 需要 v{server_protocol}")
            }
        }
    }
}

impl std::fmt::Display for AuthFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message())
    }
}

/// 凭据来源（「谁连过」列表展示用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthSource {
    /// 同机引导文件里的凭据（桌面端零输入，R1）。
    Bootstrap,
    /// 一次性配对码（R3）。
    PairingCode,
    /// loopback 地址即信任（只在本机监听时的策略下发生）。
    Loopback,
}

impl AuthSource {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Bootstrap => "bootstrap",
            Self::PairingCode => "pairing",
            Self::Loopback => "loopback",
        }
    }
}

/// 已登记的客户端。**不含凭据或其摘要**：读取接口不回显任何可用于认证的信息（R3）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientSummary {
    pub client_id: String,
    pub label: String,
    pub kind: ClientKind,
    pub version: String,
    pub source: AuthSource,
    /// 最近一次认证时的对端地址（`ip:port`）；未知为空串。
    pub peer: String,
    /// 首次配对时间（UTC，`YYYY-MM-DD HH:MM:SSZ`）。
    pub created_at: String,
    /// 最近一次认证时间（同级格式）。
    pub last_seen_at: String,
    /// 撤销时间；`None` = 仍然有效。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// 认证：凭据（配对码 / 本机引导令牌 / 之前下发的客户端凭据）+ 客户端身份
    /// + 工作目录（同设备时用它作默认 cwd；server 校验后才采纳）。
    Auth {
        credential: String,
        client: ClientInfo,
        cwd: Option<String>,
    },
    /// 列出已登记的客户端（不含凭据）。需要已认证。
    ClientList,
    /// 撤销某个客户端的凭据：该客户端的现有连接会被断开，后续重连失败（R4）。
    /// 其它客户端不受影响。
    ClientRevoke { client_id: String },
    /// 列出会话。
    ThreadList,
    /// 打开会话：请求 server 回一份当前条目快照（只回请求方）。
    /// 线程还没连 agent 时会先触发连接，agent 重放的历史随后仍走 `Entry` 广播。
    ThreadOpen { thread_id: String },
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
    ThreadFork { agent: String, parent_thread_id: String },
    /// 查询一个或多个 agent 设备上的会话列表（names 为空 = 全部）。
    AgentListSessions { agents: Vec<String> },
    /// 批量导入：每个 selection 是「agent + 若干会话 id」；
    /// thread_ids 为空 = 该 agent 的全部会话；selections 为空 = 所有 agent 的全部会话。
    ThreadImport { selections: Vec<ImportSelection> },
    /// 用某个 agent 在某个项目（命名后的工作目录）新建会话。
    ThreadNew { agent: String, project_id: String, model: Option<String> },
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
    Prompt { thread_id: String, text: String, steer: bool },
    /// 权限选择。
    PermissionDecision {
        thread_id: String,
        decision: PermissionDecision,
    },
    /// elicitation 回答。
    ElicitationDecision {
        thread_id: String,
        decision: ElicitationDecision,
    },
    /// 选择 session config option（模型 / 思考等级等）。
    ConfigOptionSelect {
        thread_id: String,
        config_id: String,
        value: ConfigOptionValueChoice,
    },
    /// 取消当前回合。
    Cancel { thread_id: String },
    /// 关闭会话（结算所有 pending 交互）。
    ThreadClose { thread_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMessage {
    /// 配对结果。`client_token` 是**本客户端自己的**长效凭据（server 只保存摘要），
    /// 不再是 server 全局令牌；失败时 `reason` 给出可区分的分类（R6）。
    AuthResult {
        ok: bool,
        reason: Option<AuthFailure>,
        client_id: Option<String>,
        client_token: Option<String>,
        default_cwd: String,
    },
    /// 已登记的客户端列表（含已撤销的，便于看出「谁曾经连过」）。
    ClientsListed { clients: Vec<ClientSummary> },
    /// 会话列表。
    ThreadListed { threads: Vec<ThreadSummary> },
    /// 会话条目快照（`ThreadOpen` 的应答，只发给请求方）。
    /// `sequence` 是快照对应的线程修订号：之后只应用 `sequence` 更大的线程事件，
    /// 客户端先清空本地列表再重放，重连/重开后不重复。
    ThreadEntries {
        thread_id: String,
        entries: Vec<ThreadEntry>,
        sequence: u64,
    },
    /// server 的 agent 列表（配置变更 / 后台探测完成后整体广播一次）。
    /// `revision` 单调递增：客户端丢弃比已收到的更旧的结果（先旧后新）。
    Agents { agents: Vec<AgentDescriptor>, revision: u64 },
    /// agent 声明的能力。
    CapabilitiesResult { agent: String, capabilities: AcpConfigurationProbeResult },
    /// 一个或多个 agent 设备上的会话列表。
    AgentSessions { sessions: Vec<DiscoveredAgentSession> },
    /// 批量导入结果。
    ThreadsImported { threads: Vec<ImportedThread> },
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
    ThreadCreated { thread_id: String, origin: Option<String>, summary: ThreadSummary },
    /// 会话结束（正常/错误/取消），所有 pending 交互已结算。
    ThreadEnded { thread_id: String, reason: Option<String> },
    /// 新条目（流式渲染）。
    Entry { thread_id: String, entry: ThreadEntry },
    /// 权限请求。
    PermissionRequest {
        thread_id: String,
        prompt: PermissionPrompt,
    },
    /// elicitation 请求。
    ElicitationRequest {
        thread_id: String,
        prompt: ElicitationPrompt,
    },
    /// session 的 config options（agent 上报的模型/选项列表，整体替换）。
    ThreadConfigOptions { thread_id: String, options: Vec<ConfigOption> },
    /// 回合结束。
    TurnEnd { thread_id: String, stop_reason: Option<String> },
    /// 子 agent 的会话更新（按 child session id 路由，不混进父会话条目）。
    SubagentUpdate {
        parent_thread_id: String,
        child_thread_id: String,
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

/// 客户端 → 服务端的一帧：请求 + 客户端自增的 `request_id`。
///
/// `request_id` 只用于把应答/错误归到具体请求（并发请求不会错配），
/// 不代表顺序，也不参与重放。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientFrame {
    pub request_id: u64,
    pub message: ClientMessage,
}

/// 服务端 → 客户端的一帧。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostFrame {
    /// 对某条请求的应答。错误归这条请求，不再混进全局 `Error` 推送。
    Response {
        request_id: u64,
        result: ResponseResult,
    },
    /// 推送：全局状态或某个线程的增量。
    Event { scope: EventScope, event: HostMessage },
}

/// 应答结果。`ok` 必须带一条消息（哪怕是空列表），`ack` 用于无载荷的成功应答。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ResponseResult {
    Ok { message: HostMessage },
    Ack,
    Error { message: String },
}

/// 事件所属的域与序号。客户端按它检测缺口并决定重同步范围。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum EventScope {
    /// 全局：线程列表变化、项目、agent、客户端列表。
    /// `sequence` 在整条连接生命周期内单调递增。
    Shell { sequence: u64 },
    /// 线程内：条目、回合、权限/elicitation 请求、config options。
    /// `sequence` 是该线程实体的修订号：与快照同一个计数，严格 +1 连续。
    Thread { thread_id: String, sequence: u64 },
}

impl ClientFrame {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("协议消息可序列化")
    }

    pub fn from_json(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }
}

impl HostFrame {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("协议消息可序列化")
    }

    pub fn from_json(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }
}

/// client↔server 协议版本；不兼容时客户端应明确报错。
///
/// v2：认证改版（`Auth.credential` + `ClientInfo`、`AuthResult.client_token`、
/// `/environment` 带认证策略、客户端列表/撤销）。
/// v3：连接层改版（`ClientFrame` / `HostFrame`、请求/应答与事件分离、
/// 线程订阅、每线程修订号、每连接有界发送队列）。
pub const PROTOCOL_VERSION: u32 = 3;

/// 客户端支持的最低协议版本（含）。
///
/// 用区间而不是等值判断：只要协议改动是向后兼容的（加字段、加可选消息），
/// 就把上限抬高，旧 server 仍可被新客户端连接，不必把所有旧版本一起踢掉。
/// 认证与连接层改版都是破坏性的，所以下限跟着抬到 v3。
pub const SUPPORTED_PROTOCOL_MIN: u32 = 3;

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

/// 认证强度由 server 的监听方式决定，不由客户端类型决定（ADR 0006）。
///
/// 客户端拿到它决定交互：`RemoteReachable` 且本地没有凭据时先要配对码；
/// 本机两档不需要人工输入。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthPolicy {
    /// 桌面端拉起、只监听 loopback 的 server：客户端出示引导文件里的本机凭据，
    /// 用户零输入（R1）。不接受无凭据连接（防同机浏览器里的页面直连 loopback）。
    DesktopManagedLocal,
    /// 用户自己起、只监听 loopback 的 server：loopback 对端免凭据（地址即信任）。
    Loopback,
    /// 监听非 loopback 地址：首次必须用一次性配对码，之后出示每客户端凭据（R2/R3）。
    #[default]
    RemoteReachable,
}

impl AuthPolicy {
    /// 是否要求凭据（本机两档免人工输入，但仍按各自规则认证）。
    pub fn pairing_required(&self) -> bool {
        matches!(self, Self::RemoteReachable)
    }

    /// loopback 对端在没有凭据时是否直接放行（只在本机监听时为真）。
    pub fn trusts_loopback(&self) -> bool {
        matches!(self, Self::Loopback)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::DesktopManagedLocal => "desktop-managed-local",
            Self::Loopback => "loopback",
            Self::RemoteReachable => "remote-reachable",
        }
    }
}

/// 未认证的 server 描述（GET /environment）。
///
/// 不声明「server 支持哪些能力」：fork / 导入 / steering 都由具体 agent 决定，
/// 客户端按 `AcpConfigurationProbeResult` 逐 agent 降级。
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
    /// 认证策略：客户端据此决定「要不要先配对」。
    pub auth: AuthPolicy,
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
    use super::{
        AuthFailure, AuthPolicy, ServerChannel, ServerDescriptor, compare_versions,
        protocol_compatible,
    };

    fn descriptor_json() -> serde_json::Value {
        serde_json::json!({
            "server_id": "s",
            "label": "l",
            "platform": "linux",
            "version": "2027.11.5",
            "protocol_version": 2,
            "auth": "remote_reachable",
        })
    }

    /// 不带 channel 的老描述按 stable 解析，避免握手直接失败。
    #[test]
    fn missing_channel_defaults_to_stable() {
        let descriptor: ServerDescriptor = serde_json::from_value(descriptor_json()).unwrap();
        assert_eq!(descriptor.channel, ServerChannel::Stable);
        assert_eq!(descriptor.auth, AuthPolicy::RemoteReachable);
    }

    #[test]
    fn protocol_version_must_be_in_supported_range() {
        assert!(protocol_compatible(super::SUPPORTED_PROTOCOL_MIN));
        assert!(!protocol_compatible(0));
        assert!(!protocol_compatible(super::PROTOCOL_VERSION + 1));
    }

    /// R6：三类失败文案可区分，且都不含凭据。
    #[test]
    fn auth_failures_are_distinguishable() {
        let messages = [
            AuthFailure::InvalidPairingCode.message(),
            AuthFailure::RevokedCredential.message(),
            AuthFailure::CredentialRequired.message(),
            AuthFailure::UnsupportedProtocol { server_protocol: 2 }.message(),
        ];
        for (index, message) in messages.iter().enumerate() {
            assert!(!message.is_empty());
            let duplicated = messages
                .iter()
                .enumerate()
                .any(|(other, candidate)| other != index && candidate == message);
            assert!(!duplicated, "失败文案重复: {message}");
        }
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
