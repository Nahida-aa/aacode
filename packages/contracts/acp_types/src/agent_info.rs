//! 多 agent 的共享领域类型：协议层直接复用，不给每个 agent 写分支。

use agent_client_protocol_schema::v2 as acp;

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

/// `settings.jsonc` 的 `agent_provider_instances` 段里的一条 agent provider 实例：
/// server 侧的唯一来源。
///
/// 只放用户显式配置的实例；PATH 探测 / 默认值只是运行态兜底，不落盘。
/// 兼容旧写法（只有 `id` / `command` / `args`）：字段缺省时按 `custom` 处理。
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

impl Default for AgentProviderInstance {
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

impl AgentProviderInstance {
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

/// 线程与父线程的关系。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadRelation {
    /// 普通 fork：同 agent，由 ACP `session/fork` 分出来。
    Fork,
    /// 跨 agent 继续：新建线程，父线程历史以 handoff 文本注入第一条 prompt。
    Handoff,
}

/// 一次模型选择：agent（provider 实例）+ 模型 + 一并应用的其它 config 选项。
///
/// 命名对齐 t3code `ModelSelection { instanceId, model, options }`：我们的 `agent_id`
/// 就是它的 `instanceId`（见 [`ThreadShell::agent_id`]）。它是**领域字段**，不是
/// config option 的投影——线程壳、建线程请求、设置里的默认模型都用这一份类型。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModelSelection {
    /// provider 实例 id（对外叫 agent_id，与 [`ThreadShell::agent_id`] 一致）。
    pub agent_id: String,
    /// 模型 id（即 ACP `session/set_config_option` 的 value）。
    pub model: String,
    /// 同一次选择里要一起应用的其它 config 选项（思考等级等）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<crate::ConfigOptionChoice>,
}

impl ModelSelection {
    /// 只要模型本身的选择（不带其它 config 选项）。
    pub fn new(agent_id: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            model: model.into(),
            options: Vec::new(),
        }
    }
}

/// 父线程：本线程从哪个线程分出来。
///
/// 命名对齐 t3code 的 `parentThreadId` + `relationshipToParent`；
/// 不用 `origin`（仓库里已被 git 远端语义占用）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ParentThread {
    pub thread_id: String,
    pub relation: ThreadRelation,
}

impl ThreadShell {
    /// 是否为「草稿线程」（还没连上 agent session 的新线程，`session_id == None`）。
    ///
    /// 注意与「消息草稿」区分，两者是正交概念：
    /// - 草稿线程：线程级属性（session_id 为空），由 ThreadShell 表达；
    /// - 消息草稿：用户输入框里还没发送的文本，属于 ThreadPanel，任何线程都可能有。
    ///   草稿线程可以没有输入，真实线程也可以有未发送的消息草稿。
    ///
    /// 对齐 Zed `ThreadShell::is_draft()`；用 `is_draft_thread` 命名避免混淆。
    pub fn is_draft_thread(&self) -> bool {
        self.session_id.is_none()
    }
}

/// 线程待处理请求的摘要（对齐 t3code `PendingRuntimeRequestSummary`）。
/// 只放展示/路由需要的元数据；完整 prompt 走 ThreadEvent，不下发到 ThreadShell。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PendingRequestSummary {
    /// 请求 id（决策路由用）。
    pub id: String,
    /// `approval` / `input` / `auth_refresh`。
    pub kind: String,
    /// false = 异步问题：run 继续跑，同时等用户回答。
    #[serde(default)]
    pub blocking: bool,
    /// 请求创建时间（unix 秒）。
    pub created_at: String,
}

/// 线程工作态（对齐 t3code `SidebarThreadStatus` / Zed 线程状态）。
/// 由 server 根据 ACP 事件维护并随 `ThreadShell` 下发，客户端只渲染。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadStatus {
    Approval,
    Input,
    Request,
    Preparing,
    Working,
    Waiting,
    Failed,
    Limited,
    #[default]
    Ready,
}

/// 当前活动 run 的状态（对齐 t3code `activityRunStatus`：只含 4 个活跃阶段）。
/// 与 `ThreadStatus`（最近一次 run 的最终结果）正交：
/// 一个线程可以有多个 run，activity 表示"现在有没有在跑、跑到哪一步了"。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityRunStatus {
    /// 准备工作区 / 环境（对应 workspace preparation）。
    Preparing,
    /// 已开始、正在初始化 provider session。
    Starting,
    /// agent 正在执行（prompt 已发出）。
    Running,
    /// 等待用户输入 / 工具批准。
    Waiting,
}

