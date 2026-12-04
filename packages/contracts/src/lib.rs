//! client↔server 的 wire 契约。
//! 载荷直接复用 acp_types 领域类型；server / CLI / GUI 共用这一份，两端都依赖它。

use acp_types::{
    AcpProbeResult, AgentProvider, AgentProviderInstanceSettings, ConfigOption,
    ConfigOptionChoice, DiscoveredAgentSession, ElicitationDecision, ElicitationPrompt,
    ImportedThread, ImportSelection, PermissionDecision, PermissionPrompt, ThreadEntry,
};
pub use acp_types::{ModelSelection, ThreadShell};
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
    /// 项目图标字节（base64，server 读取后下发；SSH 环境下客户端无法直接读路径）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favicon_data: Option<String>,
    /// 是否在侧边栏里打开。
    ///
    /// 移除项目 = 关闭（`opened = false`），记录保留：它仍出现在 Add Project 的
    /// 「Recently Opened」里，可以再打开（对齐 Zed 的 open workspace 与 recent projects）。
    /// 壳快照只下发打开的项目；`ProjectList`（picker 用）返回全部。
    ///
    /// 缺省按「打开」：`projects.json` 是用户数据（不是可丢弃的缓存），升级后
    /// 不能让已有项目的侧边栏突然空掉。
    #[serde(default = "opened_by_default")]
    pub opened: bool,
}

fn opened_by_default() -> bool {
    true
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
    /// 无认证模式下直接放行（`ServerAuthPolicy::UnsafeNoAuth`）。
    NoAuth,
}

impl AuthSource {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Bootstrap => "bootstrap",
            Self::PairingCode => "pairing",
            Self::Loopback => "loopback",
            Self::NoAuth => "none",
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

/// `SubscribeShell` 的请求载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscribeShellRequest {
    /// `None`：先回 `Snapshot`，之后是增量；`Some(after)`：尽量只发 `after` 之后的增量。
    /// 重放不了（缺口太大 / 已被裁剪 / 游标超前）时 server 回 `snapshot-required`。
    pub after_sequence: Option<u64>,
    /// 快照/重放发完后是否补一条 `synchronized`（客户端据此知道已追平）。
    pub request_completion_marker: Option<bool>,
}

/// `SubscribeThread` 的请求载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscribeThreadRequest {
    pub thread_id: String,
    /// 该线程自己的序号游标；语义同 [`SubscribeShellRequest::after_sequence`]。
    pub after_sequence: Option<u64>,
    pub request_completion_marker: Option<bool>,
}

/// `Auth` 的请求载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthRequest {
    /// 配对码 / 本机引导令牌 / 之前下发的客户端凭据。
    pub credential: String,
    pub client: ClientInfo,
    /// 同设备时用作默认 cwd；server 校验（绝对路径且存在）后才采纳。
    pub cwd: Option<String>,
}

/// `POST /auth/browser-session` 的请求载荷：用凭据换一个 HttpOnly 会话 Cookie（R11）。
///
/// 走 HTTP 而不是 WS：Cookie 只能由 HTTP 响应设置。换到之后浏览器后续的
/// 同源连接（含 WebSocket）会自动带上它，页面脚本读不到凭据本身。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrowserSessionRequest {
    /// 一次性配对码 / 本机引导令牌 / 之前下发的客户端凭据。
    pub credential: String,
    pub client: ClientInfo,
}

/// `ClientRevoke` 的请求载荷：撤销后该客户端现有连接被断开，后续重连失败（R4）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientRevokeRequest {
    pub client_id: String,
}

/// `AgentAdd` 的请求载荷：新增一个 agent 实例
/// （对齐 t3code `ProviderInstanceMutation.create`：标识 + 可选的本机可执行文件覆盖）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentAddRequest {
    /// 实例标识：registry agent 用 registry id，自定义 ACP 由用户指定
    /// （角色对应 t3code 的 `instanceId`）。
    pub agent_id: String,
    /// 空 = 按 registry 里的该 agent 解析分发；非空 = 用本机可执行文件启动。
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// `AgentProviderInstancesSet` 的请求载荷：全量替换 agent provider 实例
/// （写回 settings.jsonc 的 `agent_provider_instances` 段并重新解析）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProviderInstancesSetRequest {
    pub instances: Vec<AgentProviderInstanceSettings>,
}

/// `FavoriteModelsSet` 的请求载荷：全量替换收藏的模型
/// （写回 settings.jsonc 的 `agent_favorite_models` 段）。
///
/// 全量而不是单个增删：多客户端并发时不会互相覆盖成半份状态，重试也幂等。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FavoriteModelsSetRequest {
    pub favorites: Vec<FavoriteModel>,
}

/// `SettingsGet` 的请求载荷：按顶层键读 server 设置（稀疏返回）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsGetRequest {
    /// 要读的顶层 section 名；空 = 全部。
    #[serde(default)]
    pub keys: Vec<String>,
}

/// `SettingsSet` 的请求载荷：按顶层键 patch server 设置。
///
/// 对齐 t3code `server.updateSettings { patch }`：wire 上没有 environment_id，
/// 按连接路由；只接受 server 权威键（client 键由客户端本地存）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SettingsSetRequest {
    /// 顶层 section → 值；`null` = 回落默认。
    pub patch: serde_json::Value,
}

/// `Capabilities` 的请求载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilitiesRequest {
    pub agent: String,
}

/// `ThreadFork` 的请求载荷（agent 必须声明 fork 能力）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadForkRequest {
    pub agent: String,
    pub parent_thread_id: String,
}

/// `AgentListSessions` 的请求载荷（`agents` 为空 = 全部）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentListSessionsRequest {
    pub agents: Vec<String>,
}

/// `ThreadImport` 的请求载荷：`thread_ids` 为空 = 该 agent 的全部会话；
/// `selections` 为空 = 所有 agent 的全部会话。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadImportRequest {
    pub selections: Vec<ImportSelection>,
}

/// `ThreadNew` 的请求载荷。
///
/// `model_selection` 是用户选中的模型（对齐 t3code 建线程时带 `modelSelection`）；
/// `None` = 用该 agent 的默认模型。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadNewRequest {
    pub agent: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_selection: Option<ModelSelection>,
}

/// `NewThreadAndPrompt` 的请求载荷：new_and_prompt 是一个用户动作，
/// server 在同一个请求里建线程（标题从 text 派生）并提交首条 prompt。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewThreadAndPromptRequest {
    pub agent: String,
    pub project_id: String,
    /// 同 `ThreadNew`：建线程时写入线程壳的模型选择。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_selection: Option<ModelSelection>,
    /// 首条提示词：既用于派生标题，也作为首次输入（steer）。
    pub text: String,
}

/// `ThreadContinue` 的请求载荷：跨 agent 用 handoff 新建线程，原线程原样保留。
///
/// `project_id` / `cwd` 由 server 从父线程复制，客户端不传。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadContinueRequest {
    /// 交接上下文的来源线程。
    pub parent_thread_id: String,
    pub agent: String,
    /// 新线程的模型选择；`None` = 用该 agent 的默认模型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_selection: Option<ModelSelection>,
}

