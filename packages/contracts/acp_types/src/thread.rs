//! 线程领域类型：线程壳、工作态、父子关系与导入结果。
//!
//! 与 `entries` 的分工：`entries` 是线程里的对话内容投影，这里只放「线程是什么」的
//! 元信息（列表、切换、状态展示用）。

use agent_client_protocol_schema::v2 as acp;

use crate::ModelSelection;

/// 线程与父线程的关系。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadRelation {
    /// 普通 fork：同 agent，由 ACP `session/fork` 分出来。
    Fork,
    /// 跨 agent 继续：新建线程，父线程历史以 handoff 文本注入第一条 prompt。
    Handoff,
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
