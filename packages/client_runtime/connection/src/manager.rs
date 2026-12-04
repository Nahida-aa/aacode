//! 连接 supervisor：全仓唯一的退避与重连实现。
//!
//! 状态机：
//!
//! ```text
//! Disconnected → Connecting → Authenticating → Ready
//!                    ↑              │
//!                    └── Reconnecting{attempt, reason} ←┘
//! ```
//!
//! 对外只有三件事：状态变化、server 事件、不可重试的失败。
//! 「凭据被拒 / 协议不兼容」（不可重试）与「网络断开」（可重试）由
//! [`ConnectError::retryable`] 区分，调用方不再按错误文案猜（需求 R6）。
//!
//! 连接顺序固定为「探测对端（不带凭据）→ 校验身份/协议 → 才发送凭据」，
//! 这样凭据不会发给地址上跑着的别的服务（ADR 0006）。

use std::future::Future;
use std::time::Duration;

use aacode_transport::{CommandSender, ConnectError, Endpoint, RemoteConnection};
use aacode_contracts::{
    ClientInfo, ClientKind, ClientMethod, ServerDescriptor, ServerFrame,
};
use aacode_storage::Storage;
use tokio::sync::mpsc;

use crate::{
    SupervisorConnectionPhase, SupervisorConnectionState,
    ConnectionCatalog, ConnectionId, ConnectionProfile, ConnectionProfiles, ConnectionTarget,
    Credentials, ProfileKind, clock,
};

/// 本机客户端的自报身份：设备名 + 应用版本，server 端「谁连过」列表用它展示。
///
/// 协议版本由传输层填（`aacode_transport` 用协议常量），这里留 0 即可。
pub fn local_client(kind: ClientKind, version: impl Into<String>) -> ClientInfo {
    let label = std::env::var("HOSTNAME")
        .ok()
        .map(|label| label.trim().to_owned())
        .filter(|label| !label.is_empty())
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|label| label.trim().to_owned())
                .filter(|label| !label.is_empty())
        })
        .unwrap_or_default();
    ClientInfo {
        label,
        kind,
        version: version.into(),
        protocol_version: 0,
    }
}

/// 一次连接的完整输入：去哪、用哪份凭据、期望的对端身份、自报的客户端身份。
///
/// 凭据不在 [`ConnectionTarget`] 里（路由只是到达方式与引用，不是信任来源）；首次配对时
/// `credential` 是配对码，认证成功后会被 server 下发的客户端凭据替换。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConnectRequest {
    pub target: ConnectionTarget,
    pub credential: String,
    /// 期望的 `environment_id`：本机引导 / 目录重连时给出，首次配对时为 `None`。
    pub expected_environment_id: Option<String>,
    /// 自报身份（展示用）；server 不据此决定信任。
    pub client: ClientInfo,
    /// 首次配对要落库的接入配置；已有配置（存档直连）时为 `None`。
    pub profile_hint: Option<ConnectionProfile>,
}

impl ConnectRequest {
    pub fn new(target: ConnectionTarget, credential: impl Into<String>) -> Self {
        Self {
            target,
            credential: credential.into(),
            expected_environment_id: None,
            client: ClientInfo::default(),
            profile_hint: None,
        }
    }

    /// 首次配对：地址 + 配对码，顺带生成一条接入配置（id 就是地址）。
    ///
    /// 配对成功后 supervisor 先把配置落库再连，后续重连按 [`ConnectionId`] 取地址。
    pub fn pairing(host: impl Into<String>, credential: impl Into<String>) -> Self {
        let host = host.into();
        let id = ConnectionId::new(host.clone());
        let profile = ConnectionProfile {
            id: id.clone(),
            label: host.clone(),
            kind: ProfileKind::Bearer {
                host,
                environment_id: None,
            },
        };
        Self {
            target: ConnectionTarget::bearer(id.as_str()),
            credential: credential.into(),
            expected_environment_id: None,
            client: ClientInfo::default(),
            profile_hint: Some(profile),
        }
    }

    /// 声明「地址上的服务必须是这个 server」：探测阶段就校验，不匹配不发明文凭据。
    pub fn expecting(mut self, environment_id: impl Into<String>) -> Self {
        self.expected_environment_id = Some(environment_id.into());
        self
    }