/// `ProjectAdd` 的请求载荷（`path` 在 server 所在设备上校验）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectAddRequest {
    pub path: String,
    pub title: Option<String>,
}

/// `ProjectUpdate` 的请求载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectUpdateRequest {
    pub id: String,
    pub title: String,
}

/// `ProjectRemove` 的请求载荷（不删磁盘目录）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectRemoveRequest {
    pub id: String,
}

/// `WorktreeCreate` 的请求载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeCreateRequest {
    pub project_id: String,
    /// 同时用作目录名与分支名。
    pub name: String,
    /// 为空表示基于 HEAD。
    pub base_branch: String,
}

/// `ProjectBrowse` 的请求载荷（浏览 server 所在设备的目录）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectBrowseRequest {
    pub path: String,
}

/// `Prompt` 的请求载荷（默认 steer：插入当前回合）。
///
/// 不带模型：该回合用哪套模型由线程壳的 [`ThreadShell::model_selection`] 决定
/// （对齐 t3code：run 用线程自己的选择，模型切换是线程级命令）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptRequest {
    pub thread_id: String,
    pub text: String,
    pub steer: bool,
}

/// `PermissionDecide` 的请求载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionDecideRequest {
    pub thread_id: String,
    pub decision: PermissionDecision,
}

/// `ElicitationDecide` 的请求载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ElicitationDecideRequest {
    pub thread_id: String,
    pub decision: ElicitationDecision,
}

/// `ConfigOptionSet` 的请求载荷（模型 / 思考等级等）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigOptionSetRequest {
    pub thread_id: String,
    pub choice: ConfigOptionChoice,
}

/// `ThreadModelSelectionSet` 的请求载荷（对齐 t3code `thread.model-selection.set`）。
///
/// 模型切换是**线程级命令**：写进线程壳（`ThreadShell.model_selection`）并应用到
/// 活会话，随后的 run 都用这套选择。结果通过壳流 / 线程流下发，应答只有 `Ack`。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadModelSelectionSetRequest {
    pub thread_id: String,
    pub model_selection: ModelSelection,
}

/// `Cancel` 的请求载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CancelRequest {
    pub thread_id: String,
}

/// `ThreadClose` 的请求载荷（结算所有 pending 交互）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadCloseRequest {
    pub thread_id: String,
}

/// `ThreadSetTitle` 的请求载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadSetTitleRequest {
    pub thread_id: String,
    pub title: String,
}

/// 客户端方法。三条流（订阅）在前，其余都是一元命令。
///
/// 命名对齐 t3code 的 `subscribeShell` / `subscribeThread`：客户端**先订阅再收状态**，
/// 游标（`after_sequence`）由客户端自己持有，server 只回答「能不能接着走」。
///
/// wire 形态是相邻标记：`{"method":"thread_set_title","payload":{...}}`；
/// 无载荷方法是 `{"method":"client_list"}`。载荷结构见各自的 `XxxRequest`。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", content = "payload", rename_all = "snake_case")]
pub enum ClientMethod {
    /// 订阅壳：项目、线程壳、agent 列表。
    SubscribeShell(SubscribeShellRequest),
    /// 订阅一个线程：快照 + 条目/回合事件。游标是该线程自己的序号。
    SubscribeThread(SubscribeThreadRequest),
    /// 订阅 server 配置（当前只有 agent provider 列表）。
    ///
    /// 对齐 t3code 的 `subscribeServerConfig`：没有游标、没有重放。**第一条一定是
    /// `ServerConfigItem::Snapshot`**（整份配置），之后每次变化推一项对应的事件。
    /// 顺序由连接保证，所以客户端不需要版本号：拿到 Snapshot 即建立基准。
    SubscribeServerConfig,
    /// 认证：凭据 + 客户端身份 + 工作目录。
    Auth(AuthRequest),
    /// 列出已登记的客户端（不含凭据）。需要已认证。
    ClientList,
    /// 撤销某个客户端的凭据。其它客户端不受影响。
    ClientRevoke(ClientRevokeRequest),
    /// 列出会话。
    ThreadList,
    /// 列出 server 配置的 agent。
    AgentList,
    /// 运行时添加一个未注册的 ACP agent（command + args）。
    AgentAdd(AgentAddRequest),
    /// 全量替换 server 的 agent provider 实例。
    AgentProviderInstancesSet(AgentProviderInstancesSetRequest),
    /// 全量替换收藏的模型（用户设置）。
    FavoriteModelsSet(FavoriteModelsSetRequest),
    /// 读 server 设置（按顶层键稀疏返回）。
    SettingsGet(SettingsGetRequest),
    /// patch server 设置（只接受 server 权威键）。
    SettingsSet(SettingsSetRequest),
    /// 查询某个 agent 声明的 ACP 能力。
    Capabilities(CapabilitiesRequest),
    /// 从已有会话分叉（agent 必须声明 fork 能力）。
    ThreadFork(ThreadForkRequest),
    /// 查询一个或多个 agent 设备上的会话列表。
    AgentListSessions(AgentListSessionsRequest),
    /// 批量导入 agent 设备上的会话。
    ThreadImport(ThreadImportRequest),
    /// 用某个 agent 在某个项目（命名后的工作目录）新建会话。
    ThreadNew(ThreadNewRequest),
    /// new_and_prompt：建线程 + 提交首条 prompt 是一个原子动作（对齐 t3code launchThread）。
    NewThreadAndPrompt(NewThreadAndPromptRequest),
    /// 跨 agent 继续：用 handoff 新建线程，原线程原样保留。
    ThreadContinue(ThreadContinueRequest),
    /// 列出项目（一次性快照；增量与续传都走 `SubscribeShell`）。
    ProjectList,
    /// 添加项目（path 在 server 所在设备上校验）。
    ProjectAdd(ProjectAddRequest),
    /// 改项目标题。
    ProjectUpdate(ProjectUpdateRequest),
    /// 删除项目（不删磁盘目录）。
    ProjectRemove(ProjectRemoveRequest),
    /// 在项目所在仓库新建 linked worktree，并登记成新项目。
    WorktreeCreate(WorktreeCreateRequest),
    /// 浏览 server 所在设备的目录（远程 GUI 选路径用）。
    ProjectBrowse(ProjectBrowseRequest),
    /// 发一条 prompt（默认 steer：插入当前回合）。
    Prompt(PromptRequest),
    /// 权限选择。
    PermissionDecide(PermissionDecideRequest),
    /// elicitation 回答。
    ElicitationDecide(ElicitationDecideRequest),
    /// 选择 session config option（模型 / 思考等级等）。
    ConfigOptionSet(ConfigOptionSetRequest),
    /// 设置线程的模型选择（对齐 t3code `thread.model-selection.set`）。
    ///
    /// 与 `ConfigOptionSet` 的分工：这个改的是**线程级领域字段**（壳里的
    /// `model_selection`，下一个 run 生效），`ConfigOptionSet` 是会话内的一次
    /// config 选择。两者最终都落到 ACP `session/set_config_option`。
    ThreadModelSelectionSet(ThreadModelSelectionSetRequest),
    /// 取消当前回合。
    Cancel(CancelRequest),
    /// 关闭会话（结算所有 pending 交互）。
    ThreadClose(ThreadCloseRequest),
    /// 改会话标题。server 按 agent 能力决定同步方式（0009）：
    /// 有能力时乐观写入并调 `session/set_title`，成功回填规范化 title、失败回滚；
    /// 无能力时不写 server / agent，只回 `Unsupported`。应答是 `ThreadTitleChanged`。
    ThreadSetTitle(ThreadSetTitleRequest),
}

