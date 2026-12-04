//! agent 句柄层：一个 agent 进程 + 一张会话表。
//!
//! 术语：一个「agent 句柄」（[`AgentHandle`]）代表一个活着的 agent 进程，
//! 由 [`AgentHandleStore`] 按 agent id 持有；会话通过 [`SessionHandle`] 挂在句柄上。
//!
//! 角色对应（只换叫法，不是新概念）：[`AgentHandle`] ≙ Zed 的 `dyn AgentConnection`
//! （能对 agent 操作，实现不在句柄里）；[`AgentHandleStore`] ≙ `AgentConnectionStore`；
//! [`AgentHandleEntry`] ≙ `AgentConnectionEntry`。
//! 之所以不叫「连接」：这层是引用计数句柄（最后一个 `Arc` 释放即关闭），
//! 而「连接」在 ACP 里已经是 `ConnectionTo` 那个传输对象，两层同名会混。
//!
//! 拓扑提醒：Zed 是 client → agent（连接在 UI 进程里），我们是 client → server → agent
//! （连接在 server 进程，多个客户端共享）。所以这里只做「句柄 / 会话」的分离与路由，
//! 不照搬 Zed 依赖 `Rc` 引用计数的线程生命周期；终止点只有三个：
//! server 主动 `shutdown`、连接（进程）自己退出、条目被移除且最后一个会话结束。
//!
//! 能力快照只在句柄上（`initialize_response`），会话句柄只持句柄引用——
//! 「快照属于活着的进程，不属于会话」（Zed 同款）。

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};

use agent_client_protocol::v1::{ConnectionTo as V1Connection, schema as v1};
use agent_client_protocol::v2::{ActiveSession, ConnectionTo as V2Connection, schema as v2};
use agent_client_protocol::{Agent, BoxFuture, Client, ConnectTo, Error};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{Mutex as AsyncMutex, oneshot, watch};

use acp_types::{
    AcpInitializeResponse, ConfigOption, ConfigOptionChoice,
    PermissionDecision, PermissionPrompt, config_options_from_v2,
};

use crate::elicitation::ElicitationClient;
use crate::permission::PermissionClient;
use crate::session::is_v1_only_message;
use crate::set_title::set_session_title;
use crate::spawn::{AcpAgentSpec, SpawnedAgent};

/// 响应前暂存的条数上限（对齐 Zed 的 1024）。
const MAX_PENDING_UPDATES: usize = 1024;
/// 响应前暂存的字节上限（对齐 Zed 的 16 MiB）。
const MAX_PENDING_BYTES: usize = 16 * 1024 * 1024;

/// 用户输入的一个回合。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptMode {
    /// 立即送入当前回合：ACP 会让 agent hold 并在下一次模型调用前插入（steering）。
    Steer,
    /// 等当前回合 idle 后再发（follow-up）。
    FollowUp,
}

/// 用户输入流的一个回合。`stop` 表示用户要退出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Prompt {
        text: String,
        mode: PromptMode,
        /// 这一回合要用的模型选择（线程壳里的权威值）：会话循环先应用它，
        /// 再发 prompt。`None` = 沿用会话当前模型。
        model_selection: Option<acp_types::ModelSelection>,
    },
    Stop,
}

impl Input {
    pub fn steer(text: impl Into<String>) -> Self {
        Self::Prompt { text: text.into(), mode: PromptMode::Steer, model_selection: None }
    }

    pub fn follow_up(text: impl Into<String>) -> Self {
        Self::Prompt { text: text.into(), mode: PromptMode::FollowUp, model_selection: None }
    }

    /// 给输入附上线程的模型选择（先改 config option，再发 prompt）。
    pub fn with_model_selection(mut self, selection: acp_types::ModelSelection) -> Self {
        if let Self::Prompt { model_selection, .. } = &mut self {
            *model_selection = Some(selection);
        }
        self
    }
}

/// 连接身份 + 启动配置。身份是 agent id（对齐 Zed），cwd 是会话参数，不进身份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentHandleRequest {
    pub agent: String,
    pub spec: AcpAgentSpec,
}

/// 连接协商到的协议版本。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    V1,
    V2,
}

impl Protocol {
    /// 切换用户可见的协议名（日志/错误用）。
    pub fn label(self) -> &'static str {
        match self {
            Self::V1 => "v1",
            Self::V2 => "v2",
        }
    }
}

/// 来自 agent 的会话更新，按协议版本区分（路由与暂存同一份）。
#[derive(Debug, Clone)]
pub enum SessionUpdate {
    V1(v1::SessionNotification),
    V2(v2::UpdateSessionNotification),
}

impl SessionUpdate {
    pub fn session_id(&self) -> String {
        match self {
            Self::V1(notification) => notification.session_id.to_string(),
            Self::V2(notification) => notification.session_id.to_string(),
        }
    }

    /// 子会话公告：返回被公告出来的子会话 id（只有 v2 有）。
    fn announced_child(&self) -> Option<String> {
        match self {
            Self::V1(_) => None,
            Self::V2(notification) => match &notification.update {
                v2::SessionUpdate::SubagentUpdate(update) => Some(update.session_id.to_string()),
                _ => None,
            },
        }
    }
}

/// 句柄表的条目（Zed 叫 `AgentConnectionEntry`）。
pub enum AgentHandleEntry {
    Connecting,
    Connected(Arc<AgentHandle>),
    Error { reason: String },
}

/// 建立连接的方式：生产是 spawn 子进程；测试注入进程内 `Channel`。
pub type Connector =
    Arc<dyn Fn(AgentHandleRequest) -> BoxFuture<'static, Result<Arc<AgentHandle>, String>> + Send + Sync>;

/// 句柄表：键 = agent id（对齐 Zed，不含 cwd、不含 env）。
pub struct AgentHandleStore {
    entries: Mutex<HashMap<String, Arc<HandleSlot>>>,
    connector: Connector,
}

struct HandleSlot {
    /// 槽内加锁：发起者在持锁期间完成 spawn + initialize，排队者拿到的就是结果。
    entry: AsyncMutex<AgentHandleEntry>,
}

impl Default for HandleSlot {
    fn default() -> Self {
        Self { entry: AsyncMutex::new(AgentHandleEntry::Connecting) }
    }
}

impl Default for AgentHandleStore {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentHandleStore {
    pub fn new() -> Self {
        Self::with_connector(Arc::new(|request| Box::pin(AgentHandle::spawn(request))))
    }