    /// 带上自报身份（客户端类型 / 名称 / 版本），供 server 端列出「谁连过」。
    pub fn identifying(mut self, client: ClientInfo) -> Self {
        self.client = client;
        self
    }
}

/// 连接传输。
///
/// 真实现是 [`ClientConnector`]（走 `aacode_transport` 的 HTTP 探测 + WS 握手），
/// 测试用假实现替换，从而只测状态机。拆成两步是刻意的：先探测（不发凭据），
/// 确认对端身份后再认证。
///
/// 入参是已解析的 [`Endpoint`]：怎么到达（主环境 / 直连 / relay / SSH）由
/// [`crate::resolve`] 决定，传输实现不认识 [`ConnectionTarget`]。
///
/// TODO(relay/ssh)：这两种到达方式各自实现 Connector（对位 t3code 的 broker）：
/// relay 要先 `authorizeDpop` 换端点，SSH 要先建隧道再在隧道上探测/握手。
pub trait Connector {
    fn probe(
        &self,
        endpoint: &Endpoint,
        expected_environment_id: Option<&str>,
    ) -> impl Future<Output = Result<ServerDescriptor, ConnectError>>;

    fn authenticate(
        &self,
        endpoint: &Endpoint,
        descriptor: &ServerDescriptor,
        credential: &str,
        client: &ClientInfo,
    ) -> impl Future<Output = Result<RemoteConnection, ConnectError>>;
}

/// 生产实现：`aacode_transport` 的探测 + 握手。
#[derive(Debug, Clone, Copy, Default)]
pub struct ClientConnector;

impl Connector for ClientConnector {
    async fn probe(
        &self,
        endpoint: &Endpoint,
        expected_environment_id: Option<&str>,
    ) -> Result<ServerDescriptor, ConnectError> {
        aacode_transport::fetch_descriptor(endpoint, expected_environment_id).await
    }

    async fn authenticate(
        &self,
        endpoint: &Endpoint,
        descriptor: &ServerDescriptor,
        credential: &str,
        client: &ClientInfo,
    ) -> Result<RemoteConnection, ConnectError> {
        aacode_transport::connect(endpoint, descriptor.clone(), credential, client).await
    }
}

/// 连接状态机对外可见的阶段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    /// 还没有开始连接（初始 / 不可重试失败后）。
    Disconnected,
    /// 探测对端（`GET /environment`），不发送凭据。
    Connecting,
    /// 已确认对端身份，正在做 WS 握手与认证。
    Authenticating,
    Ready {
        descriptor: ServerDescriptor,
        client_id: String,
    },
    /// 可重试的断开：`attempt` 从 1 开始递增，`reason` 给 UI 显示。
    Reconnecting { attempt: u32, reason: String },
}

/// supervisor 交给宿主的消息。
#[derive(Debug, Clone)]
pub enum Event {
    StateChanged(ConnectionState),
    /// 已认证连接上的服务端帧（一元应答 / 订阅流项）。
    Host(ServerFrame),
    /// 不可重试的失败（凭据被拒 / 协议或身份不匹配）：supervisor 已退出，
    /// 需要用户重新配对或改地址。
    Failed {
        reason: String,
        /// 结构化失败（供 diagnosis 消费）。
        failure: aacode_contracts::ConnectFailure,
    },
    /// 可恢复的问题（目录 / 凭据落盘失败等），不影响当前连接。
    Warning(String),
}

/// 退避参数。
#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    pub base: Duration,
    pub max: Duration,
    /// 连接稳定超过这个时长后，下一次断线从尝试 1 重新开始。
    pub reset_after: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            base: Duration::from_secs(1),
            max: Duration::from_secs(300),
            reset_after: Duration::from_secs(30),
        }
    }
}

impl RetryPolicy {
    /// 指数退避 + 抖动：`[ceiling/2, ceiling]`，ceiling 从 `2*base` 起、`max` 封顶。
    fn delay(&self, attempt: u32) -> Duration {
        let ceiling = (self.base * (1u32 << attempt.min(8))).min(self.max);
        let ceiling_ms = ceiling.as_millis().max(1) as u64;
        let jitter = clock::now_millis() % (ceiling_ms / 2 + 1);
        Duration::from_millis(ceiling_ms / 2 + jitter)
    }
}

/// 调用方手里的命令句柄：连接没就绪时命令先进队列，就绪后按序下发。
#[derive(Debug, Clone)]
pub struct ConnectionHandle {
    commands: mpsc::UnboundedSender<ClientMethod>,
}