/// 认证结果。`client_token` 是**本客户端自己的**长效凭据（server 只保存摘要），
/// 不再是 server 全局令牌；失败时 `reason` 给出可区分的分类（R6）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthResult {
    pub ok: bool,
    pub reason: Option<AuthFailure>,
    pub client_id: Option<String>,
    pub client_token: Option<String>,
    pub default_cwd: String,
}

/// 一个收藏的模型（用户设置，不是 ACP 协议事实）。
///
/// 对齐 t3code `ServerSettings.favorites`（`{provider, model}`），这里用
/// `agent`：与 [`ModelSelection`] / `ThreadShell.agent` 一致。收藏只影响
/// 模型选择器的展示（收藏分栏、行尾星标），不参与协议协商。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavoriteModel {
    /// agent id。
    pub agent: String,
    /// 模型 id（即 ACP `session/set_config_option` 的 value）。
    pub model: String,
}

/// server 下发的用户设置子集。
///
/// 只放客户端**需要看到**的设置：ACP agent 归 server 管，客户端不必知道
/// provider 密钥、代理这类本机配置。目前是按 agent 的默认模型与收藏的模型。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerSettings {
    /// 按 agent 的默认模型；同一 agent 以第一条为准。
    #[serde(default)]
    pub default_models: Vec<ModelSelection>,
    /// 收藏的模型（选择器里的「收藏」分栏）。
    #[serde(default)]
    pub favorites: Vec<FavoriteModel>,
}

impl ServerSettings {
    /// 某个 agent 的默认模型 id。
    pub fn default_model(&self, agent: &str) -> Option<&str> {
        self.default_models
            .iter()
            .find(|default| default.agent_id == agent)
            .map(|default| default.model.as_str())
    }

    /// 某个模型是否被收藏。
    pub fn is_favorite(&self, agent: &str, model: &str) -> bool {
        self.favorites
            .iter()
            .any(|favorite| favorite.agent == agent && favorite.model == model)
    }
}

/// server 配置：一次订阅拿到的整份状态。
///
/// 对齐 t3code 的 `ServerConfig`：wire 上**没有版本号**，靠「每连接先发一份 `Snapshot`」
/// 建立基准，之后每种会独立变化的东西有自己的事件（见 [`ServerConfigItem`]）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ServerConfig {
    /// 环境描述：server 跑在哪里。
    pub environment: ExecutionEnvironmentDescriptor,
    /// 认证描述（策略 + 可用的引导 / 会话方式）。
    pub auth: ServerAuthDescriptor,
    /// server 进程的工作目录。
    pub cwd: String,
    /// 机器名（原始 hostname，区别于可展示的 `environment.label`）。
    pub hostname: String,
    /// agent provider 列表：静态描述 + 探测到的状态，一起下发（运行态投影）。
    pub providers: AgentProviders,
    /// 用户设置子集；未写过设置时是空结构，不是缺失。
    #[serde(default)]
    pub settings: ServerSettings,
}

/// 运行态 agent provider 列表（对齐 t3code `ServerProviders`）。
pub type AgentProviders = Vec<AgentProvider>;

/// 线程归属：活跃列表还是归档列表（serde: `active` / `archive`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadLocation {
    Active,
    Archive,
}

impl ThreadLocation {
    pub fn of(thread: &ThreadShell) -> Self {
        if thread.archived { Self::Archive } else { Self::Active }
    }
}

/// 线程壳：列表 / 侧边栏需要的元数据。条目不属于壳，走线程流。

/// 壳快照：一次壳订阅的起点，`snapshot_sequence` 是它对应的序号。
///
/// 不含 agent 列表：那是 server 配置，走独立的 `SubscribeServerConfig`（对齐 t3code）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellSnapshot {
    pub snapshot_sequence: u64,
    pub projects: Vec<Project>,
    pub threads: Vec<ThreadShell>,
    pub archived_threads: Vec<ThreadShell>,
}

/// 线程快照：条目历史 + 它对应的线程序号。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadSnapshot {
    pub snapshot_sequence: u64,
    pub entries: Vec<ThreadEntry>,
}

/// 线程级事件：条目增量 + 权限/elicitation/config + 结束。
///
/// 回合边界不进这里：它已经由 `ThreadEntry::State` 表达，没有独立的 turn id。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThreadEvent {
    /// 条目增量（合并成批，agent 一次上报多条时只发一条事件）。
    Entries { entries: Vec<ThreadEntry> },
    PermissionRequested { prompt: PermissionPrompt },
    ElicitationRequested { prompt: ElicitationPrompt },
    /// agent 上报的 config options，整体替换。
    ConfigOptions { options: Vec<ConfigOption> },
    /// 子 agent 的更新（按 child session id 区分，不混进父线程条目）。
    SubagentUpdate {
        child_thread_id: String,
        title: Option<String>,
        state: Option<String>,
    },
    /// agent 会话结束（正常 / 错误 / 取消），所有 pending 交互已结算。
    ThreadEnded { reason: Option<String> },
}

/// 壳事件：写进事件日志的那一份，序号由 `aacode_rpc::EventLog` 分配。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ShellEvent {
    ProjectUpdated { project: Project },
    ProjectRemoved { project_id: String },
    ThreadUpdated { location: ThreadLocation, thread: ThreadShell },
    ThreadRemoved { location: ThreadLocation, thread_id: String },
}

/// 壳流项。`kind` 取值与 t3code 一致（`project.updated` / `synchronized` …）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum ShellStreamItem {
    #[serde(rename = "synchronized")]
    Synchronized,
    #[serde(rename = "snapshot-required")]
    SnapshotRequired,
    #[serde(rename = "snapshot")]
    Snapshot { snapshot: ShellSnapshot },
    #[serde(rename = "project.updated")]
    ProjectUpdated { sequence: u64, project: Project },
    #[serde(rename = "project.removed")]
    ProjectRemoved { sequence: u64, project_id: String },
    #[serde(rename = "thread.updated")]
    ThreadUpdated {
        sequence: u64,
        location: ThreadLocation,
        thread: ThreadShell,
    },
    #[serde(rename = "thread.removed")]
    ThreadRemoved {
        sequence: u64,
        location: ThreadLocation,
        thread_id: String,
    },
}

impl ShellStreamItem {
    /// 日志项 → 流项。重放与实时发布共用这一处翻译，两边不会长得不一样。
    pub fn from_event(sequence: u64, event: ShellEvent) -> Self {
        match event {
            ShellEvent::ProjectUpdated { project } => Self::ProjectUpdated { sequence, project },
            ShellEvent::ProjectRemoved { project_id } => {
                Self::ProjectRemoved { sequence, project_id }
            }
            ShellEvent::ThreadUpdated { location, thread } => {
                Self::ThreadUpdated { sequence, location, thread }
            }
            ShellEvent::ThreadRemoved { location, thread_id } => {
                Self::ThreadRemoved { sequence, location, thread_id }
            }
        }
    }
}