/// 会话摘要：client 列会话/切换会话用的元信息。
/// 导入的会话 `archived = true`（对齐 Zed），与当前活跃会话分开呈现。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ThreadShell {
    pub thread_id: String,
    /// 所属项目（命名后的工作目录）。每个线程必有项目（导入/空窗口人为构造除外）。
    pub project_id: String,
    /// agent（provider 实例）的 session id（ACP 原生类型）；`None` = 草稿态。
    pub session_id: Option<acp::SessionId>,
    /// provider 实例 id（对外叫 agent_id，与 ModelSelection.agent_id 一致）。
    pub agent_id: String,
    /// 线程自己的模型选择（对齐 t3code `ThreadShell.modelSelection`）。
    ///
    /// 它由 server 维护并随线程壳下发：用户点选、agent 确认当前模型时都会更新。
    /// `None` = 还没确定（草稿线程，或 agent 尚未上报当前模型）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_selection: Option<ModelSelection>,
    pub cwd: String,
    pub title: Option<String>,
    /// agent 报告的最近活跃时间（RFC3339），用于 Zed 式相对时间显示。
    pub updated_at: Option<String>,
    pub archived: bool,
    /// 线程工作态（最近一次 run 的最终结果，服务端根据 ACP 事件维护并下发）。
    #[serde(default)]
    pub status: ThreadStatus,
    /// 当前活动 run 的状态（对齐 t3code `activityRunStatus`；无活动 run 时为 None）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_run_status: Option<ActivityRunStatus>,
    /// 当前工作态的开始时间（unix 秒，server 下发；客户端据此算持续时间）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_started_at: Option<String>,
    /// 待处理请求摘要（对齐 t3code `pendingRuntimeRequest`）。
    /// 与 status 正交：一个 run 可以还在 running，同时等待用户回答。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_request: Option<PendingRequestSummary>,
    /// 父线程（fork / handoff 的来源）；独立新建的线程为 `None`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<ParentThread>,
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
pub struct ImportedThread {
    pub agent: String,
    pub agent_session_id: String,
    pub thread_id: String,
    pub cwd: String,
    pub title: Option<String>,
}

/// agent 声明的一个可选模型（来自 config option category="model" 的 select）。
/// 只存协议给的事实，不推断、不伪造。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentModelInfo {
    /// 模型 ID（传给 set_config_option 的 value）。
    pub value: String,
    /// UI 显示名。
    pub name: String,
    /// ACP select option 的 description（agent 下发的模型说明）。
    pub description: Option<String>,
    /// ACP `_meta`：agent 附带的额外元数据，原样保留不解释。
    pub meta: Option<serde_json::Map<String, serde_json::Value>>,
}

/// category="model" 的 select：当前值 + 候选项（ACP `SessionConfigKind::Select` 同构）。
/// `current` 是 select 级属性，故不放进每个 `AgentModelInfo`。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ModelSelect {
    /// ACP 原生 value id（schema v2 `SessionConfigValueId`），serde 透明为字符串。
    pub current_value: Option<crate::SessionConfigValueIdV2>,
    pub options: Vec<AgentModelInfo>,
}

impl Default for ModelSelect {
    fn default() -> Self {
        Self {
            current_value: None,
            options: Vec::new(),
        }
    }
}

/// 一次 probe 拿到的 initialize 响应原文，按协议版本区分。
/// 显式 tag 而非 untagged：v1/v2 的 InitializeResponse 字段高度重叠，
/// untagged 会误判版本；V1/V2 变体直接保留协议原生类型，协议升级自动跟进。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AcpInitializeResponse {
    V1(crate::V1InitializeResponse),
    V2(crate::V2InitializeResponse),
}

/// 一次 probe 拿到的 session/new 响应。
///
/// 用自定义结构而不是协议 typed 类型：协议 crate 的 `NewSessionResponse`
/// 没有 `#[serde(flatten)]`，会静默丢弃 agent 的私有扩展字段（如 codebuddy
/// 顶层返回的 `models.availableModels`，含每个模型的 `_meta`/`effortOptions`）。
/// 这里把标准字段显式列出，其余全部收进 `extra` 原样保留。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewSessionResponse {
    /// session id（v1/v2 都是顶层 `sessionId`）。
    pub session_id: String,
    /// ACP `_meta`（标准字段）。
    #[serde(default, rename = "_meta")]
    pub meta: Option<crate::Meta>,
    /// 其余字段原样保留：`modes` / `configOptions` / `availableCommands`，
    /// 以及 agent 私有扩展（如 codebuddy 的 `models`）。
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for NewSessionResponse {
    fn default() -> Self {
        Self {
            session_id: String::new(),
            meta: None,
            extra: serde_json::Map::new(),
        }
    }
}