impl ConnectionHandle {
    /// 发命令；`Err` 表示 supervisor 已退出（连接不可恢复）。
    pub fn send(&self, method: ClientMethod) -> Result<(), String> {
        self.commands
            .send(method)
            .map_err(|_| "连接已停止，命令未发送".to_owned())
    }
}

/// [`ConnectionManager::start`] 的产物：manager 交给宿主 spawn，事件流与命令句柄留在宿主。
pub struct Started<C: Connector, S: Storage> {
    pub manager: ConnectionManager<C, S>,
    pub handle: ConnectionHandle,
    pub events: mpsc::UnboundedReceiver<Event>,
}

/// 连接 supervisor。
///
/// 唯一 owner：探测、认证、退避、重连、凭据更新都只在这里发生；宿主只消费
/// [`Event`] 并往 [`ConnectionHandle`] 里发命令。
pub struct ConnectionManager<C: Connector, S: Storage> {
    connector: C,
    request: ConnectRequest,
    /// 当前使用的凭据：首次是配对码/引导令牌，认证成功后换成 server 下发的。
    credential: String,
    catalog: ConnectionCatalog<S>,
    /// 接入配置：把 target 解析成地址，配对时也会写一条。
    profiles: ConnectionProfiles<S>,
    credentials: Credentials<S>,
    policy: RetryPolicy,
    events: mpsc::UnboundedSender<Event>,
    commands: mpsc::UnboundedReceiver<ClientMethod>,
    /// 完整连接状态（真相源，供 diagnosis 消费）；投影仍走 Event::StateChanged。
    supervisor: SupervisorConnectionState,
}

impl<C: Connector, S: Storage> ConnectionManager<C, S> {
    /// 组装 manager 与宿主侧的句柄/事件流。不做 spawn：跑在哪个 runtime 由宿主决定。
    pub fn start(
        connector: C,
        request: ConnectRequest,
        catalog: ConnectionCatalog<S>,
        profiles: ConnectionProfiles<S>,
        credentials: Credentials<S>,
        policy: RetryPolicy,
    ) -> Started<C, S> {
        let (events_tx, events) = mpsc::unbounded_channel();
        let (commands_tx, commands) = mpsc::unbounded_channel();
        let credential = request.credential.clone();
        let manager = Self {
            connector,
            request,
            credential,
            catalog,
            profiles,
            credentials,
            policy,
            events: events_tx,
            commands,
            supervisor: SupervisorConnectionState {
                desired: true,
                ..SupervisorConnectionState::default()
            },
        };
        Started {
            manager,
            handle: ConnectionHandle {
                commands: commands_tx,
            },
            events,
        }
    }

    /// 一直跑到「不可重试的失败」或宿主丢弃事件流 / 命令句柄为止。
    pub async fn run(mut self) {
        let mut attempt: u32 = 0;
        self.transition(SupervisorConnectionPhase::Available, ConnectionState::Disconnected);
        loop {
            self.supervisor.attempt = attempt;
            self.transition(SupervisorConnectionPhase::Connecting, ConnectionState::Connecting);
            let reason = match self.connect_once().await {
                Ok((connection, endpoint)) => {
                    let stable_since = clock::now_millis();
                    self.supervisor.last_failure = None;
                    self.transition(SupervisorConnectionPhase::Connected, ConnectionState::Ready {
                        descriptor: connection.descriptor.clone(),
                        client_id: connection.client_id.clone(),
                    });
                    self.persist_session(&connection, &endpoint).await;
                    self.flush(&connection.outgoing);
                    let Some(reason) = self.serve(connection).await else {
                        // 宿主已经不要这个连接了（事件流/命令句柄关闭），别再重试。
                        return;
                    };
                    if clock::now_millis().saturating_sub(stable_since)
                        >= self.policy.reset_after.as_millis() as u64
                    {
                        attempt = 0;
                    }
                    reason
                }
                Err(error) => {
                    if !error.retryable() {
                        self.supervisor.last_failure = Some(error.failure().clone());
                        self.transition(SupervisorConnectionPhase::Blocked, ConnectionState::Disconnected);
                        let _ = self.events.send(Event::Failed {
                            reason: error.to_string(),
                            failure: error.failure().clone(),
                        });
                        return;
                    }
                    self.supervisor.last_failure = Some(error.failure().clone());
                    error.to_string()
                }
            };
            attempt = attempt.saturating_add(1);
            self.supervisor.attempt = attempt;
            self.supervisor.retry_at = Some(clock::now_millis() + self.policy.delay(attempt).as_millis() as u64);
            self.transition(SupervisorConnectionPhase::Backoff, ConnectionState::Reconnecting {
                attempt,
                reason,
            });
            clock::sleep(self.policy.delay(attempt)).await;        }
    }