/// 线程流项。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum ThreadStreamItem {
    #[serde(rename = "synchronized")]
    Synchronized,
    #[serde(rename = "snapshot-required")]
    SnapshotRequired,
    #[serde(rename = "snapshot")]
    Snapshot { snapshot: ThreadSnapshot },
    #[serde(rename = "event")]
    Event { sequence: u64, event: ThreadEvent },
}

/// server 配置流项：每次都是一份**完整状态**，没有序号、没有重放。
///
/// 对齐 t3code `subscribeServerConfig` 的 `providerStatuses`：整份覆盖，
/// server 配置流的一项。
///
/// 对齐 t3code 的 `ServerConfigStreamEvent`：`snapshot` 是订阅起点（也是重连起点），
/// 其余按「变化的来源」分开——探测结果（`provider_statuses`）与用户设置
/// （`settings_updated`）。没有序号、没有重放：**每条连接收到的第一项一定是 `Snapshot`**，
/// 这条约定替代了版本号，所以客户端不需要（也不该）比较「哪一份更新」。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServerConfigItem {
    /// 整份配置。订阅时先发这一项，客户端据此建立基准。
    Snapshot { config: ServerConfig },
    /// agent provider 列表整份覆盖（对齐 t3code `providerStatuses`）。
    ///
    /// 探测（PATH / registry 索引）会独立改变状态与成员，与用户改配置无关，
    /// 所以单独成一种事件：只替换 `providers`，不动配置里的其它字段。
    ProviderStatuses { providers: AgentProviders },
    /// 用户设置整份覆盖（对齐 t3code `settingsUpdated`）。
    ///
    /// 通用通道：不按设置项各开一个事件（t3code 也没有 `ModelSelectionChanged`），
    /// 客户端整份替换 `settings` 即可。发送方是 server 里改设置的写接口
    /// （目前是 `FavoriteModelsSet`）。
    SettingsUpdated { settings: ServerSettings },
}

/// 一条流上的项：壳与线程各一条游标命名空间，server 配置流是整份覆盖。
///
/// 线程项带 `thread_id`：客户端只收一条帧流，靠它把项路由到对应线程
/// （订阅时的 `request_id` 是流 id，但客户端不必记住它）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "stream", content = "item", rename_all = "snake_case")]
pub enum StreamItem {
    Shell(ShellStreamItem),
    Thread {
        thread_id: String,
        item: ThreadStreamItem,
    },
    ServerConfig(ServerConfigItem),
}

impl StreamItem {
    /// 携带的序号；`snapshot` / `snapshot-required` / `synchronized` 与配置流没有序号。
    pub fn sequence(&self) -> Option<u64> {
        match self {
            Self::Shell(item) => match item {
                ShellStreamItem::ProjectUpdated { sequence, .. }
                | ShellStreamItem::ProjectRemoved { sequence, .. }
                | ShellStreamItem::ThreadUpdated { sequence, .. }
                | ShellStreamItem::ThreadRemoved { sequence, .. } => Some(*sequence),
                ShellStreamItem::Snapshot { .. }
                | ShellStreamItem::Synchronized
                | ShellStreamItem::SnapshotRequired => None,
            },
            Self::Thread { item, .. } => match item {
                ThreadStreamItem::Event { sequence, .. } => Some(*sequence),
                ThreadStreamItem::Snapshot { .. }
                | ThreadStreamItem::Synchronized
                | ThreadStreamItem::SnapshotRequired => None,
            },
            Self::ServerConfig(_) => None,
        }
    }
}

/// 一条流订阅的作用域（server 注册表按它去重、客户端按它续订）。
///
/// 与 [`StreamItem`] 的三个变体一一对应；放在 wire 上是为了让
/// [`ServerFrame::StreamEnd`] 自带「是哪条流结束了」，客户端据此用本地游标
/// 重新订阅，而不必自己维护 `request_id → 作用域` 的映射。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum StreamScope {
    Shell,
    Thread { thread_id: String },
    /// server 配置：整份覆盖，没有游标（对齐 t3code `subscribeServerConfig`）。
    ServerConfig,
}

impl StreamScope {
    pub fn thread(thread_id: impl Into<String>) -> Self {
        Self::Thread {
            thread_id: thread_id.into(),
        }
    }
}

/// 客户端 → 服务端的一帧。
///
/// 分两类：
/// - **数据帧** `request`：一元方法或订阅。`request_id` 只用于把应答/流项归到具体
///   请求（并发请求不会错配），不代表顺序；订阅方法的 `request_id` 就是那条流的 id。
/// - **控制帧** `interrupt` / `ack` / `ping`：不改业务状态，只管 RPC 层的中断、
///   流控与存活检测（对齐 Effect RPC 的 `Interrupt` / `Ack` / `Ping`，见
///   `docs/compare/communication-architecture-and-default-model.md`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum ClientFrame {
    /// 调用一个方法；应答（或流项）用同一个 `request_id` 回。
    Request { request_id: u64, method: ClientMethod },
    /// RPC 级中断：停止执行某个**还在跑**的请求，或提前结束一条订阅。
    ///
    /// 对齐 Effect RPC 的 `Interrupt`：流式请求同样是「一次请求」，客户端不再需要
    /// 某条流时中断它的 `request_id`（订阅方法的 `request_id` 就是流 id）。server
    /// 收到后停止执行 / 退订，并回该请求的终态——一元方法是
    /// [`ResponseError::Interrupted`] 应答，订阅是
    /// [`ServerFrame::StreamEnd`]（`error = Some(Interrupted)`）。
    /// 请求已经结束（或不存在）时忽略。
    Interrupt { request_id: u64 },
    /// 流项累计确认：这条流已收到 `through` 及之前的项。
    ///
    /// 按**项数**成批发送（每 16 项）；`through` 是已应用到的最新序号，没有序号
    /// 的项（快照 / 配置）不推进它，但同样计入批量。server 用它释放已下发项的
    /// 预算（对齐 t3code `LiveStreamBudget` 的「确认后才释放」），确认落后太多时
    /// server 只结束这一条流并回 [`ResponseError::StreamBufferFull`]。
    Ack { stream: u64, through: u64 },
    /// 心跳：server 回 [`ServerFrame::Pong`]。客户端定时发，用来发现半开连接。
    Ping,
}

impl ClientFrame {
    /// 数据帧：一次方法调用 / 订阅。
    pub fn request(request_id: u64, method: ClientMethod) -> Self {
        Self::Request {
            request_id,
            method,
        }
    }
}