    /// 换一个「怎么建连接」的实现（测试用进程内 transport，不 spawn 子进程）。
    pub fn with_connector(connector: Connector) -> Self {
        Self { entries: Mutex::new(HashMap::new()), connector }
    }

    /// 取一个能用的 agent 句柄：已连且 spec 一致就复用，否则新建。
    ///
    /// spec 变了（env/args 在线被改）就换新连接，**旧连接不杀**——它还服务着已开的会话，
    /// 最后一个会话关闭后由引用消失回收（Zed 的 `restart_connection` 语义）。
    pub async fn handle_for(
        &self,
        request: &AgentHandleRequest,
    ) -> Result<Arc<AgentHandle>, String> {
        let slot = {
            let mut entries = self.entries.lock().expect("句柄表锁被污染");
            Arc::clone(
                entries
                    .entry(request.agent.clone())
                    .or_insert_with(|| Arc::new(HandleSlot::default())),
            )
        };
        let mut entry = slot.entry.lock().await;
        if let AgentHandleEntry::Connected(connected) = &*entry {
            if connected.spec() == &request.spec && !connected.is_closed() {
                return Ok(Arc::clone(connected));
            }
        }
        *entry = AgentHandleEntry::Connecting;
        match (self.connector)(request.clone()).await {
            Ok(connected) => {
                *entry = AgentHandleEntry::Connected(Arc::clone(&connected));
                Ok(connected)
            }
            Err(reason) => {
                // 错误不占键（Zed 同款）：先置 Error 让观察者看到 Disconnected，
                // 随后移除条目，下次请求重新走进 Connecting。
                *entry = AgentHandleEntry::Error { reason: reason.clone() };
                drop(entry);
                let mut entries = self.entries.lock().expect("句柄表锁被污染");
                if entries.get(&request.agent).is_some_and(|current| Arc::ptr_eq(current, &slot)) {
                    entries.remove(&request.agent);
                }
                Err(reason)
            }
        }
    }

    /// agent 是否已连上（省略中间态投影——连接状态由 ThreadStatus / 诊断表达）。
    pub fn is_connected(&self, agent: &str) -> bool {
        let slot = { self.entries.lock().expect("句柄表锁被污染").get(agent).cloned() };
        let Some(slot) = slot else {
            return false;
        };
        match slot.entry.try_lock() {
            Ok(entry) => matches!(&*entry, AgentHandleEntry::Connected(connected) if !connected.is_closed()),
            _ => false,
        }
    }

    /// 关掉表里所有连接（server 退出时调；不发 `session/close`，对齐 Zed）。
    pub async fn shutdown_all(&self) {
        let slots: Vec<_> = {
            self.entries.lock().expect("句柄表锁被污染").values().cloned().collect()
        };
        for slot in slots {
            let entry = slot.entry.lock().await;
            if let AgentHandleEntry::Connected(connected) = &*entry {
                connected.shutdown();
            }
        }
    }
}

/// ACP v1 协议句柄：包住 v1 的 `ConnectionTo<Agent>`。
///
/// 只放协议无关的操作（断开判定、等断开、关会话）；v1 独有的会话 API
/// 通过 [`AcpHandle::v1`] 取回原始连接后使用。
#[derive(Clone)]
pub struct AcpV1Handle(V1Connection<Agent>);

impl AcpV1Handle {
    fn is_closed(&self) -> bool {
        self.0.is_incoming_closed() || self.0.termination().is_some()
    }

    async fn wait_closed(&self) {
        self.0.terminated().await;
    }

    async fn close_session(&self, session_id: &str) {
        let _ = self
            .0
            .send_request(v1::CloseSessionRequest::new(v1::SessionId::new(session_id)))
            .block_task()
            .await;
    }
}

/// ACP v2 协议句柄：包住 v2 的 `ConnectionTo<Agent>`。
#[derive(Clone)]
pub struct AcpV2Handle(V2Connection<Agent>);

impl AcpV2Handle {
    fn is_closed(&self) -> bool {
        self.0.is_incoming_closed() || self.0.termination().is_some()
    }

    async fn wait_closed(&self) {
        self.0.terminated().await;
    }

    async fn close_session(&self, session_id: &str) {
        let _ = self
            .0
            .send_request(v2::CloseSessionRequest::new(v2::SessionId::new(session_id)))
            .block_task()
            .await;
    }
}

/// 协商结果对应的协议句柄。
///
/// v1 / v2 的会话 API 不同（v2 有 `ActiveSession`，v1 只有连接 + session id），
/// 所以这里用枚举分派而不是 trait 抹平：公共操作收在句柄上，协议独有 API
/// 通过 [`Self::v1`] / [`Self::v2`] 取回原始连接。
#[derive(Clone)]
pub enum AcpHandle {
    V1(AcpV1Handle),
    V2(AcpV2Handle),
}

impl AcpHandle {
    /// 连接是否已经不可用（进程退出 / transport 断开）。
    pub fn is_closed(&self) -> bool {
        match self {
            Self::V1(handle) => handle.is_closed(),
            Self::V2(handle) => handle.is_closed(),
        }
    }

    /// 连接断开（进程退出 / transport 断开 / 主动 shutdown）时完成。
    pub async fn wait_closed(&self) {
        match self {
            Self::V1(handle) => handle.wait_closed().await,
            Self::V2(handle) => handle.wait_closed().await,
        }
    }

    /// 关会话（调用方先判过 agent 是否声明 `session/close`）。
    pub async fn close_session(&self, session_id: &str) {
        match self {
            Self::V1(handle) => handle.close_session(session_id).await,
            Self::V2(handle) => handle.close_session(session_id).await,
        }
    }

    /// v1 原始连接；连接是 v2 时为 `None`，由调用方给出协议不符的错误。
    pub fn v1(&self) -> Option<&V1Connection<Agent>> {
        match self {
            Self::V1(handle) => Some(&handle.0),
            Self::V2(_) => None,
        }
    }