/// session 级能力视图：只持有 initialize 响应引用，直接读协议原生字段。
#[derive(Debug, Clone, Copy)]
pub struct AcpSessionCapabilitiesView<'a>(&'a AcpInitializeResponse);

impl AcpSessionCapabilitiesView<'_> {
    /// `session/load`：v1 读顶层 `loadSession` bool；v2 以 `capabilities.session` 存在为准。
    pub fn load(self) -> bool {
        match self.0 {
            AcpInitializeResponse::V1(init) => init.agent_capabilities.load_session,
            AcpInitializeResponse::V2(init) => init.capabilities.session.is_some(),
        }
    }

    /// `session/list`：v1 读 `sessionCapabilities.list`；v2 属 session baseline。
    pub fn list(self) -> bool {
        match self.0 {
            AcpInitializeResponse::V1(init) => init.agent_capabilities.session_capabilities.list.is_some(),
            AcpInitializeResponse::V2(init) => init.capabilities.session.is_some(),
        }
    }

    /// `session/resume`：v1 读 `sessionCapabilities.resume`；v2 属 session baseline。
    pub fn resume(self) -> bool {
        match self.0 {
            AcpInitializeResponse::V1(init) => init.agent_capabilities.session_capabilities.resume.is_some(),
            AcpInitializeResponse::V2(init) => init.capabilities.session.is_some(),
        }
    }

    /// `session/close`：v1 读 `sessionCapabilities.close`；v2 属 session baseline。
    pub fn close(self) -> bool {
        match self.0 {
            AcpInitializeResponse::V1(init) => init.agent_capabilities.session_capabilities.close.is_some(),
            AcpInitializeResponse::V2(init) => init.capabilities.session.is_some(),
        }
    }

    /// `session/delete`：v1/v2 均读各自的 `delete` 子能力。
    pub fn delete(self) -> bool {
        match self.0 {
            AcpInitializeResponse::V1(init) => init.agent_capabilities.session_capabilities.delete.is_some(),
            AcpInitializeResponse::V2(init) => init
                .capabilities
                .session
                .as_ref()
                .is_some_and(|session| session.delete.is_some()),
        }
    }

    /// `session/fork`：v1/v2 均读各自的 `fork` 子能力（unstable）。
    pub fn fork(self) -> bool {
        match self.0 {
            AcpInitializeResponse::V1(init) => init.agent_capabilities.session_capabilities.fork.is_some(),
            AcpInitializeResponse::V2(init) => init
                .capabilities
                .session
                .as_ref()
                .is_some_and(|session| session.fork.is_some()),
        }
    }

    /// `session/set_title`：v2 读 `SessionCapabilities.title`（Some 即支持）；v1 无此能力。
    pub fn set_title(self) -> bool {
        match self.0 {
            AcpInitializeResponse::V1(_) => false,
            AcpInitializeResponse::V2(init) => init
                .capabilities
                .session
                .as_ref()
                .is_some_and(|session| session.title.is_some()),
        }
    }
}

/// agent 级能力视图：只持有 initialize 响应引用，直接读协议原生字段。
#[derive(Debug, Clone, Copy)]
pub struct AcpAgentCapabilitiesView<'a>(&'a AcpInitializeResponse);

impl<'a> AcpAgentCapabilitiesView<'a> {
    /// 协议原生的 `_meta`（v1/v2 `AgentCapabilities.meta` 同型，均为 `serde_json::Map`）。
    pub fn meta(self) -> Option<&'a crate::Meta> {
        match self.0 {
            AcpInitializeResponse::V1(init) => init.agent_capabilities.meta.as_ref(),
            AcpInitializeResponse::V2(init) => init.capabilities.meta.as_ref(),
        }
    }

    /// 协议原生的 providers 能力声明（v2 `AgentCapabilities.providers`，unstable；v1 返回 None）。
    pub fn providers(self) -> Option<&'a crate::V2ProvidersCapabilities> {
        match self.0 {
            AcpInitializeResponse::V1(_) => None,
            AcpInitializeResponse::V2(init) => init.capabilities.providers.as_ref(),
        }
    }

    /// session 相关能力（load/list/resume/close/delete/fork）。
    pub fn session(self) -> AcpSessionCapabilitiesView<'a> {
        AcpSessionCapabilitiesView(self.0)
    }
}