/// 服务端 → 客户端的一帧：一元方法的应答、订阅流项 / 流终态，或心跳应答。
///
/// 对齐 Effect RPC 的「一次请求一个终态」：一元方法以 [`ServerFrame::Response`]
/// 结束，订阅以 [`ServerFrame::StreamEnd`] 结束；此后该 `request_id` 不再有任何帧。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum ServerFrame {
    Response { request_id: u64, result: ResponseResult },
    /// `request_id` = 发起订阅时的请求号。
    Stream { request_id: u64, item: StreamItem },
    /// 流的终态：之后这条流不会再有 [`ServerFrame::Stream`]（对齐 Effect RPC 的
    /// `Exit` 之于流式请求）。
    ///
    /// `error = None` 表示正常结束——线程被关闭 / 删除，或同一作用域被新的订阅替换；
    /// `Some(error)` 表示以失败结束（订阅时目标不存在、被客户端中断、客户端读得太慢
    /// 导致服务端缓冲超限等）。
    /// 客户端中断订阅（[`ClientFrame::Interrupt`]）的终态是 `Some(Interrupted)`。
    ///
    /// `scope` 让客户端知道该续订哪条流（`StreamBufferFull` 时按本地游标重发订阅）。
    StreamEnd {
        request_id: u64,
        scope: StreamScope,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<ResponseError>,
    },
    /// 心跳应答（对应 [`ClientFrame::Ping`]）。不关业务，客户端收到就刷新存活计时。
    Pong,
}

/// 应答结果。`Ok` 带一元方法的返回值，`Ack` 用于无载荷的成功应答。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ResponseResult {
    Ok { value: ResponseValue },
    Ack,
    /// 失败。分类见 [`ResponseError`]：客户端按 `kind` 决定要不要重试 / 重新拉状态 /
    /// 只提示，不再靠匹配文案。
    Error(ResponseError),
}

/// 找不到的目标类别（`ResponseError::NotFound`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceKind {
    Thread,
    Project,
    Client,
    Agent,
}

impl ResourceKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Thread => "会话",
            Self::Project => "项目",
            Self::Client => "客户端",
            Self::Agent => "agent",
        }
    }
}

/// 一元方法的失败分类（P1：错误类型化）。
///
/// 只在**分发边界能确定语义**的地方分类；store 返回的理由统一落
/// [`ResponseError::Rejected`]，不靠匹配文案猜。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ResponseError {
    /// 还没认证就调了别的方法：先认证。
    Unauthenticated,
    /// 目标不存在：`id` 是客户端给的那个值。
    NotFound { resource: ResourceKind, id: String },
    /// 当前能力/状态不支持该操作（agent 没声明能力、会话还没连上等）。
    Unsupported { detail: String },
    /// server 拒绝执行，`detail` 是它给的理由（路径不存在、重名、写配置失败等）。
    Rejected { detail: String },
    /// 请求参数本身不成立（如模型不在该 agent 的可选列表里）。
    ///
    /// 对齐 ACP / t3code `AcpModelSelectionError`（JSON-RPC -32602 invalid params）：
    /// 这是调用方给错了值，不是 server 的业务拒绝，客户端应修正后重试。
    InvalidParams { detail: String },
    /// 改名被 agent 拒绝，乐观写入已回滚；`title` 是回滚后的值。
    TitleRolledBack { title: String },
    /// 客户端发来 RPC 级中断（[`ClientFrame::Interrupt`]），server 已停止执行该请求。
    /// 已经产生的副作用不回滚：中断只取消「还没做完的部分」。
    Interrupted,
    /// 这条流的「已发未确认」积压超出预算，server 停止推送（对齐 t3code 的
    /// `LiveStreamBufferError`：缓冲满，从最后收到的序号续订）。
    ///
    /// 只作为 [`ServerFrame::StreamEnd`] 的失败原因出现，永远不属于某个方法的错误集合；
    /// `resume_after` 是 server 认为客户端已确认到的序号（0 = 没有游标，重拿快照）。
    StreamBufferFull { resume_after: u64 },
    /// server 内部不一致（缺元信息等）：不是调用方的问题。
    Internal { detail: String },
}

impl ResponseError {
    /// 给人看的文案。`kind` 才是给程序看的，这里只负责展示。
    pub fn message(&self) -> String {
        match self {
            Self::Unauthenticated => "未认证".to_owned(),
            Self::NotFound { resource, id } => format!("未知{}: {id}", resource.label()),
            Self::Unsupported { detail }
            | Self::Rejected { detail }
            | Self::InvalidParams { detail }
            | Self::Internal { detail } => detail.clone(),
            Self::TitleRolledBack { title } => {
                if title.is_empty() {
                    "标题同步失败，已回滚".to_owned()
                } else {
                    format!("标题同步失败，已回滚为「{title}」")
                }
            }
            Self::Interrupted => "请求已被中断".to_owned(),
            Self::StreamBufferFull { .. } => {
                "客户端读得太慢（流的未确认积压超限），请从最后收到的序号续订".to_owned()
            }
        }
    }

    /// store 给的理由（`String`）统一当「server 拒绝」：它们都是业务层的拒绝原因。
    pub fn rejected(detail: impl Into<String>) -> Self {
        Self::Rejected {
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for ResponseError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message())
    }
}

/// 某 agent 声明的 ACP 能力（`Capabilities` 的应答）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentCapabilities {
    pub agent: String,
    pub capabilities: AcpProbeResult,
}

/// 新建 / 分叉出来的线程。只有发起方收到，用来切过去并订阅。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadCreated {
    pub thread_id: String,
    pub thread: ThreadShell,
}

/// 目录浏览结果（供远程 GUI 选路径）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectEntries {
    pub entries: Vec<ProjectEntry>,
    pub truncated: bool,
}

/// worktree 已创建并登记成项目（只发给发起方）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeCreated {
    pub project: Project,
}

/// 改会话标题的应答载荷（只回给发起方）。
///
/// 其它客户端的标题变化走壳流的 `thread.updated`。agent 拒绝改名 / 不支持改名
/// 不再塞进成功载荷：它们走错误通道（[`ResponseError::TitleRolledBack`] /
/// [`ResponseError::Unsupported`]），客户端按 `kind` 分支。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadTitleChanged {
    pub thread_id: String,
    /// agent 规范化后的最终标题（可能被 trim / 截断）。
    pub title: String,
}

/// 一元方法的返回值联合（每种方法只产生其一）。
///
/// 用相邻标记（`type` + `value`）而不是内部标记：返回值里有列表与结构体两种形状，
/// 内部标记只对 map 形状成立。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum ResponseValue {
    Auth(AuthResult),
    /// 已登记的客户端（含已撤销的，便于看出「谁曾经连过」）。
    Clients(Vec<ClientSummary>),
    /// `/agents` 的应答：只是当前一份拷贝，**不要**拿它覆盖配置流的状态
    /// （配置流才是唯一权威来源，两者走不同队列可能乱序）。
    Agents(Vec<AgentProvider>),
    Capabilities(AgentCapabilities),
    AgentSessions(Vec<DiscoveredAgentSession>),
    Threads(Vec<ThreadShell>),
    ThreadCreated(ThreadCreated),
    Imported(Vec<ImportedThread>),
    Projects(Vec<Project>),
    ProjectEntries(ProjectEntries),
    WorktreeCreated(WorktreeCreated),
    ThreadTitleChanged(ThreadTitleChanged),
    /// `SettingsGet` 的应答：请求的顶层键 → 值。
    Settings(serde_json::Value),
}

impl ClientFrame {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("协议消息可序列化")
    }

    pub fn from_json(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }
}