    /// v2 原始连接；连接是 v1 时为 `None`。
    pub fn v2(&self) -> Option<&V2Connection<Agent>> {
        match self {
            Self::V2(handle) => Some(&handle.0),
            Self::V1(_) => None,
        }
    }
}

/// agent 句柄：对着一个活着的 agent 做操作的入口（开会话、读能力、关掉它）。
///
/// 「句柄」的意思就是**能操作它，但实现不在这里**：拿到 `Arc<AgentHandle>` 就能
/// 发命令，协议差异（v1 / v2、`ConnectionTo`、子进程）都在 [`AcpHandle`] 内部，
/// 会话只持 `Arc<AgentHandle>` 而不关心协议。角色上等价于 Zed 的
/// `dyn AgentConnection`（`crates/acp_thread/src/connection.rs`）——那边是 trait，
/// 我们只有一个 ACP 实现、差异只是协议版本，所以用结构体 + 内部枚举分派。
///
/// 句柄是引用计数的：`Arc` 的最后一份引用消失时连接随之关闭，所以会话
/// 持有它（[`SessionHandle::agent`]）就等于保证 agent 进程不被回收。
pub struct AgentHandle {
    request: AgentHandleRequest,
    protocol: Protocol,
    /// 能力的唯一来源（会话句柄只转发到这里）。
    initialize_response: AcpInitializeResponse,
    connection: AcpHandle,
    /// agent session id → 会话槽。
    sessions: Mutex<HashMap<String, SessionSlot>>,
    /// 响应前暂存：handler 与本结构共用（不反向引用，无环）。
    pending: Arc<Mutex<PendingSessionUpdates>>,
    /// 主动关闭信号；最后一个 `Arc<AgentHandle>` 引用消失同样会关闭连接。
    shutdown: watch::Sender<()>,
}

impl AgentHandle {
    pub fn agent(&self) -> &str {
        &self.request.agent
    }

    pub fn spec(&self) -> &AcpAgentSpec {
        &self.request.spec
    }

    pub fn protocol(&self) -> Protocol {
        self.protocol
    }

    /// 能力只存连接这一份（Zed：v2 完整 `InitializeResponse`，v1 扁平快照）。
    pub fn capabilities(&self) -> &AcpInitializeResponse {
        &self.initialize_response
    }

    /// 连接是否已经不可用（进程退出 / transport 断开）。
    pub fn is_closed(&self) -> bool {
        self.connection.is_closed()
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown.send(());
    }

    /// 连接断开（进程退出 / transport 断开 / 主动 shutdown）时完成。
    ///
    /// 会话循环靠它退出：连接对象可能还被连接表强持有，不能只等通道关闭。
    pub async fn wait_closed(&self) {
        self.connection.wait_closed().await;
    }

    /// 当前登记的会话 id（含子会话）。
    pub fn session_ids(&self) -> Vec<String> {
        self.sessions.lock().expect("会话表锁被污染").keys().cloned().collect()
    }

    /// 开一个会话：cwd 是会话参数（同一进程可服务不同项目）。
    pub async fn open_session(self: &Arc<Self>, request: SessionRequest) -> Result<Session, String> {
        match self.protocol {
            Protocol::V1 => self.open_session_v1(request).await,
            Protocol::V2 => self.open_session_v2(request).await,
        }
    }

    /// 关会话：子会话只从表里摘掉，顶层会话在 agent 声明 `session/close` 时发请求。
    pub async fn close_session(&self, session_id: &str) {
        let removed = {
            let mut sessions = self.sessions.lock().expect("会话表锁被污染");
            sessions.remove(session_id)
        };
        // 子会话是父会话的一部分，没有独立的关闭请求。
        // 未注册的会话（例如刚被拒收的）仍要发关闭，让 agent 那边不要留着它。
        if removed.as_ref().is_some_and(|slot| slot.parent.is_some()) {
            return;
        }
        if !self.capabilities().capabilities().session().close() {
            return;
        }
        self.connection.close_session(session_id).await;
    }

    /// 登记会话槽：先登记再发请求（resume 的 id 已知），或响应回来再登记。
    fn register(
        &self,
        session_id: String,
        updates: &UnboundedSender<SessionUpdate>,
        permission: Option<PermissionClient>,
        elicitation: Option<ElicitationClient>,
    ) {
        self.sessions.lock().expect("会话表锁被污染").insert(
            session_id,
            SessionSlot { updates: updates.clone(), permission, elicitation, parent: None },
        );
    }

    /// 路由一个 update：会话表命中 → 投递；有创建在飞 → 暂存；都不是 → 未注册（错误）。
    async fn deliver(&self, update: SessionUpdate) {
        let session_id = update.session_id();
        let forwarded = {
            let mut sessions = self.sessions.lock().expect("会话表锁被污染");
            // 子会话公告：登记 child → parent，之后子会话的流量投给父线程。
            if let Some(child) = update.announced_child() {
                if !sessions.contains_key(&child) {
                    if let Some(parent) = sessions.get(&session_id).cloned() {
                        sessions.insert(child, parent.as_child_of(&session_id));
                    }
                }
            }
            sessions.get(&session_id).map(|slot| slot.updates.clone())
        };
        if let Some(updates) = forwarded {
            if updates.send(update).is_err() {
                tracing::warn!("会话 {session_id} 已结束，丢弃一条 update");
            }
            return;
        }
        // 有创建请求在飞：暂存，响应回来按 session id 取回（Zed 同款）。
        if self.pending.lock().expect("暂存锁被污染").stage(update).is_none() {
            return;
        }
        // 未注册也没人等：视为错误（对齐 Zed 的 "Session update for unannounced session"），
        // 绝不能投给任意线程。
        tracing::warn!("未注册会话 {session_id} 的 session update（关闭该会话）");
        self.close_session(&session_id).await;
    }

    /// 按 session id 取权限交互句柄（连接 handler 用）。
    fn permission_client(&self, session_id: &str) -> Option<PermissionClient> {
        let sessions = self.sessions.lock().ok()?;
        sessions.get(session_id)?.permission.clone()
    }

    /// 按 session id 取 elicitation 交互句柄（会话作用域的请求走这里）。
    fn elicitation_client_for_session(&self, session_id: &str) -> Option<ElicitationClient> {
        let sessions = self.sessions.lock().ok()?;
        sessions.get(session_id)?.elicitation.clone()
    }

    /// v2 elicitation：协议带 scope，会话作用域按 session id 路由；
    /// request 作用域（agent 发起的、不在任何会话里）没有会话可查。
    fn elicitation_client_v2(&self, scope: &v2::ElicitationScope) -> Option<ElicitationClient> {
        match scope {
            v2::ElicitationScope::Session(scope) => {
                self.elicitation_client_for_session(&scope.session_id.to_string())
            }
            _ => self.sole_elicitation_client(),
        }
    }