    /// 探测 → 认证。失败原样返回，由 `run` 决定重试还是停。
    ///
    /// 地址在探测前解析出来（`ConnectionProfiles` 可能刚被配对写入），
    /// 一并返回给 `run`，落盘时不用再解析一次。
    async fn connect_once(&mut self) -> Result<(RemoteConnection, Endpoint), ConnectError> {
        // 首次配对先把接入配置落库；写失败不影响本次连接（下次重连会再试）。
        if let Some(profile) = self.request.profile_hint.clone()
            && let Err(error) = self.profiles.upsert(profile).await
        {
            self.warn(format!("连接配置写入失败: {error}"));
        }
        let endpoint = crate::resolve(&self.request.target, &self.profiles)?;
        let descriptor = self
            .connector
            .probe(&endpoint, self.request.expected_environment_id.as_deref())
            .await?;
        self.transition(SupervisorConnectionPhase::Connecting, ConnectionState::Authenticating);
        let connection = self
            .connector
            .authenticate(
                &endpoint,
                &descriptor,
                &self.credential,
                &self.request.client,
            )
            .await?;
        Ok((connection, endpoint))
    }

    /// 连接就绪后：记目录、记凭据，并检查凭据库是否需要更新。
    async fn persist_session(&mut self, connection: &RemoteConnection, endpoint: &Endpoint) {
        // 目录按接入配置 id 分条（主环境没有 id，退回按 environment_id 匹配）。
        let connection_id = match &self.request.target {
            ConnectionTarget::Primary { .. } => None,
            ConnectionTarget::Bearer { connection_id }
            | ConnectionTarget::Ssh { connection_id } => Some(connection_id.as_str()),
            // TODO(relay)：relay 的目录语义（按 environment_id 记一条）等 relay 落地再定。
            ConnectionTarget::Relay { .. } => None,
        };
        if let Err(error) = self
            .catalog
            .remember(&connection.descriptor, connection_id, &endpoint.host)
            .await
        {
            self.warn(format!("连接目录写入失败: {error}"));
        }
        // 凭据只在需要「下次自己连上」的到达方式下落库；主环境的凭据每次由引导
        // 文件提供，不存。
        if !connection.credential.is_empty() {
            if let Some(connection_id) = connection_id
                && let Err(error) = self
                    .credentials
                    .set(connection_id, &connection.credential)
                    .await
            {
                self.warn(format!("凭据写入失败: {error}"));
            }
            // 重试沿用 server 下发的长效凭据（配对码只在第一次有效）。
            self.credential = connection.credential.clone();
        }
    }

    /// 转发 server 事件、下发命令，直到连接断开或宿主离开。
    ///
    /// 返回 `Some(reason)` = 可重试断开；`None` = 宿主不再需要这个连接。
    async fn serve(&mut self, connection: RemoteConnection) -> Option<String> {
        let RemoteConnection {
            mut incoming,
            outgoing,
            ..
        } = connection;
        loop {
            tokio::select! {
                message = incoming.recv() => match message {
                    Some(message) => {
                        if self.events.send(Event::Host(message)).is_err() {
                            return None;
                        }
                    }
                    None => return Some("连接已关闭，正在重连…".to_owned()),
                },
                command = self.commands.recv() => {
                    // 命令句柄全部 drop 说明宿主已经不关心这条连接了。
                    let Some(command) = command else { return None };
                    if outgoing.send(command).is_err() {
                        return Some("命令通道已关闭，正在重连…".to_owned());
                    }
                }
            }
        }
    }

    /// 把就绪前积压的命令按序补发（无界通道本身就是队列）。
    fn flush(&mut self, outgoing: &CommandSender) {
        while let Ok(command) = self.commands.try_recv() {
            if outgoing.send(command).is_err() {
                break;
            }
        }
    }