impl ServerFrame {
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
/// v3：连接层改版（请求/应答与事件分离、线程订阅、每连接有界发送队列）。
/// v4：对齐 t3code 的「应用事件日志 + 按游标订阅」——`ClientMethod::SubscribeShell` /
/// `SubscribeThread` 取代 `ThreadOpen` 与全局事件广播，流项带序号与快照，
/// 客户端用 `after_sequence` 续传，server 重放不了就回 `snapshot-required`。
/// v5：请求载荷结构化——`ClientMethod` 改为相邻标记（`method` + `payload`），
/// 每个方法的载荷是其 `XxxRequest` 结构，`aacode_rpc::Method` 据此绑定请求与应答类型。
/// v6：server 配置增加用户设置子集（`ServerConfig.settings` / `settings_updated`），
/// 用来下发按 agent 的默认模型。只加字段与一种事件，旧客户端解新 Snapshot 不受影响。
/// v7：新增 `ThreadContinue`（跨 agent 用 handoff 新建线程）与
/// `ThreadShell.parent`（fork / handoff 的来源）。只加方法、字段与可选值。
/// v8：server 设置增加 `favorites`，并新增 `FavoriteModelsSet` 写回收藏
/// （`settings_updated` 通道早就存在，这次才有了运行时发送方）。
/// v9：新增通用 `SettingsGet` / `SettingsSet`，按顶层键读写 server 设置；
/// `FavoriteModelsSet` 保留为快捷方法。只加方法/变体，旧客户端忽略即可。
/// v10：客户端帧改成带 `frame` 标记的 [`ClientFrame`]，新增 RPC 级控制帧
/// `interrupt` / `ack` / `ping`，server 增加 [`ServerFrame::Pong`] 与
/// [`ResponseError::Interrupted`]。客户端帧的 wire 形态变了，下限一起抬到 v10。
/// v11：订阅的结束统一走 `Interrupt`（删掉业务方法 `Unsubscribe`），server 新增
/// [`ServerFrame::StreamEnd`] 主动宣布流终态；失败类型按方法绑定（wire 仍是扁平
/// `kind`，见 `aacode_rpc::errors`）。方法与帧都变了，下限抬到 v11。
/// v12：`StreamEnd` 带上作用域，并新增 [`ResponseError::StreamBufferFull`]——慢订阅
/// 只结束该流（对齐 t3code 的缓冲预算），不再摘整条连接。帧形状变了，抬到 v12。
/// v13：模型改成线程级领域字段——`ThreadShell.model_selection`（对齐 t3code
/// `ThreadShell.modelSelection`），建线程请求带 `model_selection`，`Prompt` 不再
/// 携带模型；新增 `ThreadModelSelectionSet` 与 [`ResponseError::InvalidParams`]。
/// 请求/应答形状变了，抬到 v13。
/// v14：server 配置对齐 t3code 的 `ServerConfig`——新增 `environment` / `auth` / `cwd` /
/// `hostname`，`agents` 改名 `providers`；探测事件改名 `provider_statuses`。
/// `ServerDescriptor` 拆出 `ExecutionEnvironmentDescriptor`（wire 仍是平铺字段），
/// 其身份字段 `server_id` 改名 `environment_id`。抬到 v14。
/// v15：认证描述对齐 t3code 的 `ServerAuthDescriptor`——`auth` 从裸策略变成
/// `{policy, bootstrap_methods, session_methods, session_cookie_name}`，
/// 策略取值改 kebab-case（`loopback` → `loopback-browser`）并新增 `unsafe-no-auth`；
/// 新增浏览器 Cookie 会话端点。`ServerDescriptor` / `ServerConfig` 形状变了，抬到 v15。
pub const PROTOCOL_VERSION: u32 = 16;

/// 客户端支持的最低协议版本（含）。
///
/// 用区间而不是等值判断：只要协议改动是向后兼容的（加字段、加可选消息），
/// 就把上限抬高，旧 server 仍可被新客户端连接，不必把所有旧版本一起踢掉。
/// v4 换了帧格式与订阅模型，下限跟着抬到 v4；v5 换了方法请求的 wire 形态，抬到 v5；
/// v10 换了客户端帧的 wire 形态，抬到 v10；v11 删了 `Unsubscribe`、新增流终态帧，
/// 抬到 v11；v12 给流终态加作用域与「缓冲满」失败，抬到 v12；v13 换了模型相关请求的
/// 形状并新增线程级模型命令，抬到 v13；v14 换了 `ServerConfig` 的形状与事件名，抬到 v14；
/// v15 换了 `auth` 的形状与策略取值，抬到 v15。
pub const SUPPORTED_PROTOCOL_MIN: u32 = 16;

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

/// 认证强度由 server 的监听方式（以及显式开关）决定，不由客户端类型决定（ADR 0006）。
///
/// 对齐 t3code `ServerAuthPolicy`（连 wire 取值都一致，kebab-case）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServerAuthPolicy {
    /// 桌面端拉起、只监听 loopback 的 server：客户端出示引导文件里的本机凭据，
    /// 用户零输入（R1）。不接受无凭据连接（防同机浏览器里的页面直连 loopback）。
    DesktopManagedLocal,
    /// 用户自己起、只监听 loopback 的 server：loopback 对端免凭据（地址即信任）。
    LoopbackBrowser,
    /// 监听非 loopback 地址：首次必须用一次性配对码，之后出示每客户端凭据（R2/R3）。
    #[default]
    RemoteReachable,
    /// 显式关闭认证（`--unsafe-no-auth`）：任何能连上来的客户端都直接拿到全部权限。
    /// 只用于开发 / 完全封闭的环境，启动时会打印警告。
    UnsafeNoAuth,
}

impl ServerAuthPolicy {
    /// 是否要求凭据（本机两档免人工输入，但仍按各自规则认证）。
    pub fn pairing_required(&self) -> bool {
        matches!(self, Self::RemoteReachable)
    }

    /// loopback 对端在没有凭据时是否直接放行（只在本机监听时为真）。
    pub fn trusts_loopback(&self) -> bool {
        matches!(self, Self::LoopbackBrowser)
    }

    /// 本次连接是否需要认证。`UnsafeNoAuth` 时所有凭据判定都被跳过。
    pub fn requires_auth(&self) -> bool {
        !matches!(self, Self::UnsafeNoAuth)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::DesktopManagedLocal => "desktop-managed-local",
            Self::LoopbackBrowser => "loopback-browser",
            Self::RemoteReachable => "remote-reachable",
            Self::UnsafeNoAuth => "unsafe-no-auth",
        }
    }
}

/// 客户端可以用哪种方式获得第一份凭据（对齐 t3code `ServerAuthBootstrapMethod`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServerAuthBootstrapMethod {
    /// 同机桌面端读引导文件里的本机凭据，用户零输入（R1）。
    DesktopBootstrap,
    /// 一次性配对码（R3）。
    OneTimeToken,
}