impl AcpInitializeResponse {
    /// agent 级能力入口（providers、session 等）。
    pub fn capabilities(&self) -> AcpAgentCapabilitiesView<'_> {
        AcpAgentCapabilitiesView(self)
    }

    /// 本次 probe 协商到的协议版本（直接读 initialize 响应原生字段）。
    pub fn protocol_version(&self) -> crate::ProtocolVersion {
        match self {
            Self::V1(init) => init.protocol_version,
            Self::V2(init) => init.protocol_version,
        }
    }

    /// agent 自报版本（v1 `agentInfo.version`，v2 `info.version`；v1 缺省时为 None）。
    pub fn agent_version(&self) -> Option<&str> {
        match self {
            Self::V1(init) => init.agent_info.as_ref().map(|info| info.version.as_str()),
            Self::V2(init) => Some(init.info.version.as_str()),
        }
    }
}

/// 一次 probe 的配置/目录结果（对应 T3 AcpRegistryProbeResult 中有协议意义的部分）。
///
/// `models` 来自一次探测 session 的 configOptions（category="model"），
/// 为空表示 agent 没声明模型选择，不代表没有模型。
/// `models_discovered_from_select` 标记模型列表是否来自 configOptions 的 model select。
/// `model_options` 是每个模型各自的 config options（如 thought_level）：
/// agent 只上报当前模型的选项，所以要逐个切换读取；与模型列表分开存储，
/// 因为两者可能独立成功/失败（对齐 t3code 的 inventory/modelOptions 拆分）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AcpProbeResult {
    /// initialize 响应原文（ACP 原生类型，保真；协议升级自动跟进）。
    /// 这是能力的唯一来源：布尔能力位通过 `AcpInitializeResponse` 上的 helper 读取。
    /// V1/V2 显式区分；initialize 探测失败时整个 probe 失败，故此处必填。
    pub initialize_response: crate::AcpInitializeResponse,
    #[serde(default)]
    pub models: ModelSelect,
    /// 模型列表是否来自 configOptions 的 model select。
    #[serde(default)]
    pub models_discovered_from_select: bool,
    /// model id → 该模型专属的 config options。
    #[serde(default)]
    pub model_options: std::collections::BTreeMap<String, Vec<crate::ConfigOption>>,
    /// 探测 session 期间收到的 available_commands_update 里的 commands（ACP 原生类型）。
    /// 只记录协议原始列表，不按 `$` 前缀等私有约定拆分 slash commands / skills。
    #[serde(default)]
    pub available_commands: Vec<crate::V2AvailableCommand>,
    /// session/new 响应原文（raw JSON，保留 agent 私有扩展字段）。
    #[serde(default)]
    pub new_session_response: crate::NewSessionResponse,
}

impl Default for AcpProbeResult {
    fn default() -> Self {
        Self {
            // 真实结果由 probe 写入 initialize 原文；这里的占位仅满足 `..Default::default()`
            // 先填其余字段、随后覆盖 `initialize_response` 的写法。
            initialize_response: crate::AcpInitializeResponse::V2(
                crate::V2InitializeResponse::new(
                    crate::ProtocolVersion::V2,
                    crate::V2Implementation::new("unknown", "unknown"),
                ),
            ),
            models: ModelSelect::default(),
            models_discovered_from_select: false,
            model_options: std::collections::BTreeMap::new(),
            available_commands: Vec::new(),
            new_session_response: crate::NewSessionResponse::default(),
        }
    }
}


#[cfg(test)]
mod model_select_tests {
    use super::*;

    #[test]
    fn model_select_serializes_as_current_value_and_options() {
        let select = ModelSelect {
            current_value: Some("hy4std".into()),
            options: vec![AgentModelInfo {
                value: "hy4std".into(),
                name: "Hy4".into(),
                description: Some("标准模式".into()),
                meta: None,
            }],
        };
        let json = serde_json::to_value(&select).unwrap();
        assert_eq!(json["current_value"], "hy4std");
        assert!(json["options"].is_array());
        assert_eq!(json["options"][0]["value"], "hy4std");
        // current 不在项内（已上移到 select 级）。
        assert!(json["options"][0].get("current").is_none());
    }
}

#[cfg(test)]
mod new_session_response_tests {
    use super::*;

    #[test]
    fn preserves_unknown_extension_fields() {
        let raw = serde_json::json!({
            "sessionId": "s-1",
            "models": { "availableModels": [{ "modelId": "hy4std", "_meta": { "effortOptions": [] } }] },
        });
        let parsed: NewSessionResponse = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(parsed.session_id, "s-1");
        assert!(parsed.extra.contains_key("models"), "未知扩展字段应保留");
        let json = serde_json::to_value(&parsed).unwrap();
        assert_eq!(json["models"][0], raw["models"][0], "round-trip 保真");
    }

    #[test]
    fn probe_result_default_has_new_session_response() {
        let result = AcpProbeResult::default();
        assert_eq!(result.new_session_response, NewSessionResponse::default());
    }
}