    /// 更新 supervisor phase 并发出 UI 投影事件（单一入口，避免两处状态漂移）。
    fn transition(&mut self, phase: SupervisorConnectionPhase, state: ConnectionState) {
        self.supervisor.phase = phase;
        self.emit(state);
    }

    fn emit(&self, state: ConnectionState) {
        let _ = self.events.send(Event::StateChanged(state));
    }

    fn warn(&self, message: String) {
        let _ = self.events.send(Event::Warning(message));
    }
}

/// 测试专用的假 transport：按脚本返回探测/认证结果，并保留「server 端」通道。
#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex, PoisonError};

    use super::*;
    use crate::test_support::MemoryStorage;
    use aacode_contracts::{
    ConnectFailure, FailureReason, ClientFrame, ResponseError, ResponseResult};

    #[derive(Debug, Clone)]
    enum Step {
        ProbeFails(ConnectError),
        AuthFails(ConnectError),
        Connects,
    }

    /// server 端：往 `events` 推帧，从 `commands` 收客户端帧。
    struct Peer {
        /// `None` = 模拟掉线（发送端已丢弃）。
        events: Option<mpsc::Sender<ServerFrame>>,
        commands: mpsc::UnboundedReceiver<ClientFrame>,
    }

    #[derive(Clone, Default)]
    struct FakeConnector {
        steps: Arc<Mutex<VecDeque<Step>>>,
        peers: Arc<Mutex<Vec<Peer>>>,
        seen_credentials: Arc<Mutex<Vec<String>>>,
        seen_clients: Arc<Mutex<Vec<ClientInfo>>>,
    }

    impl FakeConnector {
        fn scripted(steps: impl IntoIterator<Item = Step>) -> Self {
            Self {
                steps: Arc::new(Mutex::new(steps.into_iter().collect())),
                peers: Arc::default(),
                seen_credentials: Arc::default(),
                seen_clients: Arc::default(),
            }
        }

        fn peer_count(&self) -> usize {
            self.peers.lock().unwrap_or_else(PoisonError::into_inner).len()
        }

        fn peers_guard(&self) -> std::sync::MutexGuard<'_, Vec<Peer>> {
            self.peers.lock().unwrap_or_else(PoisonError::into_inner)
        }

        fn push_event(&self, index: usize, message: String) {
            let peers = self.peers_guard();
            let sender = peers
                .get(index)
                .and_then(|peer| peer.events.as_ref())
                .expect("连接不存在或已断开");
            sender
                .try_send(ServerFrame::Response {
                    request_id: 1,
                    result: ResponseResult::Error(ResponseError::rejected(message)),
                })
                .expect("server 端事件通道已关闭");
        }

        /// 等 server 端收到一条方法调用（控制帧不是这里要等的东西，跳过）。
        async fn take_command(&self, index: usize) -> ClientMethod {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            loop {
                {
                    let mut peers = self.peers_guard();
                    let peer = peers.get_mut(index).expect("连接不存在");
                    if let Ok(frame) = peer.commands.try_recv() {
                        if let ClientFrame::Request { method, .. } = frame {
                            return method;
                        }
                    }
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "server 端没收到命令"
                );
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }

        /// 模拟 server 掉线：丢掉这一条连接的事件发送端。
        fn disconnect(&self, index: usize) {
            let mut peers = self.peers_guard();
            if let Some(peer) = peers.get_mut(index) {
                peer.events = None;
            }
        }

        fn credentials(&self) -> Vec<String> {
            self.seen_credentials
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        fn clients(&self) -> Vec<ClientInfo> {
            self.seen_clients
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }
    }

    impl Connector for FakeConnector {
        async fn probe(
            &self,
            _endpoint: &Endpoint,
            _expected_server_id: Option<&str>,
        ) -> Result<ServerDescriptor, ConnectError> {
            let next = self
                .steps
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .front()
                .cloned();
            match next {
                Some(Step::ProbeFails(error)) => {
                    self.steps
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .pop_front();
                    Err(error)
                }
                // 认证失败也要先探测成功；Connects / 脚本耗尽都返回同一个 descriptor。
                _ => Ok(descriptor()),
            }
        }

        async fn authenticate(
            &self,
            _endpoint: &Endpoint,
            descriptor: &ServerDescriptor,
            credential: &str,
            client: &ClientInfo,
        ) -> Result<RemoteConnection, ConnectError> {
            self.seen_credentials
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(credential.to_owned());
            self.seen_clients
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(client.clone());
            let next = self
                .steps
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pop_front();
            if let Some(Step::AuthFails(error)) = next {
                return Err(error);
            }
            let (events_tx, events_rx) = mpsc::channel(64);
            let (commands_tx, commands_rx) = mpsc::unbounded_channel::<ClientFrame>();
            self.peers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Peer {
                    events: Some(events_tx),
                    commands: commands_rx,
                });
            Ok(RemoteConnection {
                descriptor: descriptor.clone(),
                credential: "server-token".to_owned(),
                client_id: "client-1".to_owned(),
                outgoing: CommandSender::new(commands_tx),
                incoming: events_rx,
            })
        }
    }

    fn descriptor() -> ServerDescriptor {
        ServerDescriptor {
            environment: aacode_contracts::ExecutionEnvironmentDescriptor {
                environment_id: "s1".into(),
                label: "测试 server".into(),
                platform: "linux".into(),
                machine: None,
                version: "2027.1.1".into(),
                channel: aacode_contracts::ServerChannel::Stable,
                protocol_version: aacode_contracts::PROTOCOL_VERSION,
            },
            auth: aacode_contracts::ServerAuthDescriptor::default(),
        }
    }

    fn fast_policy() -> RetryPolicy {
        RetryPolicy {
            base: Duration::from_millis(1),
            max: Duration::from_millis(5),
            reset_after: Duration::from_secs(60),
        }
    }

    async fn start(connector: FakeConnector, store: MemoryStorage) -> (ConnectionHandle, mpsc::UnboundedReceiver<Event>) {
        let request = ConnectRequest::pairing("127.0.0.1:19999", "pairing-code")
            .expecting("s1")
            .identifying(local_client(ClientKind::Cli, "test"));
        start_with(connector, store, request).await
    }

    /// 用指定请求起 supervisor（配置库与目录/凭据共用同一份内存存储）。
    async fn start_with(
        connector: FakeConnector,
        store: MemoryStorage,
        request: ConnectRequest,
    ) -> (ConnectionHandle, mpsc::UnboundedReceiver<Event>) {
        let catalog = ConnectionCatalog::load(store.clone()).await.unwrap();
        let profiles = ConnectionProfiles::empty(store.clone());
        let credentials = Credentials::load(store).await.unwrap();
        let started = ConnectionManager::start(
            connector,
            request,
            catalog,
            profiles,
            credentials,
            fast_policy(),
        );
        tokio::spawn(started.manager.run());
        (started.handle, started.events)
    }

    /// 取下一条事件；超时直接失败（避免测试挂死）。
    async fn next_event(events: &mut mpsc::UnboundedReceiver<Event>) -> Option<Event> {
        tokio::time::timeout(Duration::from_secs(2), events.recv())
            .await
            .expect("等待事件超时")
    }

    async fn next_state(events: &mut mpsc::UnboundedReceiver<Event>) -> Option<ConnectionState> {
        loop {
            match next_event(events).await {
                Some(Event::StateChanged(state)) => return Some(state),
                // Host / Warning 在状态断言里跳过。
                Some(_) => continue,
                None => return None,
            }
        }
    }

    #[tokio::test]
    async fn connects_and_forwards_both_directions() {
        let connector = FakeConnector::scripted([Step::Connects]);
        let store = MemoryStorage::default();
        let (handle, mut events) = start(connector.clone(), store.clone()).await;

        assert_eq!(
            next_state(&mut events).await,
            Some(ConnectionState::Disconnected)
        );
        assert_eq!(next_state(&mut events).await, Some(ConnectionState::Connecting));
        assert_eq!(next_state(&mut events).await, Some(ConnectionState::Authenticating));
        match next_state(&mut events).await {
            Some(ConnectionState::Ready { descriptor, client_id }) => {
                assert_eq!(descriptor.environment.environment_id, "s1");
                assert_eq!(client_id, "client-1");
            }
            other => panic!("期望 Ready，实际 {other:?}"),
        }

        // server → client
        connector.push_event(0, "boom".to_owned());
        match next_event(&mut events).await {
            Some(Event::Host(ServerFrame::Response {
                result: ResponseResult::Error(error),
                ..
            })) => assert_eq!(error.message(), "boom"),
            other => panic!("期望 Host，实际 {other:?}"),
        }

        // client → server
        handle
            .send(ClientMethod::ThreadList)
            .expect("连接就绪后命令应能发出");
        assert!(matches!(
            connector.take_command(0).await,
            ClientMethod::ThreadList
        ));

        // 目录与凭据都落盘了，并且是分开的 key。
        let catalog_text = store.load(crate::CATALOG_KEY).await.unwrap().unwrap();
        assert!(catalog_text.contains("s1"));
        assert!(!catalog_text.contains("server-token"), "目录不该含凭据");
        let credentials_text = store.load(crate::CREDENTIALS_KEY).await.unwrap().unwrap();
        assert!(credentials_text.contains("server-token"));

        // 自报身份随认证一起发出（server 端「谁连过」列表用）。
        let clients = connector.clients();
        assert_eq!(clients.len(), 1);
        assert_eq!(clients[0].kind, ClientKind::Cli);
        assert_eq!(clients[0].version, "test");
    }

    #[tokio::test]
    async fn probe_failure_retries_then_connects() {
        let connector = FakeConnector::scripted([
            Step::ProbeFails(ConnectError::Unreachable(ConnectFailure::new(FailureReason::Network, "拒绝连接"))),
            Step::Connects,
        ]);
        let (_handle, mut events) = start(connector, MemoryStorage::default()).await;

        assert_eq!(
            next_state(&mut events).await,
            Some(ConnectionState::Disconnected)
        );
        assert_eq!(next_state(&mut events).await, Some(ConnectionState::Connecting));
        match next_state(&mut events).await {
            Some(ConnectionState::Reconnecting { attempt, reason }) => {
                assert_eq!(attempt, 1);
                assert!(reason.contains("拒绝连接"));
            }
            other => panic!("期望 Reconnecting，实际 {other:?}"),
        }
        assert_eq!(next_state(&mut events).await, Some(ConnectionState::Connecting));
        assert_eq!(next_state(&mut events).await, Some(ConnectionState::Authenticating));
        assert!(matches!(
            next_state(&mut events).await,
            Some(ConnectionState::Ready { .. })
        ));
    }

    #[tokio::test]
    async fn auth_rejection_is_terminal() {
        let connector = FakeConnector::scripted([Step::AuthFails(ConnectError::Rejected(ConnectFailure::new(
            FailureReason::Authentication,
            "认证失败: 配对码错误",
        )))]);
        let (_handle, mut events) = start(connector, MemoryStorage::default()).await;

        assert_eq!(
            next_state(&mut events).await,
            Some(ConnectionState::Disconnected)
        );
        assert_eq!(next_state(&mut events).await, Some(ConnectionState::Connecting));
        assert_eq!(next_state(&mut events).await, Some(ConnectionState::Authenticating));
        // 不可重试失败：先回到 Disconnected（终态），再报原因。
        assert_eq!(
            next_state(&mut events).await,
            Some(ConnectionState::Disconnected)
        );
        match next_event(&mut events).await {
            Some(Event::Failed { reason, .. }) => {
                assert!(reason.contains("配对码错误"), "实际: {reason}");
            }
            other => panic!("期望 Failed，实际 {other:?}"),
        }
        // supervisor 已退出：事件流关闭，且没有再出现 Reconnecting。
        assert!(next_event(&mut events).await.is_none());
    }

    #[tokio::test]
    async fn disconnect_reconnects() {
        let connector = FakeConnector::scripted([Step::Connects, Step::Connects]);
        let (_handle, mut events) = start(connector.clone(), MemoryStorage::default()).await;

        assert_eq!(
            next_state(&mut events).await,
            Some(ConnectionState::Disconnected)
        );
        assert_eq!(next_state(&mut events).await, Some(ConnectionState::Connecting));
        assert_eq!(next_state(&mut events).await, Some(ConnectionState::Authenticating));
        assert!(matches!(
            next_state(&mut events).await,
            Some(ConnectionState::Ready { .. })
        ));

        // server 端掉线：丢掉这一条连接的两端通道。
        connector.disconnect(0);

        match next_state(&mut events).await {
            Some(ConnectionState::Reconnecting { attempt, .. }) => assert_eq!(attempt, 1),
            other => panic!("期望 Reconnecting，实际 {other:?}"),
        }
        assert_eq!(next_state(&mut events).await, Some(ConnectionState::Connecting));
        assert_eq!(next_state(&mut events).await, Some(ConnectionState::Authenticating));
        assert!(matches!(
            next_state(&mut events).await,
            Some(ConnectionState::Ready { .. })
        ));
        assert_eq!(connector.peer_count(), 2);
    }

    #[tokio::test]
    async fn commands_before_ready_are_queued_then_flushed() {
        let connector = FakeConnector::scripted([
            Step::ProbeFails(ConnectError::Unreachable(ConnectFailure::new(FailureReason::Network, "还没起来"))),
            Step::Connects,
        ]);
        let (handle, mut events) = start(connector.clone(), MemoryStorage::default()).await;

        // 连接还没就绪就发命令：不该丢，也不该报错。
        handle.send(ClientMethod::AgentList).unwrap();

        loop {
            match next_event(&mut events).await {
                Some(Event::StateChanged(ConnectionState::Ready { .. })) => break,
                Some(_) => continue,
                None => panic!("supervisor 提前退出"),
            }
        }
        let command = connector.take_command(0).await;
        assert!(matches!(command, ClientMethod::AgentList));
    }

    #[tokio::test]
    async fn reconnects_use_server_issued_credential() {
        let connector = FakeConnector::scripted([Step::Connects, Step::Connects]);
        let (_handle, mut events) = start(connector.clone(), MemoryStorage::default()).await;

        loop {
            match next_event(&mut events).await {
                Some(Event::StateChanged(ConnectionState::Ready { .. })) => break,
                Some(_) => continue,
                None => panic!("supervisor 提前退出"),
            }
        }
        connector.disconnect(0);
        loop {
            match next_event(&mut events).await {
                Some(Event::StateChanged(ConnectionState::Ready { .. })) => break,
                Some(_) => continue,
                None => panic!("supervisor 提前退出"),
            }
        }
        assert_eq!(connector.credentials(), vec!["pairing-code", "server-token"]);
    }

    /// 首次配对：配置在连上之前就落库，重连不用再带地址。
    #[tokio::test]
    async fn pairing_persists_profile() {
        let connector = FakeConnector::scripted([Step::Connects]);
        let store = MemoryStorage::default();
        let (_handle, mut events) = start(connector, store.clone()).await;

        loop {
            match next_event(&mut events).await {
                Some(Event::StateChanged(ConnectionState::Ready { .. })) => break,
                Some(_) => continue,
                None => panic!("supervisor 提前退出"),
            }
        }

        // 重新读一份配置库：配对写入的 profile 确实落盘了。
        let profiles = ConnectionProfiles::load(store).await.unwrap();
        let profile = profiles
            .get(&ConnectionId::new("127.0.0.1:19999"))
            .expect("配对后应有接入配置");
        assert_eq!(
            profile.kind,
            ProfileKind::Bearer {
                host: "127.0.0.1:19999".to_owned(),
                environment_id: None,
            }
        );
    }

    /// 存档直连指向不存在的配置：地址解析不出来，不可重试，也不该去探测。
    #[tokio::test]
    async fn direct_without_profile_is_terminal() {
        let connector = FakeConnector::scripted([Step::Connects]);
        let request = ConnectRequest::new(ConnectionTarget::bearer("missing"), "code");
        let (_handle, mut events) = start_with(connector, MemoryStorage::default(), request).await;

        assert_eq!(
            next_state(&mut events).await,
            Some(ConnectionState::Disconnected)
        );
        assert_eq!(next_state(&mut events).await, Some(ConnectionState::Connecting));
        assert_eq!(
            next_state(&mut events).await,
            Some(ConnectionState::Disconnected)
        );
        match next_event(&mut events).await {
            Some(Event::Failed { reason, .. }) => {
                assert!(reason.contains("missing"), "实际: {reason}");
            }
            other => panic!("期望 Failed，实际 {other:?}"),
        }
        // 终态：supervisor 已退出，不会退避重连。
        assert!(next_event(&mut events).await.is_none());
    }

    #[test]
    fn backoff_grows_and_is_capped() {
        let policy = RetryPolicy::default();
        let first = policy.delay(1);
        let later = policy.delay(6);
        assert!(first >= Duration::from_secs(1));
        assert!(later <= Duration::from_secs(300));
        assert!(later > first);
    }
}