/// 认证成功之后的会话方式（对齐 t3code `ServerAuthSessionMethod`）。
///
/// 只声明**确实实现了**的方式：我们不支持 DPoP，就不出现在列表里。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServerAuthSessionMethod {
    /// 浏览器：用凭据换一个 HttpOnly 会话 Cookie，之后连接自动带上它（R11）。
    BrowserSessionCookie,
    /// 每客户端凭据放在 `Auth.credential` 里（桌面、CLI、浏览器兜底）。
    BearerAccessToken,
}

/// server 的认证描述：策略 + 可用的凭据获取 / 会话方式（对齐 t3code `ServerAuthDescriptor`）。
///
/// 客户端据此决定交互：要不要配对的、能不能走 Cookie 会话。不声明权限范围
/// （scopes / DPoP）：aacode 的凭据就是「这个客户端」，没有更细的授权模型。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ServerAuthDescriptor {
    pub policy: ServerAuthPolicy,
    /// 可以拿到第一份凭据的方式；`UnsafeNoAuth` 时为空。
    #[serde(default)]
    pub bootstrap_methods: Vec<ServerAuthBootstrapMethod>,
    /// 认证后的会话方式；`UnsafeNoAuth` 时为空。
    #[serde(default)]
    pub session_methods: Vec<ServerAuthSessionMethod>,
    /// 浏览器会话 Cookie 名（带端口，避免同机多个 server 互相覆盖）。
    ///
    /// 与 t3code 的差异：它恒有名字；我们不启用 Cookie 会话时留 `None`，
    /// 免得声明一个用不上的名字。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_cookie_name: Option<String>,
}

impl ServerAuthDescriptor {
    /// 是否声明了某种会话方式。
    pub fn supports(&self, method: ServerAuthSessionMethod) -> bool {
        self.session_methods.contains(&method)
    }
}

/// 环境描述：server 跑在哪里（对齐 t3code `ExecutionEnvironmentDescriptor`）。
///
/// 不带认证策略：未认证的客户端也能拿到它，`auth` 单独一层。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ExecutionEnvironmentDescriptor {
    pub environment_id: String,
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
}

/// 未认证的 server 描述（GET /environment）。
///
/// 由环境描述 + 认证策略组成；wire 上仍是平铺字段（`environment` 用 `flatten`），
/// 兼容既有客户端读取 `label` / `version` 等字段。
///
/// 不声明「server 支持哪些能力」：fork / 导入 / steering 都由具体 agent 决定，
/// 客户端按 `AcpProbeResult` 逐 agent 降级。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerDescriptor {
    #[serde(flatten)]
    pub environment: ExecutionEnvironmentDescriptor,
    /// 认证描述：客户端据此决定「要不要先配对」「能不能走 Cookie 会话」。
    pub auth: ServerAuthDescriptor,
}

/// 同机 server 的免配对码引导信息（server 写文件，GUI 读取）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LocalBootstrap {
    pub environment_id: String,
    /// 实际监听的本机地址（含端口），避免连错端口上的其它服务。
    pub host: String,
    pub token: String,
    /// 该 server 进程的 pid：dev 用来停掉旧实例、以及显示「连的是哪一个」。
    /// 老文件没有这个字段，按 None 处理。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// 当前的一次性配对码（只有桌面端拉起的本机 server 才写）。
    ///
    /// 本机浏览器也要凭据（`DesktopManagedLocal` 不信任 loopback），桌面端据此
    /// 打印 `http://host/#token=CODE`，打开即完成配对，不用手抄终端里的码。
    pub pairing_code: Option<String>,
}

// ─────────────────────────────────────────────────────────────────────────────
// 连接诊断（对齐 t3code `ConnectionAttemptError` / `diagnosis` 的输入类型）。
// 定义在 contracts 让 transport 与 connection 共用，避免 crate 反向依赖。

/// 连接链路上的一跳（对齐 t3code `ConnectionHop`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionHop {
    Device,
    Relay,
    Tunnel,
    Server,
}

/// 连接走法（对齐 t3code `ConnectionAttemptError.via`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionVia {
    Relay,
    Direct,
}

/// 失败原因（对齐 t3code `ConnectionTransientError.reason` /
/// `ConnectionBlockedError.reason` 的并集）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailureReason {
    Network,
    Timeout,
    Transport,
    EndpointUnavailable,
    RelayUnavailable,
    RemoteUnavailable,
    SessionPending,
    ApprovalPending,
    Authentication,
    Configuration,
    Permission,
    Unsupported,
    /// 未归类的失败（保留 detail 原文）。
    Unknown,
}

/// 失败的具体成因（对齐 t3code `ConnectionFailureCause`）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureCause {
    TunnelDown,
    OriginUnreachable,
    Dns,
    Tls,
    Refused,
    Timeout,
    InvalidResponse,
    Unknown,
    ClockSkew,
    NotLinked,
    RelayError,
    TunnelPending,
    TunnelNotEnabled,
    ApprovalPending,
}

/// 结构化连接失败：分类 + 人类可读详情 + 可选的链路定位信息。
///
/// 对齐 t3code `ConnectionAttemptError`：hop/via/failure_cause/http_status
/// 在错误产生处尽量填写；无数据源时保留 None（类型与 t3code 同构）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ConnectFailure {
    pub reason: FailureReason,
    pub detail: String,
    pub hop: Option<ConnectionHop>,
    pub via: Option<ConnectionVia>,
    pub failure_cause: Option<FailureCause>,
    pub http_status: Option<u16>,
}