    /// v1 elicitation：scope 形状与 v2 相同。
    fn elicitation_client_v1(&self, scope: &v1::ElicitationScope) -> Option<ElicitationClient> {
        match scope {
            v1::ElicitationScope::Session(scope) => {
                self.elicitation_client_for_session(&scope.session_id.to_string())
            }
            _ => self.sole_elicitation_client(),
        }
    }

    /// request 作用域的兜底（本地策略，Zed 没有这一步）：连接上只有一个会话时投给它，
    /// 多会话时无法判断归属，只能放弃（responder 回 Decline）。
    fn sole_elicitation_client(&self) -> Option<ElicitationClient> {
        let sessions = self.sessions.lock().ok()?;
        let mut clients = sessions.values().filter(|slot| slot.parent.is_none());
        let client = clients.next()?.elicitation.clone();
        if clients.next().is_some() {
            return None;
        }
        client
    }

    async fn open_session_v2(self: &Arc<Self>, request: SessionRequest) -> Result<Session, String> {
        let connection = self
            .connection
            .v2()
            .ok_or_else(|| "连接是 ACP v1，没有 v2 会话 API".to_owned())?
            .clone();
        let channels = SessionChannels::new();
        let permission = request.permission.clone();
        let elicitation = request.elicitation.clone();

        // resume 的 session id 已知：先登记再发请求，重放流量直接命中会话表。
        if let Some(id) = &request.resume {
            self.register(id.clone(), &channels.updates, permission.clone(), elicitation.clone());
        }
        // 新建/fork 的 id 未知：从发请求到响应之间的 update 先暂存。
        let staging = if request.resume.is_some() {
            None
        } else {
            Some(self.pending.lock().expect("暂存锁被污染").begin())
        };

        let started = if let Some(parent) = request.fork_from.clone() {
            connection
                .fork_session(v2::SessionId::new(parent), request.cwd.clone())
                .start_session()
                .block_task()
                .await
                .map(|setup| {
                    let session_id = setup.session.session_id().to_string();
                    let options = config_options_from_v2(&setup.response.config_options);
                    (SessionDriver::V2(setup.session), session_id, options)
                })
        } else if let Some(id) = request.resume.clone() {
            // 打开已有会话要求全量重放：历史只在 agent 侧，重放是客户端拿到内容的唯一来源。
            let resume = v2::ResumeSessionRequest::new(v2::SessionId::new(id), request.cwd.clone())
                .replay_from(v2::ReplayFrom::Start(v2::ReplayFromStart::new()));
            connection
                .resume_session_from(resume)
                .start_session()
                .block_task()
                .await
                .map(|setup| {
                    let session_id = setup.session.session_id().to_string();
                    let options = config_options_from_v2(&setup.response.config_options);
                    (SessionDriver::V2(setup.session), session_id, options)
                })
        } else {
            connection
                .build_session(request.cwd.clone())
                .start_session()
                .block_task()
                .await
                .map(|setup| {
                    let session_id = setup.session.session_id().to_string();
                    let options = config_options_from_v2(&setup.response.config_options);
                    (SessionDriver::V2(setup.session), session_id, options)
                })
        };
        let (driver, session_id, config_options) = match started {
            Ok(started) => started,
            Err(error) => {
                if let Some(generation) = staging {
                    self.pending.lock().expect("暂存锁被污染").finish(generation);
                }
                if let Some(id) = &request.resume {
                    self.sessions.lock().expect("会话表锁被污染").remove(id);
                }
                return Err(error.to_string());
            }
        };
        self.register(session_id.clone(), &channels.updates, permission, elicitation);
        if let Some(generation) = staging {
            let staged = self.pending.lock().expect("暂存锁被污染").take(generation, &session_id)?;
            for update in staged {
                self.deliver(update).await;
            }
        }
        Ok(Session {
            handle: SessionHandle {
                session_id,
                input_tx: channels.input_tx,
                cancel_tx: channels.cancel_tx,
                config_tx: channels.config_tx,
                driver,
                agent: Arc::clone(self),
            },
            events: SessionEvents {
                updates: channels.updates_rx,
                input: channels.input_rx,
                cancel: channels.cancel_rx,
                config: channels.config_rx,
                config_options,
            },
        })
    }

    async fn open_session_v1(self: &Arc<Self>, request: SessionRequest) -> Result<Session, String> {
        let connection = self
            .connection
            .v1()
            .ok_or_else(|| "连接是 ACP v2，没有 v1 会话 API".to_owned())?
            .clone();
        let channels = SessionChannels::new();
        let permission = request.permission.clone();
        let elicitation = request.elicitation.clone();
        if let Some(id) = &request.resume {
            self.register(id.clone(), &channels.updates, permission.clone(), elicitation.clone());
        }
        let staging = if request.resume.is_some() {
            None
        } else {
            Some(self.pending.lock().expect("暂存锁被污染").begin())
        };

        let started = if let Some(id) = request.resume.clone() {
            // v1 的 resume 就是 `session/load`（带历史重放）；id 我们本来就知道。
            connection
                .send_request(v1::LoadSessionRequest::new(
                    v1::SessionId::new(id.clone()),
                    request.cwd.clone(),
                ))
                .block_task()
                .await
                .map(|_| id)
        } else {
            connection
                .send_request(v1::NewSessionRequest::new(request.cwd.clone()))
                .block_task()
                .await
                .map(|response| response.session_id.to_string())
        };
        let session_id = match started {
            Ok(session_id) => session_id,
            Err(error) => {
                if let Some(generation) = staging {
                    self.pending.lock().expect("暂存锁被污染").finish(generation);
                }
                if let Some(id) = &request.resume {
                    self.sessions.lock().expect("会话表锁被污染").remove(id);
                }
                return Err(error.to_string());
            }
        };
        self.register(session_id.clone(), &channels.updates, permission, elicitation);
        if let Some(generation) = staging {
            let staged = self.pending.lock().expect("暂存锁被污染").take(generation, &session_id)?;
            for update in staged {
                self.deliver(update).await;
            }
        }
        Ok(Session {
            handle: SessionHandle {
                session_id: session_id.clone(),
                input_tx: channels.input_tx,
                cancel_tx: channels.cancel_tx,
                config_tx: channels.config_tx,
                driver: SessionDriver::V1 {
                    connection,
                    session_id: v1::SessionId::new(session_id),
                },
                agent: Arc::clone(self),
            },
            events: SessionEvents {
                updates: channels.updates_rx,
                input: channels.input_rx,
                cancel: channels.cancel_rx,
                config: channels.config_rx,
                config_options: Vec::new(),
            },
        })
    }