impl ConnectFailure {
    pub fn new(reason: FailureReason, detail: impl Into<String>) -> Self {
        Self {
            reason,
            detail: detail.into(),
            hop: None,
            via: None,
            failure_cause: None,
            http_status: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ModelSelection, AuthFailure, ClientFrame, ClientMethod, FavoriteModel,
        FavoriteModelsSetRequest, ServerAuthBootstrapMethod, ServerAuthDescriptor,
        ServerAuthPolicy, ServerAuthSessionMethod, ServerChannel, ServerConfigItem,
        ServerDescriptor, ServerSettings, ServerFrame, ThreadSetTitleRequest, compare_versions,
        protocol_compatible,
    };

    fn descriptor_json() -> serde_json::Value {
        serde_json::json!({
            "environment_id": "s",
            "label": "l",
            "platform": "linux",
            "version": "2027.11.5",
            "protocol_version": 2,
            "auth": {
                "policy": "remote-reachable",
                "bootstrap_methods": ["one-time-token"],
                "session_methods": ["browser-session-cookie", "bearer-access-token"],
                "session_cookie_name": "aacode_session_19999",
            },
        })
    }

    /// 不带 channel 的老描述按 stable 解析，避免握手直接失败。
    #[test]
    fn missing_channel_defaults_to_stable() {
        let descriptor: ServerDescriptor = serde_json::from_value(descriptor_json()).unwrap();
        assert_eq!(descriptor.environment.channel, ServerChannel::Stable);
        assert_eq!(descriptor.auth.policy, ServerAuthPolicy::RemoteReachable);
        assert_eq!(
            descriptor.auth.bootstrap_methods,
            [ServerAuthBootstrapMethod::OneTimeToken]
        );
        assert!(descriptor.auth.supports(ServerAuthSessionMethod::BrowserSessionCookie));
        assert_eq!(
            descriptor.auth.session_cookie_name.as_deref(),
            Some("aacode_session_19999")
        );
    }

    /// 无认证模式不声明任何引导 / 会话方式，也不该带一个用不上的 Cookie 名。
    #[test]
    fn unsafe_no_auth_declares_no_method() {
        let auth = ServerAuthDescriptor {
            policy: ServerAuthPolicy::UnsafeNoAuth,
            ..Default::default()
        };
        assert!(!auth.policy.requires_auth());
        assert!(!auth.policy.pairing_required());
        assert!(auth.session_methods.is_empty());
        assert!(auth.session_cookie_name.is_none());
        let json = serde_json::to_value(&auth).unwrap();
        assert!(json.get("session_cookie_name").is_none(), "{json}");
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

    /// v5 的 wire 形态：方法名在 `method`，载荷嵌套在 `payload`；无载荷方法只有方法名。
    #[test]
    fn client_method_wire_shape_is_adjacent_tagged() {
        let request = ClientFrame::request(
            7,
            ClientMethod::ThreadSetTitle(ThreadSetTitleRequest {
                thread_id: "t1".to_owned(),
                title: "新标题".to_owned(),
            }),
        );
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            serde_json::json!({
                "frame": "request",
                "request_id": 7,
                "method": {
                    "method": "thread_set_title",
                    "payload": { "thread_id": "t1", "title": "新标题" }
                }
            })
        );

        // 无载荷方法没有 `payload` 字段。
        assert_eq!(
            serde_json::to_value(ClientMethod::ClientList).unwrap(),
            serde_json::json!({ "method": "client_list" })
        );
    }

    /// v10 的控制帧：中断、累计确认与心跳各有自己的标记，不混进方法调用。
    #[test]
    fn client_control_frames_are_tagged() {
        assert_eq!(
            serde_json::to_value(ClientFrame::Interrupt { request_id: 9 }).unwrap(),
            serde_json::json!({ "frame": "interrupt", "request_id": 9 })
        );
        assert_eq!(
            serde_json::to_value(ClientFrame::Ack {
                stream: 3,
                through: 42
            })
            .unwrap(),
            serde_json::json!({ "frame": "ack", "stream": 3, "through": 42 })
        );
        assert_eq!(
            serde_json::to_value(ClientFrame::Ping).unwrap(),
            serde_json::json!({ "frame": "ping" })
        );

        // 反序列化认同一种形状。
        let text =
            r#"{"frame":"request","request_id":1,"method":{"method":"prompt","payload":{"thread_id":"t1","text":"hi","steer":true,"model":null}}}"#;
        match ClientFrame::from_json(text).expect("wire 可解析") {
            ClientFrame::Request {
                request_id,
                method: ClientMethod::Prompt(request),
            } => {
                assert_eq!(request_id, 1);
                assert_eq!(request.thread_id, "t1");
            }
            other => panic!("应解出 Prompt：{other:?}"),
        }
    }

    /// v12 的流终态：自带作用域；正常结束不带 `error`，失败结束带错误分类。
    #[test]
    fn stream_end_is_a_typed_terminal() {
        assert_eq!(
            serde_json::to_value(ServerFrame::StreamEnd {
                request_id: 4,
                scope: super::StreamScope::Thread {
                    thread_id: "t1".into()
                },
                error: None,
            })
            .unwrap(),
            serde_json::json!({
                "frame": "stream_end",
                "request_id": 4,
                "scope": { "scope": "thread", "thread_id": "t1" }
            })
        );
        assert_eq!(
            serde_json::to_value(ServerFrame::StreamEnd {
                request_id: 4,
                scope: super::StreamScope::Shell,
                error: Some(super::ResponseError::StreamBufferFull { resume_after: 7 }),
            })
            .unwrap(),
            serde_json::json!({
                "frame": "stream_end",
                "request_id": 4,
                "scope": { "scope": "shell" },
                "error": { "kind": "stream_buffer_full", "resume_after": 7 }
            })
        );
    }

    /// 设置整份覆盖事件：`kind` 是 `settings_updated`，载荷是完整的 `settings`。
    #[test]
    fn settings_updated_replaces_wholesale() {
        let settings = ServerSettings {
            default_models: vec![ModelSelection {
                agent_id: "opencode".into(),
                model: "gpt-5".into(),
                options: Vec::new(),
            }],
            favorites: vec![FavoriteModel {
                agent: "opencode".into(),
                model: "gpt-5".into(),
            }],
        };
        assert_eq!(
            serde_json::to_value(ServerConfigItem::SettingsUpdated {
                settings: settings.clone()
            })
            .unwrap(),
            serde_json::json!({
                "kind": "settings_updated",
                "settings": {
                    "default_models": [
                        { "agent_id": "opencode", "model": "gpt-5" }
                    ],
                    "favorites": [
                        { "agent": "opencode", "model": "gpt-5" }
                    ]
                }
            })
        );
        assert_eq!(settings.default_model("opencode"), Some("gpt-5"));
        assert_eq!(settings.default_model("codex"), None);
        assert!(settings.is_favorite("opencode", "gpt-5"));
        assert!(!settings.is_favorite("codex", "gpt-5"));
    }

    /// 收藏写接口：全量替换，wire 上是 `favorite_models_set` + `payload.favorites`。
    #[test]
    fn favorite_models_set_is_full_replacement() {
        let method = ClientMethod::FavoriteModelsSet(FavoriteModelsSetRequest {
            favorites: vec![FavoriteModel {
                agent: "codex".into(),
                model: "o3".into(),
            }],
        });
        let value = serde_json::to_value(&method).unwrap();
        assert_eq!(
            value,
            serde_json::json!({
                "method": "favorite_models_set",
                "payload": {
                    "favorites": [{ "agent": "codex", "model": "o3" }]
                }
            })
        );
        let ClientMethod::FavoriteModelsSet(request) = method else {
            panic!("应解出 FavoriteModelsSet");
        };
        assert_eq!(request.favorites[0].model, "o3");
    }

    /// 设置子集是加法：没带 `settings` 的 Snapshot 按空设置解析。
    #[test]
    fn snapshot_without_settings_is_empty() {
        let config: super::ServerConfig = serde_json::from_value(serde_json::json!({
            "environment": {
                "environment_id": "s1",
                "label": "dev",
                "platform": "linux",
                "version": "2027.11.5",
                "protocol_version": 2
            },
            "auth": {
                "policy": "loopback-browser",
                "bootstrap_methods": ["one-time-token"],
                "session_methods": ["browser-session-cookie", "bearer-access-token"],
                "session_cookie_name": "aacode_session_19999"
            },
            "cwd": "/tmp",
            "hostname": "dev",
            "providers": []
        }))
        .unwrap();
        assert_eq!(config.settings, ServerSettings::default());
    }

    /// 旧 `projects.json` 没有 `opened`：按「打开」解析，不能让侧边栏空掉。
    #[test]
    fn project_without_opened_field_is_open() {
        let project: super::Project = serde_json::from_value(serde_json::json!({
            "id": "p1",
            "path": "/tmp/p1",
            "title": "p1",
            "created_at": "0"
        }))
        .unwrap();
        assert!(project.opened);
    }
}