    /// 连一个外部 agent 进程：先 v2，agent 只支持 v1 时重开进程走 v1。
    pub async fn spawn(request: AgentHandleRequest) -> Result<Arc<Self>, String> {
        let spec = request.spec.clone();
        Self::connect(request, move || {
            SpawnedAgent::spawn(&spec).map_err(|error| error.to_string())
        })
        .await
    }

    /// 用给定的 transport 工厂建连接（测试注入进程内 `Channel` 走这里）。
    pub async fn connect<T, F>(
        request: AgentHandleRequest,
        mut transport: F,
    ) -> Result<Arc<Self>, String>
    where
        T: ConnectTo<Client> + 'static,
        F: FnMut() -> Result<T, String>,
    {
        let error = match Self::connect_v2(request.clone(), transport()?).await {
            Ok(connected) => return Ok(connected),
            Err(error) => error,
        };
        if !is_v1_only_message(&error) {
            return Err(error);
        }
        tracing::warn!("agent 只支持 ACP v1，重开连接走 v1");
        Self::connect_v1(request, transport()?).await
    }

    async fn connect_v2<T>(request: AgentHandleRequest, transport: T) -> Result<Arc<Self>, String>
    where
        T: ConnectTo<Client> + 'static,
    {
        let (ready_tx, ready_rx) = oneshot::channel::<Result<Arc<Self>, String>>();
        let (shutdown_tx, mut shutdown_rx) = watch::channel(());
        let cell: HandleCell = Arc::new(Mutex::new(None));
        let pending = Arc::new(Mutex::new(PendingSessionUpdates::default()));

        let cell_notification = Arc::clone(&cell);
        let pending_notification = Arc::clone(&pending);
        let cell_permission = Arc::clone(&cell);
        let cell_elicitation = Arc::clone(&cell);
        let cell_handle = Arc::clone(&cell);
        let pending_connection = Arc::clone(&pending);
        let task = tokio::spawn(async move {
            Client
                .v2()
                .name("aacode-acp-client")
                .on_receive_notification(
                    async move |notification: v2::UpdateSessionNotification,
                                _connection: V2Connection<Agent>| {
                        match agent_from(&cell_notification) {
                            Some(agent) => agent.deliver(SessionUpdate::V2(notification)).await,
                            // initialize 前后还没有连接对象：先暂存，响应回来再取。
                            None => {
                                pending_notification
                                    .lock()
                                    .expect("暂存锁被污染")
                                    .stage(SessionUpdate::V2(notification));
                            }
                        }
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .on_receive_request(
                    async move |request: v2::RequestPermissionRequest,
                                responder: agent_client_protocol::v2::Responder<v2::RequestPermissionResponse>,
                                _connection: V2Connection<Agent>| {
                        let client = agent_from(&cell_permission)
                            .and_then(|agent| agent.permission_client(&request.session_id.to_string()));
                        if let Some(client) = client {
                            let prompt = PermissionPrompt::from_request(&request);
                            if client.prompt_tx.send(prompt).is_ok() {
                                let decision = client.decision_rx.lock().await.recv().await;
                                if let Some(decision) = decision {
                                    let response = match decision {
                                        PermissionDecision { option_id: Some(id) } =>
                                            v2::RequestPermissionResponse::new(
                                                v2::RequestPermissionOutcome::Selected(
                                                    v2::SelectedPermissionOutcome::new(
                                                        v2::PermissionOptionId::new(id),
                                                    ),
                                                ),
                                            ),
                                        PermissionDecision { option_id: None } =>
                                            v2::RequestPermissionResponse::new(
                                                v2::CancelledPermissionOutcome::new().into(),
                                            ),
                                    };
                                    return responder.respond(response);
                                }
                            }
                        }
                        responder.respond(reject_permission_v2(&request))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |request: v2::CreateElicitationRequest,
                                responder: agent_client_protocol::v2::Responder<v2::CreateElicitationResponse>,
                                _connection: V2Connection<Agent>| {
                        let client = agent_from(&cell_elicitation)
                            .and_then(|agent| agent.elicitation_client_v2(request.scope()));
                        if let Some(client) = client {
                            let prompt = acp_types::ElicitationPrompt::from_v2(&request);
                            if client.prompt_tx.send(prompt).is_ok() {
                                let decision = client.decision_rx.lock().await.recv().await;
                                if let Some(decision) = decision {
                                    return responder.respond(decision.into_response());
                                }
                            }
                        }
                        use v2::{CreateElicitationResponse, ElicitationAction};
                        responder.respond(CreateElicitationResponse::new(ElicitationAction::Decline))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(transport, async move |connection: V2Connection<Agent>| {
                    let initialized = connection
                        .send_request(v2::InitializeRequest::new(
                            agent_client_protocol::schema::ProtocolVersion::V2,
                            v2::Implementation::new("aacode-acp-client", env!("CARGO_PKG_VERSION")),
                        ))
                        .block_task()
                        .await;
                    let init = match initialized {
                        Ok(init) if init.capabilities.session.is_some() => init,
                        Ok(_) => {
                            let message = "agent did not advertise v2 session capability".to_owned();
                            let _ = ready_tx.send(Err(message.clone()));
                            return Err(Error::invalid_params().data(message));
                        }
                        Err(error) => {
                            let _ = ready_tx.send(Err(error.to_string()));
                            return Err(error);
                        }
                    };
                    let agent = Arc::new(AgentHandle {
                        request,
                        protocol: Protocol::V2,
                        initialize_response: AcpInitializeResponse::V2(init),
                        connection: AcpHandle::V2(AcpV2Handle(connection.clone())),
                        sessions: Mutex::new(HashMap::new()),
                        pending: pending_connection,
                        shutdown: shutdown_tx,
                    });
                    *cell_handle.lock().expect("句柄槽锁被污染") =
                        Some(Arc::downgrade(&agent));
                    // 交出唯一的外部强引用：连接闭包自己不留，最后引用消失即回收进程。
                    let _ = ready_tx.send(Ok(agent));
                    // 挂住连接：主动 shutdown 或进程退出。
                    tokio::select! {
                        _ = shutdown_rx.changed() => {}
                        _ = connection.terminated() => {}
                    }
                    Ok(())
                })
                .await
        });

        match ready_rx.await {
            Ok(Ok(agent)) => Ok(agent),
            Ok(Err(message)) => Err(message),
            Err(_) => match task.await {
                Ok(Ok(())) => Err("连接在 initialize 完成前结束".to_owned()),
                Ok(Err(error)) => Err(error.to_string()),
                Err(join) => Err(format!("连接 task 失败：{join}")),
            },
        }
    }

    pub(crate) async fn connect_v1<T>(request: AgentHandleRequest, transport: T) -> Result<Arc<Self>, String>
    where
        T: ConnectTo<Client> + 'static,
    {
        let (ready_tx, ready_rx) = oneshot::channel::<Result<Arc<Self>, String>>();
        let (shutdown_tx, mut shutdown_rx) = watch::channel(());
        let cell: HandleCell = Arc::new(Mutex::new(None));
        let pending = Arc::new(Mutex::new(PendingSessionUpdates::default()));

        let cell_notification = Arc::clone(&cell);
        let pending_notification = Arc::clone(&pending);
        let cell_permission = Arc::clone(&cell);
        let cell_elicitation = Arc::clone(&cell);
        let cell_handle = Arc::clone(&cell);
        let pending_connection = Arc::clone(&pending);
        let task = tokio::spawn(async move {
            Client
                .v1()
                .name("aacode-acp-client")
                .on_receive_notification(
                    async move |notification: v1::SessionNotification,
                                _connection: V1Connection<Agent>| {
                        match agent_from(&cell_notification) {
                            Some(agent) => agent.deliver(SessionUpdate::V1(notification)).await,
                            None => {
                                pending_notification
                                    .lock()
                                    .expect("暂存锁被污染")
                                    .stage(SessionUpdate::V1(notification));
                            }
                        }
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                )
                .on_receive_request(
                    async move |request: v1::RequestPermissionRequest,
                                responder: agent_client_protocol::v1::Responder<v1::RequestPermissionResponse>,
                                _connection: V1Connection<Agent>| {
                        let client = agent_from(&cell_permission)
                            .and_then(|agent| agent.permission_client(&request.session_id.to_string()));
                        if let Some(client) = client {
                            let prompt = PermissionPrompt::from_v1(&request);
                            if client.prompt_tx.send(prompt).is_ok() {
                                let decision = client.decision_rx.lock().await.recv().await;
                                if let Some(decision) = decision {
                                    let response = match decision {
                                        PermissionDecision { option_id: Some(id) } =>
                                            v1::RequestPermissionResponse::new(
                                                v1::RequestPermissionOutcome::Selected(
                                                    v1::SelectedPermissionOutcome::new(
                                                        v1::PermissionOptionId::new(id),
                                                    ),
                                                ),
                                            ),
                                        PermissionDecision { option_id: None } =>
                                            v1::RequestPermissionResponse::new(
                                                v1::RequestPermissionOutcome::Cancelled,
                                            ),
                                    };
                                    return responder.respond(response);
                                }
                            }
                        }
                        responder.respond(reject_permission_v1(&request))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .on_receive_request(
                    async move |request: v1::CreateElicitationRequest,
                                responder: agent_client_protocol::v1::Responder<v1::CreateElicitationResponse>,
                                _connection: V1Connection<Agent>| {
                        let client = agent_from(&cell_elicitation)
                            .and_then(|agent| agent.elicitation_client_v1(request.scope()));
                        if let Some(client) = client {
                            let prompt = acp_types::ElicitationPrompt::from_v1(&request);
                            if client.prompt_tx.send(prompt).is_ok() {
                                let decision = client.decision_rx.lock().await.recv().await;
                                if let Some(decision) = decision {
                                    return responder.respond(decision.into_v1_response());
                                }
                            }
                        }
                        use v1::{CreateElicitationResponse, ElicitationAction};
                        responder.respond(CreateElicitationResponse::new(ElicitationAction::Decline))
                    },
                    agent_client_protocol::on_receive_request!(),
                )
                .connect_with(transport, async move |connection: V1Connection<Agent>| {
                    let initialized = connection
                        .send_request(v1::InitializeRequest::new(
                            agent_client_protocol::schema::ProtocolVersion::V1,
                        ))
                        .block_task()
                        .await;
                    let init = match initialized {
                        Ok(init) => init,
                        Err(error) => {
                            let _ = ready_tx.send(Err(error.to_string()));
                            return Err(error);
                        }
                    };
                    let agent = Arc::new(AgentHandle {
                        request,
                        protocol: Protocol::V1,
                        initialize_response: AcpInitializeResponse::V1(init),
                        connection: AcpHandle::V1(AcpV1Handle(connection.clone())),
                        sessions: Mutex::new(HashMap::new()),
                        pending: pending_connection,
                        shutdown: shutdown_tx,
                    });
                    *cell_handle.lock().expect("句柄槽锁被污染") =
                        Some(Arc::downgrade(&agent));
                    let _ = ready_tx.send(Ok(agent));
                    tokio::select! {
                        _ = shutdown_rx.changed() => {}
                        _ = connection.terminated() => {}
                    }
                    Ok(())
                })
                .await
        });

        match ready_rx.await {
            Ok(Ok(agent)) => Ok(agent),
            Ok(Err(message)) => Err(message),
            Err(_) => match task.await {
                Ok(Ok(())) => Err("连接在 initialize 完成前结束".to_owned()),
                Ok(Err(error)) => Err(error.to_string()),
                Err(join) => Err(format!("连接 task 失败：{join}")),
            },
        }
    }
}

/// handler 侧回看连接对象（不持有强引用，否则进程永远不会回收）。
type HandleCell = Arc<Mutex<Option<Weak<AgentHandle>>>>;

fn agent_from(cell: &HandleCell) -> Option<Arc<AgentHandle>> {
    cell.lock().ok()?.as_ref()?.upgrade()
}

fn reject_permission_v2(request: &v2::RequestPermissionRequest) -> v2::RequestPermissionResponse {
    request
        .options
        .iter()
        .find(|option| option.kind == v2::PermissionOptionKind::RejectOnce)
        .map(|option| {
            v2::RequestPermissionResponse::new(v2::RequestPermissionOutcome::Selected(
                v2::SelectedPermissionOutcome::new(option.option_id.clone()),
            ))
        })
        .unwrap_or_else(|| {
            v2::RequestPermissionResponse::new(v2::CancelledPermissionOutcome::new().into())
        })
}

fn reject_permission_v1(request: &v1::RequestPermissionRequest) -> v1::RequestPermissionResponse {
    request
        .options
        .iter()
        .find(|option| option.kind == v1::PermissionOptionKind::RejectOnce)
        .map(|option| {
            v1::RequestPermissionResponse::new(v1::RequestPermissionOutcome::Selected(
                v1::SelectedPermissionOutcome::new(option.option_id.clone()),
            ))
        })
        .unwrap_or_else(|| {
            v1::RequestPermissionResponse::new(v1::RequestPermissionOutcome::Cancelled)
        })
}

/// 会话槽：路由用的最小信息。
#[derive(Clone)]
struct SessionSlot {
    /// 更新流：本会话 task 消费；子会话槽指向父会话的通道。
    updates: UnboundedSender<SessionUpdate>,
    /// 权限交互的 handler 侧（按 session id 找）。
    permission: Option<PermissionClient>,
    elicitation: Option<ElicitationClient>,
    /// 子会话的父会话 id；普通会话为 None。
    parent: Option<String>,
}

impl SessionSlot {
    fn as_child_of(&self, parent: &str) -> Self {
        Self {
            updates: self.updates.clone(),
            permission: self.permission.clone(),
            elicitation: self.elicitation.clone(),
            parent: Some(parent.to_owned()),
        }
    }
}

/// 开会话的参数。`permission` / `elicitation` 是 handler 侧句柄：
/// 权限请求由连接按 session id 路由到它，调用方那半边留着自己消费。
pub struct SessionRequest {
    pub cwd: PathBuf,
    /// 打开已有会话（v1 `session/load` / v2 `resume` + 全量重放）。
    pub resume: Option<String>,
    /// 从父会话 fork（只有 v2 有）。
    pub fork_from: Option<String>,
    pub permission: Option<PermissionClient>,
    pub elicitation: Option<ElicitationClient>,
}

/// 会话句柄：发消息用。能力/协议版本一律从连接读（不复制快照）。
///
/// 可 Clone：登记表存一份给客户端发消息，会话循环拿另一份跑。
#[derive(Clone)]
pub struct SessionHandle {
    pub session_id: String,
    pub input_tx: UnboundedSender<Input>,
    pub cancel_tx: UnboundedSender<()>,
    pub config_tx: UnboundedSender<ConfigOptionChoice>,
    driver: SessionDriver,
    agent: Arc<AgentHandle>,
}

/// 发 prompt / 改配置的执行器：v1 靠连接 + session id，v2 靠 `ActiveSession`。
#[derive(Clone)]
pub enum SessionDriver {
    V1 { connection: V1Connection<Agent>, session_id: v1::SessionId },
    V2(ActiveSession<Agent>),
}

impl SessionHandle {
    pub fn agent(&self) -> &Arc<AgentHandle> {
        &self.agent
    }

    pub fn protocol(&self) -> Protocol {
        self.agent.protocol()
    }

    /// 能力只从连接读，会话不复制（`AcpInitializeResponse::capabilities()` 上的视图）。
    pub fn capabilities(&self) -> &AcpInitializeResponse {
        self.agent.capabilities()
    }

    pub fn driver(&self) -> &SessionDriver {
        &self.driver
    }

    pub fn cancel(&self) {
        let _ = self.cancel_tx.send(());
    }

    /// 改标题：`set_title.rs` 需要 `ConnectionTo<Agent>`；v1 没有这个能力。
    pub async fn set_title(&self, title: impl Into<String>) -> Result<String, String> {
        let connection = self
            .agent
            .connection
            .v2()
            .ok_or_else(|| "v1 连接不支持 session/set_title".to_owned())?;
        set_session_title(connection, self.session_id.clone(), title.into())
            .await
            .map_err(|error| error.to_string())
    }

    pub async fn close(&self) {
        self.agent.close_session(&self.session_id).await;
    }
}

/// 会话事件侧：每条线程的任务独占这三个接收端 + 更新流。
pub struct SessionEvents {
    pub updates: Arc<AsyncMutex<UnboundedReceiver<SessionUpdate>>>,
    pub input: Arc<AsyncMutex<UnboundedReceiver<Input>>>,
    pub cancel: Arc<AsyncMutex<UnboundedReceiver<()>>>,
    pub config: Arc<AsyncMutex<UnboundedReceiver<ConfigOptionChoice>>>,
    /// 会话建立响应里带的 config options（agent 先推一版）。
    pub config_options: Vec<ConfigOption>,
}

/// 一次会话的全部通道：句柄侧发、事件侧收。
struct SessionChannels {
    input_tx: UnboundedSender<Input>,
    input_rx: Arc<AsyncMutex<UnboundedReceiver<Input>>>,
    cancel_tx: UnboundedSender<()>,
    cancel_rx: Arc<AsyncMutex<UnboundedReceiver<()>>>,
    config_tx: UnboundedSender<ConfigOptionChoice>,
    config_rx: Arc<AsyncMutex<UnboundedReceiver<ConfigOptionChoice>>>,
    updates: UnboundedSender<SessionUpdate>,
    updates_rx: Arc<AsyncMutex<UnboundedReceiver<SessionUpdate>>>,
}

impl SessionChannels {
    fn new() -> Self {
        let (input_tx, input_rx) = unbounded_channel();
        let (cancel_tx, cancel_rx) = unbounded_channel();
        let (config_tx, config_rx) = unbounded_channel();
        let (updates, updates_rx) = unbounded_channel();
        Self {
            input_tx,
            input_rx: Arc::new(AsyncMutex::new(input_rx)),
            cancel_tx,
            cancel_rx: Arc::new(AsyncMutex::new(cancel_rx)),
            config_tx,
            config_rx: Arc::new(AsyncMutex::new(config_rx)),
            updates,
            updates_rx: Arc::new(AsyncMutex::new(updates_rx)),
        }
    }
}

/// 开出来的会话：句柄（发）+ 事件（收）。
pub struct Session {
    pub handle: SessionHandle,
    pub events: SessionEvents,
}

/// 一条 update 编码后的字节数（暂存上限按它计）。
fn encoded_len(update: &SessionUpdate) -> usize {
    match update {
        SessionUpdate::V1(notification) => serde_json::to_vec(notification).map(|v| v.len()),
        SessionUpdate::V2(notification) => serde_json::to_vec(notification).map(|v| v.len()),
    }
    .unwrap_or(0)
}

/// 响应前暂存（对齐 Zed 的 `PendingSessionUpdates`）。
///
/// 会话创建请求在飞、session id 还不知道时，agent 可能已经开始推这个会话的 update
/// （v2 的 fork / new 都可能先发内容）。这些 update 先排这里，响应回来按 session id
/// 取回并按到达顺序投递；取不到的留给下一个创建请求，永远取不到的在最后被丢弃。
#[derive(Default)]
pub struct PendingSessionUpdates {
    generation: u64,
    /// 在飞的创建请求：generation → 超限后是否已放弃。
    active: Vec<(u64, bool)>,
    updates: VecDeque<StagedUpdate>,
    bytes: usize,
}

struct StagedUpdate {
    generation: u64,
    bytes: usize,
    update: SessionUpdate,
}

impl PendingSessionUpdates {
    /// 创建请求开始：返回这一代的编号；失败要用同一个编号 `finish`。
    fn begin(&mut self) -> u64 {
        self.generation = self.generation.saturating_add(1);
        self.active.push((self.generation, false));
        self.generation
    }

    /// 暂存；返回 `Some` 表示没有创建请求在等它，照常投递。
    fn stage(&mut self, update: SessionUpdate) -> Option<SessionUpdate> {
        if !self.active.iter().any(|(_, overflowed)| !overflowed) {
            return Some(update);
        }
        let bytes = encoded_len(&update);
        if self.updates.len() >= MAX_PENDING_UPDATES
            || bytes > MAX_PENDING_BYTES.saturating_sub(self.bytes)
        {
            for (_, overflowed) in &mut self.active {
                *overflowed = true;
            }
            self.updates.clear();
            self.bytes = 0;
            tracing::warn!("响应前暂存的 session update 超过上限，已放弃暂存");
            return None;
        }
        self.bytes += bytes;
        self.updates.push_back(StagedUpdate { generation: self.generation, bytes, update });
        None
    }

    /// 响应回来：按 session id 取回（沿子会话公告把子会话的流量一并纳入，保持到达顺序）。
    fn take(&mut self, generation: u64, session_id: &str) -> Result<Vec<SessionUpdate>, String> {
        let overflowed = self
            .active
            .iter()
            .find(|(current, _)| *current == generation)
            .map(|(_, overflowed)| *overflowed);
        self.active.retain(|(current, _)| *current != generation);
        if overflowed == Some(true) {
            self.prune();
            return Err("响应前暂存的 session update 超过上限，会话创建失败".to_owned());
        }
        let mut session_ids = vec![session_id.to_owned()];
        let mut taken = Vec::new();
        for staged in std::mem::take(&mut self.updates) {
            let belongs = staged.generation >= generation
                && session_ids.iter().any(|id| *id == staged.update.session_id());
            if !belongs {
                self.updates.push_back(staged);
                continue;
            }
            // 公告在内容之前到达：顺序走一遍就能把子会话的内容也归进来。
            if let Some(child) = staged.update.announced_child() {
                if !session_ids.contains(&child) {
                    session_ids.push(child);
                }
            }
            self.bytes = self.bytes.saturating_sub(staged.bytes);
            taken.push(staged.update);
        }
        self.prune();
        Ok(taken)
    }

    /// 创建请求失败/结束：不再等这一代，顺手丢掉比它还老、已经没人要的暂存。
    fn finish(&mut self, generation: u64) {
        self.active.retain(|(current, _)| *current != generation);
        self.prune();
    }

    fn prune(&mut self) {
        let oldest = self
            .active
            .iter()
            .filter(|(_, overflowed)| !overflowed)
            .map(|(generation, _)| *generation)
            .min();
        self.bytes = 0;
        self.updates.retain(|staged| {
            let keep = oldest.is_some_and(|oldest| staged.generation >= oldest);
            if keep {
                self.bytes += staged.bytes;
            }
            keep
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notification(session_id: &str) -> SessionUpdate {
        SessionUpdate::V2(v2::UpdateSessionNotification::new(
            session_id,
            v2::SessionUpdate::AgentMessage(v2::AgentMessage::new("x")),
        ))
    }

    /// 没有创建请求在飞：不暂存，直接投递。
    #[test]
    fn stage_without_creation_delivers() {
        let mut pending = PendingSessionUpdates::default();
        assert!(pending.stage(notification("s1")).is_some());
    }

    /// 两个创建请求并发：各取各的，互不串。
    #[test]
    fn take_returns_only_the_new_session() {
        let mut pending = PendingSessionUpdates::default();
        let first = pending.begin();
        let second = pending.begin();
        assert!(pending.stage(notification("a")).is_none());
        assert!(pending.stage(notification("b")).is_none());
        let taken = pending.take(first, "a").expect("取回");
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].session_id(), "a");
        // 另一个创建请求还在飞：它的 update 留在队列里。
        assert_eq!(pending.updates.len(), 1);
        let taken = pending.take(second, "b").expect("取回");
        assert_eq!(taken[0].session_id(), "b");
    }

    /// 子会话公告在内容之前：按顺序一遍就能把子会话的流量归进来。
    #[test]
    fn take_collects_announced_children() {
        let mut pending = PendingSessionUpdates::default();
        let generation = pending.begin();
        let announcement = SessionUpdate::V2(v2::UpdateSessionNotification::new(
            "parent",
            v2::SessionUpdate::SubagentUpdate(v2::SubagentUpdate::new("child")),
        ));
        assert!(pending.stage(announcement).is_none());
        assert!(pending.stage(notification("child")).is_none());
        let taken = pending.take(generation, "parent").expect("取回");
        assert_eq!(taken.len(), 2);
        assert_eq!(taken[1].session_id(), "child");
    }

    /// 创建失败清掉这一代：不再暂存，也不残留。
    #[test]
    fn finish_drops_the_generation() {
        let mut pending = PendingSessionUpdates::default();
        let generation = pending.begin();
        assert!(pending.stage(notification("lost")).is_none());
        pending.finish(generation);
        assert_eq!(pending.updates.len(), 0);
        assert!(pending.stage(notification("next")).is_some());
    }
}
