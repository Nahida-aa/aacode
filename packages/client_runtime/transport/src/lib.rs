//! aacode-server 的 Rust 传输层：只做机制，不做路由。
//!
//! - [`Endpoint`]：已解析的直连地址（host:port），由连接层解析后传进来
//! - [`fetch_descriptor`]：配对前读 `GET /environment`，校验协议版本与期望身份
//! - [`connect`]：在已校验的 descriptor 上做 WebSocket 握手 + 认证
//! - [`RemoteConnection`]：认证后的命令 / 事件两个通道
//!
//! 这里不认识「怎么到达」（主环境 / 存档直连 / relay / SSH）：那是
//! `aacode_connection` 的 `ConnectionTarget` 的事，由连接层按地址或接入配置
//! 解析成 [`Endpoint`] 再交进来。凭据同样由调用方单独给。
//!
//! 顺序是固定的「探测 → 校验身份/协议 → 才发送凭据」，凭据不会发给地址上
//! 跑着的其它服务（ADR 0006）。目录、凭据持久化与重连都在 `aacode_connection`，
//! 这里只管一条连接本身。
//!
//! 传输按 feature 切：`native`（默认）用 reqwest + tokio-tungstenite；
//! `browser`（wasm32）用 gloo-net。

#[cfg(all(feature = "native", feature = "browser"))]
compile_error!(
    "feature \"native\" 与 \"browser\" 互斥：浏览器端用 --no-default-features --features browser"
);

#[cfg(all(feature = "browser", not(target_arch = "wasm32")))]
compile_error!("feature \"browser\" 只在 wasm32 上可用");

#[cfg(all(feature = "native", target_arch = "wasm32"))]
compile_error!(
    "feature \"native\" 不支持 wasm32：请用 --no-default-features --features browser"
);

use std::sync::Arc;

#[cfg(feature = "native")]
use std::time::Duration;

use aacode_contracts::{
    ConnectFailure, FailureReason,
    AuthFailure, AuthRequest, ClientFrame, ClientInfo, ClientMethod, PROTOCOL_VERSION,
    ResponseResult, ResponseValue, SUPPORTED_PROTOCOL_MIN, ServerDescriptor, ServerFrame,
    protocol_compatible,
};
use aacode_rpc::ClientRpc;
use futures::{SinkExt, StreamExt};
use tokio::sync::{mpsc, oneshot};

/// 请求的应答类型由 `aacode_rpc` 定义：调用方不必再单独依赖它。
pub use aacode_rpc::{CallError, Method, Reply, RequestError};

/// 已解析的直连地址（host:port）。凭据仍由调用方单独给。
///
/// 传输层只认这个类型：地址要么来自主环境（宿主 / 页面给），要么由连接层按
/// `ConnectionId` 从接入配置里查出来。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Endpoint {
    pub host: String,
}

/// 连接失败。分类决定「要不要重试」（需求 R6）：
/// 只有 [`ConnectError::Unreachable`] 值得退避重试；身份/协议不匹配、凭据
/// 被拒、接入配置缺失都要用户介入。`Display` 只给人类看的文案，不带分类前缀。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectError {
    /// 网络不可达 / 连接中断 / 认证超时：可重试。
    Unreachable(ConnectFailure),
    /// 地址上的服务不是预期的 aacode-server，或协议版本不在支持区间：不可重试。
    Incompatible(ConnectFailure),
    /// 凭据被 server 拒绝：不可重试，需要重新配对。
    Rejected(ConnectFailure),
    /// 接入配置缺失或不匹配（例如 target 指向的连接配置已不存在）：不可重试。
    Misconfigured(ConnectFailure),
    /// 该接入方式还没实现（relay / SSH）：不可重试。
    Unsupported(ConnectFailure),
}

impl ConnectError {
    pub fn retryable(&self) -> bool {
        matches!(self, Self::Unreachable(_))
    }

    pub fn message(&self) -> &str {
        let failure = match self {
            Self::Unreachable(failure)
            | Self::Incompatible(failure)
            | Self::Rejected(failure)
            | Self::Misconfigured(failure)
            | Self::Unsupported(failure) => failure,
        };
        &failure.detail
    }

    /// 结构化失败（供 diagnosis 模块消费）。
    pub fn failure(&self) -> &ConnectFailure {
        match self {
            Self::Unreachable(failure)
            | Self::Incompatible(failure)
            | Self::Rejected(failure)
            | Self::Misconfigured(failure)
            | Self::Unsupported(failure) => failure,
        }
    }
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for ConnectError {}

/// 已建立并完成认证的连接：往 `outgoing` 发命令，从 `incoming` 收帧。
pub struct RemoteConnection {
    pub descriptor: ServerDescriptor,
    /// 认证后应保存的凭据：server 下发的**本客户端**凭据（本机引导路径则是引导令牌）。
    pub credential: String,
    /// server 给本次连接的身份，用于判断广播消息是不是自己发起的。
    pub client_id: String,
    pub outgoing: CommandSender,
    /// 服务端帧：一元方法的应答（带 `request_id`）与订阅流项（`request_id` = 流 id）。
    ///
    /// **有界**：读循环往里写，消费方不读时它就停手，socket 缓冲随之涨满，
    /// server 端再靠确认游标 / 写队列发现这条连接跟不上。客户端不会无界堆帧。
    pub incoming: mpsc::Receiver<ServerFrame>,
}

/// 请求应答超时：server 不回就明确失败，别让调用方一直挂着。
#[cfg(feature = "native")]
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

#[cfg(feature = "browser")]
const REQUEST_TIMEOUT_MS: u32 = 10_000;

/// 心跳间隔：每这么久发一条 `ping`（server 回 `pong`）。
#[cfg(feature = "native")]
const PING_INTERVAL: Duration = Duration::from_secs(5);
#[cfg(feature = "browser")]
const PING_INTERVAL_MS: u32 = 5_000;

/// 多久没收到**任何**帧就认定连接已死（半开 TCP 不会自己报错）。
///
/// 比心跳间隔宽：server 忙一小会儿、或者网络抖一下不该被误判。对齐 t3code
/// 的 `PING_TIMEOUT = 15 seconds`。
#[cfg(feature = "native")]
const READ_TIMEOUT: Duration = Duration::from_secs(15);
#[cfg(feature = "browser")]
const READ_TIMEOUT_MS: u32 = 15_000;

/// `incoming` 的容量：消费方积压上限（见 [`RemoteConnection::incoming`]）。
const INCOMING_QUEUE: usize = 1024;

/// 每收下多少项发一次累计确认。
///
/// 逐项确认会把上游帧数翻倍，成批确认让「已收到」的粒度停在几十项，
/// 远小于 server 端 [`aacode_rpc`] 的未确认预算。项数而不是序号跨度：
/// 快照 / 配置这类无序号项也要算进去，否则 server 永远释放不了它们的预算。
const ACK_BATCH: usize = 16;

/// 定时发心跳。发送通道关闭（连接已断）就停。
#[cfg(feature = "native")]
fn spawn_pinger(tx: mpsc::UnboundedSender<ClientFrame>) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(PING_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // `interval` 的第一次 tick 立即完成：先吞掉它，认证后隔一个间隔再发。
        ticker.tick().await;
        loop {
            ticker.tick().await;
            if tx.send(ClientFrame::Ping).is_err() {
                break;
            }
        }
    });
}

#[cfg(feature = "browser")]
fn spawn_pinger(tx: mpsc::UnboundedSender<ClientFrame>) {
    use gloo_timers::future::TimeoutFuture;

    wasm_bindgen_futures::spawn_local(async move {
        loop {
            TimeoutFuture::new(PING_INTERVAL_MS).await;
            if tx.send(ClientFrame::Ping).is_err() {
                break;
            }
        }
    });
}

impl RemoteConnection {
    /// 发一条请求并等它的应答。
    ///
    /// 与 [`CommandSender::send`] 的区别：这里认领 `request_id`，应答、拒绝、
    /// 断开、超时都变成返回值。应答**仍会**出现在 `incoming` 里——状态驱动的
    /// 客户端（桌面端 / Web）靠那条流更新界面。
    #[cfg(feature = "native")]
    pub async fn request(&self, method: ClientMethod) -> Result<Reply, RequestError> {
        Reply::from_result(self.request_result(method).await?)
    }

    /// 与 [`Self::request`] 相同，但保留 server 原始应答：类型化调用要自己解错误。
    #[cfg(feature = "native")]
    async fn request_result(&self, method: ClientMethod) -> Result<ResponseResult, RequestError> {
        let (request_id, mut rx) = self.begin_request(method)?;
        match tokio::time::timeout(REQUEST_TIMEOUT, &mut rx).await {
            Ok(result) => result.map_err(|_| RequestError::Closed),
            Err(_) => {
                // 超时 = 调用方不要这个结果了：让 server 别再为它干活（RPC 级中断）。
                // 中断失败（连接已关）不影响这里的返回值。
                let _ = self
                    .outgoing
                    .send_frame(ClientFrame::Interrupt { request_id });
                Err(RequestError::Timeout)
            }
        }
    }

    #[cfg(feature = "browser")]
    pub async fn request(&self, method: ClientMethod) -> Result<Reply, RequestError> {
        Reply::from_result(self.request_result(method).await?)
    }

    /// 与 [`Self::request`] 相同，但保留 server 原始应答：类型化调用要自己解错误。
    #[cfg(feature = "browser")]
    async fn request_result(&self, method: ClientMethod) -> Result<ResponseResult, RequestError> {
        use futures::future::{Either, select};
        use gloo_timers::future::TimeoutFuture;

        // 浏览器没有 tokio 定时器，超时用 gloo-timers。
        let (request_id, rx) = self.begin_request(method)?;
        match select(rx, Box::pin(TimeoutFuture::new(REQUEST_TIMEOUT_MS))).await {
            Either::Left((result, _)) => result.map_err(|_| RequestError::Closed),
            Either::Right(_) => {
                let _ = self
                    .outgoing
                    .send_frame(ClientFrame::Interrupt { request_id });
                Err(RequestError::Timeout)
            }
        }
    }

    /// 类型化调用：请求按 [`Method`] 契约封装，应答按同一契约解码。
    ///
    /// 与 [`Self::request`] 只差两步：请求载荷由 `M::encode` 封成 [`ClientMethod`]，
    /// 应答再由 `M::decode` 取出载荷。失败分两类：`M::Error` 是方法声明的领域拒绝，
    /// 其余（未认证 / 被中断 / 形状不符）归 [`CallError::Server`] / [`CallError::Request`]。
    pub async fn call<M: Method>(
        &self,
        request: M::Request,
    ) -> Result<M::Response, CallError<M::Error>> {
        let result = self
            .request_result(M::encode(request))
            .await
            .map_err(CallError::Request)?;
        match result {
            ResponseResult::Ok { value } => M::decode(Reply::Value(value))
                .map_err(|message| CallError::Request(RequestError::Malformed(message))),
            ResponseResult::Ack => M::decode(Reply::Ack)
                .map_err(|message| CallError::Request(RequestError::Malformed(message))),
            ResponseResult::Error(error) => Err(match M::decode_error(error) {
                Ok(error) => CallError::Rejected(error),
                Err(server) => CallError::Server(server),
            }),
        }
    }

    /// 先登记等待者再发送：两步用同一个请求号，应答不会错配。
    fn begin_request(
        &self,
        method: ClientMethod,
    ) -> Result<(u64, oneshot::Receiver<ResponseResult>), RequestError> {
        let rpc = self.outgoing.rpc();
        let request_id = rpc.next_request_id();
        let rx = rpc.wait(request_id);
        self.outgoing
            .send_with(request_id, method)
            .map_err(|_| RequestError::Closed)?;
        Ok((request_id, rx))
    }
}

/// 命令发送端：每帧自动补一个自增 `request_id`，调用方据此认领应答。
///
/// 请求号由 [`ClientRpc`] 分配并与等待者表共用：`send` 是 fire-and-forget，
/// [`RemoteConnection::request`] 才登记等待者；订阅方法拿返回的号当流 id。
#[derive(Clone)]
pub struct CommandSender {
    tx: mpsc::UnboundedSender<ClientFrame>,
    rpc: Arc<ClientRpc>,
}

impl CommandSender {
    /// 包一条已建立的新通道（测试替身也用它；自带一份请求号）。
    pub fn new(tx: mpsc::UnboundedSender<ClientFrame>) -> Self {
        Self::with_rpc(tx, Arc::new(ClientRpc::new()))
    }

    /// 与读循环共用同一份请求号/等待者表，应答才能归到发起方。
    pub fn with_rpc(tx: mpsc::UnboundedSender<ClientFrame>, rpc: Arc<ClientRpc>) -> Self {
        Self { tx, rpc }
    }

    pub fn rpc(&self) -> Arc<ClientRpc> {
        Arc::clone(&self.rpc)
    }

    /// 发一条客户端方法，返回它的请求号。`Err` = 连接已关闭。
    pub fn send(&self, method: ClientMethod) -> Result<u64, String> {
        let request_id = self.rpc.next_request_id();
        self.send_with(request_id, method)?;
        Ok(request_id)
    }

    fn send_with(&self, request_id: u64, method: ClientMethod) -> Result<(), String> {
        self.send_frame(ClientFrame::request(request_id, method))
    }

    /// 发一条原样帧（心跳 / 确认 / 中断也走这里，和请求共用一条有序通道）。
    pub fn send_frame(&self, frame: ClientFrame) -> Result<(), String> {
        self.tx
            .send(frame)
            .map_err(|_| "连接已关闭，命令未发送".to_owned())
    }
}

/// 探测地址：`GET /environment`（只支持明文 http，和 server 的监听方式一致）。
fn descriptor_url(host: &str) -> String {
    let host = host
        .trim_end_matches('/')
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    format!("{}://{host}/environment", http_scheme())
}

/// 探测用的 scheme：浏览器里跟随页面（https 页面只能请求 https），native 恒为 http。
#[cfg(feature = "native")]
fn http_scheme() -> &'static str {
    "http"
}

/// 浏览器里跟随页面协议：页面走 https 时同源 server 也必须用 https/wss，
/// 否则会被浏览器当作混合内容拦掉（Tailscale serve / 隧道场景）。
#[cfg(feature = "browser")]
fn http_scheme() -> &'static str {
    if page_is_secure() { "https" } else { "http" }
}

#[cfg(feature = "browser")]
fn ws_scheme() -> &'static str {
    if page_is_secure() { "wss" } else { "ws" }
}

#[cfg(feature = "browser")]
fn page_is_secure() -> bool {
    web_sys::window()
        .and_then(|window| window.location().protocol().ok())
        .is_some_and(|protocol| protocol == "https:")
}

/// 协议版本与（可选的）期望身份不匹配时明确报错，不猜。
fn check_descriptor(
    descriptor: ServerDescriptor,
    expected_environment_id: Option<&str>,
) -> Result<ServerDescriptor, ConnectError> {
    if !protocol_compatible(descriptor.environment.protocol_version) {
        return Err(ConnectError::Incompatible(ConnectFailure::new(FailureReason::Unsupported, format!(
            "server {} 的协议版本 {} 不在客户端支持区间 {}..={}",
            descriptor.environment.environment_id,
            descriptor.environment.protocol_version,
            SUPPORTED_PROTOCOL_MIN,
            PROTOCOL_VERSION
        ))));
    }
    if let Some(expected) = expected_environment_id
        && expected != descriptor.environment.environment_id
    {
        return Err(ConnectError::Incompatible(ConnectFailure::new(FailureReason::Unsupported, format!(
            "server 身份不匹配：期望 {expected}，地址上是 {}",
            descriptor.environment.environment_id
        ))));
    }
    Ok(descriptor)
}

/// 配对前读 server 描述（native：reqwest）。
#[cfg(feature = "native")]
pub async fn fetch_descriptor(
    endpoint: &Endpoint,
    expected_environment_id: Option<&str>,
) -> Result<ServerDescriptor, ConnectError> {
    let url = descriptor_url(&endpoint.host);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|error| ConnectError::Unreachable(ConnectFailure::new(FailureReason::Network, format!("创建 HTTP 客户端失败: {error}"))))?;
    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|error| ConnectError::Unreachable(ConnectFailure::new(FailureReason::Network, format!("连接 {url} 失败: {error}"))))?;
    if !response.status().is_success() {
        return Err(ConnectError::Incompatible(ConnectFailure::new(FailureReason::Unsupported, format!(
            "server 不兼容: {url} 返回 {}",
            response.status()
        ))));
    }
    let descriptor: ServerDescriptor = response.json().await.map_err(|error| {
        ConnectError::Incompatible(ConnectFailure::new(FailureReason::Unsupported, format!(
            "server 不兼容: {url} 返回的不是 aacode-server 描述（{error}）"
        )))
    })?;
    check_descriptor(descriptor, expected_environment_id)
}

/// 配对前读 server 描述（browser：gloo-net fetch，浏览器自己管超时）。
#[cfg(feature = "browser")]
pub async fn fetch_descriptor(
    endpoint: &Endpoint,
    expected_environment_id: Option<&str>,
) -> Result<ServerDescriptor, ConnectError> {
    let url = descriptor_url(&endpoint.host);
    let response = gloo_net::http::Request::get(&url)
        .send()
        .await
        .map_err(|error| ConnectError::Unreachable(ConnectFailure::new(FailureReason::Network, format!("连接 {url} 失败: {error}"))))?;
    if !response.ok() {
        return Err(ConnectError::Incompatible(ConnectFailure::new(FailureReason::Unsupported, format!(
            "server 不兼容: {url} 返回 {}",
            response.status()
        ))));
    }
    let descriptor: ServerDescriptor = response.json().await.map_err(|error| {
        ConnectError::Incompatible(ConnectFailure::new(FailureReason::Unsupported, format!(
            "server 不兼容: {url} 返回的不是 aacode-server 描述（{error}）"
        )))
    })?;
    check_descriptor(descriptor, expected_environment_id)
}

/// 握手：在已探测并校验过的 descriptor 上连 WS → 发 Auth → 等 AuthResult。
///
/// descriptor 由调用方传入（来自 [`fetch_descriptor`]），避免重复探测、
/// 也保证「先校验身份再发凭据」不会被绕过。`client` 是自报身份（展示用），
/// 其中的协议版本由这里按 [`PROTOCOL_VERSION`] 覆盖。
pub async fn connect(
    endpoint: &Endpoint,
    descriptor: ServerDescriptor,
    credential: &str,
    client: &ClientInfo,
) -> Result<RemoteConnection, ConnectError> {
    handshake(&endpoint.host, descriptor, credential, client).await
}

/// 认证消息里的客户端身份：协议版本以本 crate 的常量为准，不信任调用方填的值。
fn auth_method(credential: &str, client: &ClientInfo) -> ClientMethod {
    ClientMethod::Auth(AuthRequest {
        credential: credential.to_owned(),
        client: ClientInfo {
            protocol_version: PROTOCOL_VERSION,
            ..client.clone()
        },
        cwd: auth_cwd(),
    })
}

/// 认证消息里带的工作目录：浏览器没有本机 cwd，交给 server 决定默认值。
#[cfg(feature = "native")]
fn auth_cwd() -> Option<String> {
    std::env::current_dir()
        .ok()
        .map(|path| path.to_string_lossy().into_owned())
}

#[cfg(feature = "browser")]
fn auth_cwd() -> Option<String> {
    None
}

/// 认证超时：server 一直不回 AuthResult 时不要卡死。
#[cfg(feature = "native")]
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);

#[cfg(feature = "browser")]
const AUTH_TIMEOUT_MS: u32 = 10_000;

/// native 握手（tokio-tungstenite）。
#[cfg(feature = "native")]
async fn handshake(
    host: &str,
    descriptor: ServerDescriptor,
    credential: &str,
    client: &ClientInfo,
) -> Result<RemoteConnection, ConnectError> {
    use tokio_tungstenite::tungstenite::Message;

    let url = format!("ws://{}/ws", host.trim_end_matches('/'));
    let (ws, _) = tokio_tungstenite::connect_async(&url)
        .await
        .map_err(|error| ConnectError::Unreachable(ConnectFailure::new(FailureReason::Network, format!("连接 {url} 失败: {error}"))))?;
    let (mut writer, mut reader) = ws.split();

    writer
        .send(Message::Text(
            ClientFrame::request(0, auth_method(credential, client))
                .to_json()
                .into(),
        ))
        .await
        .map_err(|error| ConnectError::Unreachable(ConnectFailure::new(FailureReason::Network, error.to_string())))?;

    // 等认证结果；其它帧先缓存，连接建立后按协议顺序回放。
    let mut pending = Vec::new();
    let (client_id, credential) = loop {
        let frame = tokio::time::timeout(AUTH_TIMEOUT, reader.next())
            .await
            .map_err(|_| {
                ConnectError::Unreachable(ConnectFailure::new(FailureReason::Network, "认证超时：server 没有回 AuthResult".to_owned()))
            })?;
        let Some(Ok(Message::Text(text))) = frame else {
            return Err(ConnectError::Unreachable(ConnectFailure::new(FailureReason::Network, "认证期间连接断开".to_owned())));
        };
        let Some(frame) = ServerFrame::from_json(&text) else {
            continue;
        };
        if let Some(result) = auth_result(&frame)? {
            break result;
        }
        pending.push(frame);
    };

    let rpc = Arc::new(ClientRpc::new());
    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel::<ClientFrame>();
    let (incoming_tx, incoming_rx) = mpsc::channel::<ServerFrame>(INCOMING_QUEUE);

    tokio::spawn(async move {
        while let Some(frame) = outgoing_rx.recv().await {
            if writer
                .send(Message::Text(frame.to_json().into()))
                .await
                .is_err()
            {
                break;
            }
        }
    });
    spawn_pinger(outgoing_tx.clone());
    let reader_rpc = Arc::clone(&rpc);
    let ack_tx = outgoing_tx.clone();
    tokio::spawn(async move {
        for frame in pending {
            if incoming_tx.send(frame).await.is_err() {
                reader_rpc.close();
                return;
            }
        }
        /// 每条流的确认进度：(累计确认到的序号, 已收下但还没确认的项数)。
        let mut acks: std::collections::HashMap<u64, (u64, usize)> =
            std::collections::HashMap::new();
        loop {
            // 心跳兜底：这么久没有任何帧（连 pong 都没有）= 半开连接，直接断。
            let frame = match tokio::time::timeout(READ_TIMEOUT, reader.next()).await {
                Ok(frame) => frame,
                Err(_) => break,
            };
            let Some(Ok(Message::Text(text))) = frame else {
                break;
            };
            let Some(frame) = ServerFrame::from_json(&text) else {
                continue;
            };
            if let ServerFrame::Response { request_id, result } = &frame {
                reader_rpc.resolve(*request_id, result.clone());
            }
            // 确认信息要在帧被移动之前取出来。
            let consumed = match &frame {
                ServerFrame::Stream { request_id, item } => Some((*request_id, item.sequence())),
                _ => None,
            };
            // 交给消费方**之后**才确认：卡住的消费方不会骗到确认游标。
            if incoming_tx.send(frame).await.is_err() {
                break;
            }
            let Some((stream, sequence)) = consumed else {
                continue;
            };
            // 按**项数**成批确认（不按序号跨度）：无序号项（快照 / 配置）也要让
            // server 释放预算，`through` 保持上一次的序号即可。
            let entry = acks.entry(stream).or_insert((0, 0));
            if let Some(sequence) = sequence {
                entry.0 = entry.0.max(sequence);
            }
            entry.1 += 1;
            if entry.1 >= ACK_BATCH {
                entry.1 = 0;
                let _ = ack_tx.send(ClientFrame::Ack {
                    stream,
                    through: entry.0,
                });
            }
        }
        // 连接断了：还在等的请求立刻失败，而不是各自等到超时。
        reader_rpc.close();
    });

    Ok(RemoteConnection {
        descriptor,
        credential,
        client_id,
        outgoing: CommandSender::with_rpc(outgoing_tx, rpc),
        incoming: incoming_rx,
    })
}

/// 用凭据换浏览器会话 Cookie（R11）。`true` = Cookie 已建立，之后可以空凭据认证。
///
/// 失败不致命：照常带着凭据认证，让 WS 给出真正的失败原因，不让两种错误互相掩盖。
#[cfg(feature = "browser")]
async fn establish_session_cookie(
    host: &str,
    descriptor: &ServerDescriptor,
    credential: &str,
    client: &ClientInfo,
) -> bool {
    use gloo_net::http::Request;

    if credential.trim().is_empty()
        || !descriptor
            .auth
            .supports(aacode_contracts::ServerAuthSessionMethod::BrowserSessionCookie)
    {
        return false;
    }
    let url = format!(
        "{}://{}/auth/browser-session",
        http_scheme(),
        host.trim_end_matches('/')
    );
    let Ok(body) = serde_json::to_string(&aacode_contracts::BrowserSessionRequest {
        credential: credential.to_owned(),
        client: ClientInfo {
            protocol_version: PROTOCOL_VERSION,
            ..client.clone()
        },
    }) else {
        return false;
    };
    let Ok(request) = Request::post(&url)
        .header("Content-Type", "application/json")
        .body(body)
    else {
        return false;
    };
    let Ok(response) = request.send().await else {
        return false;
    };
    if !response.ok() {
        return false;
    }
    matches!(
        response.json::<aacode_contracts::AuthResult>().await,
        Ok(result) if result.ok
    )
}

/// browser 握手（gloo-net WebSocket + spawn_local）。
#[cfg(feature = "browser")]
async fn handshake(
    host: &str,
    descriptor: ServerDescriptor,
    credential: &str,
    client: &ClientInfo,
) -> Result<RemoteConnection, ConnectError> {
    use futures::future::{Either, select};
    use gloo_net::websocket::Message;
    use gloo_net::websocket::futures::WebSocket;
    use gloo_timers::future::TimeoutFuture;

    // Cookie 会话优先：换到之后 Auth 帧不再携带凭据（页面脚本也读不到 Cookie）。
    let cookie_session = establish_session_cookie(host, &descriptor, credential, client).await;
    let credential_for_auth = if cookie_session { "" } else { credential };

    let url = format!("{}://{}/ws", ws_scheme(), host.trim_end_matches('/'));
    let mut socket = WebSocket::open(&url)
        .map_err(|error| ConnectError::Unreachable(ConnectFailure::new(FailureReason::Network, format!("连接 {url} 失败: {error}"))))?;

    socket
        .send(Message::Text(
            ClientFrame::request(0, auth_method(credential_for_auth, client)).to_json(),
        ))
        .await
        .map_err(|error| ConnectError::Unreachable(ConnectFailure::new(FailureReason::Network, error.to_string())))?;

    // 等认证结果；其它帧先缓存，连接建立后按协议顺序回放。
    let mut pending = Vec::new();
    let (client_id, credential) = loop {
        // 浏览器没有 tokio runtime，超时用 gloo-timers。
        let frame = match select(
            Box::pin(socket.next()),
            Box::pin(TimeoutFuture::new(AUTH_TIMEOUT_MS)),
        )
        .await
        {
            Either::Left((frame, _)) => frame,
            Either::Right(_) => {
                return Err(ConnectError::Unreachable(ConnectFailure::new(
                    FailureReason::Timeout,
                    "认证超时：server 没有回 AuthResult".to_owned(),
                )));
            }
        };
        let Some(Ok(Message::Text(text))) = frame else {
            return Err(ConnectError::Unreachable(ConnectFailure::new(FailureReason::Network, "认证期间连接断开".to_owned())));
        };
        let Some(frame) = ServerFrame::from_json(&text) else {
            continue;
        };
        if let Some(result) = auth_result(&frame)? {
            break result;
        }
        pending.push(frame);
    };

    let rpc = Arc::new(ClientRpc::new());
    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel::<ClientFrame>();
    let (incoming_tx, incoming_rx) = mpsc::channel::<ServerFrame>(INCOMING_QUEUE);
    let (mut writer, mut reader) = socket.split();

    wasm_bindgen_futures::spawn_local(async move {
        while let Some(frame) = outgoing_rx.recv().await {
            if writer.send(Message::Text(frame.to_json())).await.is_err() {
                break;
            }
        }
    });
    spawn_pinger(outgoing_tx.clone());
    let reader_rpc = Arc::clone(&rpc);
    let ack_tx = outgoing_tx.clone();
    wasm_bindgen_futures::spawn_local(async move {
        for frame in pending {
            if incoming_tx.send(frame).await.is_err() {
                reader_rpc.close();
                return;
            }
        }
        /// 每条流的确认进度：(累计确认到的序号, 已收下但还没确认的项数)。
        let mut acks: std::collections::HashMap<u64, (u64, usize)> =
            std::collections::HashMap::new();
        loop {
            // 心跳兜底：这么久没有任何帧（连 pong 都没有）= 半开连接，直接断。
            let frame = match select(
                Box::pin(reader.next()),
                Box::pin(TimeoutFuture::new(READ_TIMEOUT_MS)),
            )
            .await
            {
                Either::Left((frame, _)) => frame,
                Either::Right(_) => break,
            };
            let Some(Ok(Message::Text(text))) = frame else {
                break;
            };
            let Some(frame) = ServerFrame::from_json(&text) else {
                continue;
            };
            if let ServerFrame::Response { request_id, result } = &frame {
                reader_rpc.resolve(*request_id, result.clone());
            }
            // 确认信息要在帧被移动之前取出来。
            let consumed = match &frame {
                ServerFrame::Stream { request_id, item } => Some((*request_id, item.sequence())),
                _ => None,
            };
            // 交给消费方**之后**才确认：卡住的消费方不会骗到确认游标。
            if incoming_tx.send(frame).await.is_err() {
                break;
            }
            let Some((stream, sequence)) = consumed else {
                continue;
            };
            // 按**项数**成批确认（不按序号跨度）：无序号项（快照 / 配置）也要让
            // server 释放预算，`through` 保持上一次的序号即可。
            let entry = acks.entry(stream).or_insert((0, 0));
            if let Some(sequence) = sequence {
                entry.0 = entry.0.max(sequence);
            }
            entry.1 += 1;
            if entry.1 >= ACK_BATCH {
                entry.1 = 0;
                let _ = ack_tx.send(ClientFrame::Ack {
                    stream,
                    through: entry.0,
                });
            }
        }
        // 连接断了：还在等的请求立刻失败，而不是各自等到超时。
        reader_rpc.close();
    });

    Ok(RemoteConnection {
        descriptor,
        credential,
        client_id,
        outgoing: CommandSender::with_rpc(outgoing_tx, rpc),
        incoming: incoming_rx,
    })
}

/// 认证应答：`Ok(None)` 表示「不是认证应答」，继续等。
///
/// 失败时按 server 给的分类转成 [`ConnectError::Rejected`]（R6：可区分、不泄密）；
/// 成功时返回 (client_id, client_token)——`client_token` 是该客户端自己的长期凭据。
fn auth_result(frame: &ServerFrame) -> Result<Option<(String, String)>, ConnectError> {
    match frame {
        // 认证期间不该有流项 / 心跳应答 / 流终态；真来了也说明还没到认证应答。
        ServerFrame::Stream { .. } | ServerFrame::StreamEnd { .. } | ServerFrame::Pong => Ok(None),
        ServerFrame::Response { result, .. } => match result {
            ResponseResult::Ok {
                value: ResponseValue::Auth(result),
            } => {
                if !result.ok {
                    let failure = result
                        .reason
                        .clone()
                        .unwrap_or(AuthFailure::InvalidPairingCode)
                        .message();
                    return Err(ConnectError::Rejected(ConnectFailure::new(
                        FailureReason::Authentication,
                        failure,
                    )));
                }
                Ok(Some((
                    result.client_id.clone().unwrap_or_default(),
                    result.client_token.clone().unwrap_or_default(),
                )))
            }
            ResponseResult::Ok { .. } => Ok(None),
            ResponseResult::Ack => Ok(None),
            ResponseResult::Error(error) => Err(ConnectError::Rejected(ConnectFailure::new(FailureReason::Authentication, error.message()))),
        },
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::*;
    use aacode_contracts::{
        ConnectFailure, FailureReason, ResponseError, ServerAuthDescriptor, ServerChannel,
        ThreadSetTitleRequest, ThreadTitleChanged,
    };
    use aacode_rpc::errors::ThreadError;
    use aacode_rpc::method::ThreadSetTitle;

    /// 只用来构造 [`RemoteConnection`]：一条假连接，命令从 `outgoing` 收、应答直接灌进等待者。
    fn fake_connection(
        rpc: Arc<ClientRpc>,
    ) -> (RemoteConnection, mpsc::UnboundedReceiver<ClientFrame>) {
        let (outgoing_tx, outgoing_rx) = mpsc::unbounded_channel();
        let (_incoming_tx, incoming) = mpsc::channel(1);
        let connection = RemoteConnection {
            descriptor: ServerDescriptor {
                environment: aacode_contracts::ExecutionEnvironmentDescriptor {
                    environment_id: "test".to_owned(),
                    label: "test".to_owned(),
                    platform: "linux".to_owned(),
                    machine: None,
                    version: "2027.1.1".to_owned(),
                    channel: ServerChannel::Stable,
                    protocol_version: PROTOCOL_VERSION,
                },
                auth: ServerAuthDescriptor::default(),
            },
            credential: String::new(),
            client_id: "c1".to_owned(),
            outgoing: CommandSender::with_rpc(outgoing_tx, rpc),
            incoming,
        };
        (connection, outgoing_rx)
    }

    fn renamed() -> ResponseValue {
        ResponseValue::ThreadTitleChanged(ThreadTitleChanged {
            thread_id: "t1".to_owned(),
            title: "新标题".to_owned(),
        })
    }

    /// 假 server 只关心一元请求：从帧里取请求号。
    fn request_id(frame: &ClientFrame) -> u64 {
        match frame {
            ClientFrame::Request { request_id, .. } => *request_id,
            other => panic!("期望 request 帧，实际 {other:?}"),
        }
    }

    /// 类型化调用：应答按方法契约解码，调用方拿到的就是载荷本身。
    #[tokio::test]
    async fn call_decodes_into_method_response() {
        let rpc = Arc::new(ClientRpc::new());
        let (connection, mut outgoing) = fake_connection(Arc::clone(&rpc));
        let responder = Arc::clone(&rpc);
        let server = tokio::spawn(async move {
            let request = outgoing.recv().await.expect("应发出请求");
            responder.resolve(request_id(&request), ResponseResult::Ok { value: renamed() });
        });

        let changed = connection
            .call::<ThreadSetTitle>(ThreadSetTitleRequest {
                thread_id: "t1".to_owned(),
                title: "新标题".to_owned(),
            })
            .await
            .expect("形状对就应解出");
        assert_eq!(changed.title, "新标题");
        server.await.unwrap();
    }

    /// 形状不符是契约漂移：归到 `Malformed`，不冒充 server 的业务拒绝。
    #[tokio::test]
    async fn call_reports_shape_mismatch_as_malformed() {
        let rpc = Arc::new(ClientRpc::new());
        let (connection, mut outgoing) = fake_connection(Arc::clone(&rpc));
        let responder = Arc::clone(&rpc);
        let server = tokio::spawn(async move {
            let request = outgoing.recv().await.expect("应发出请求");
            responder.resolve(
                request_id(&request),
                ResponseResult::Ok {
                    value: ResponseValue::Threads(Vec::new()),
                },
            );
        });

        let error = connection
            .call::<ThreadSetTitle>(ThreadSetTitleRequest {
                thread_id: "t1".to_owned(),
                title: "新标题".to_owned(),
            })
            .await
            .expect_err("错变体应报错");
        assert!(
            matches!(error, CallError::Request(RequestError::Malformed(_))),
            "{error:?}"
        );
        server.await.unwrap();
    }

    /// server 按方法契约拒绝：解成该方法声明的领域错误。
    #[tokio::test]
    async fn call_decodes_method_scoped_rejection() {
        let rpc = Arc::new(ClientRpc::new());
        let (connection, mut outgoing) = fake_connection(Arc::clone(&rpc));
        let responder = Arc::clone(&rpc);
        let server = tokio::spawn(async move {
            let request = outgoing.recv().await.expect("应发出请求");
            responder.resolve(
                request_id(&request),
                ResponseResult::Error(ResponseError::TitleRolledBack {
                    title: "旧标题".to_owned(),
                }),
            );
        });

        let error = connection
            .call::<ThreadSetTitle>(ThreadSetTitleRequest {
                thread_id: "t1".to_owned(),
                title: "新标题".to_owned(),
            })
            .await
            .expect_err("server 拒绝应报错");
        assert_eq!(
            error,
            CallError::Rejected(ThreadError::TitleRolledBack {
                title: "旧标题".to_owned()
            })
        );
        server.await.unwrap();
    }

    /// 不属于方法集合的错误（未认证 / 被中断）保持框架级，不冒充领域拒绝。
    #[tokio::test]
    async fn call_keeps_framework_errors_separate() {
        let rpc = Arc::new(ClientRpc::new());
        let (connection, mut outgoing) = fake_connection(Arc::clone(&rpc));
        let responder = Arc::clone(&rpc);
        let server = tokio::spawn(async move {
            let request = outgoing.recv().await.expect("应发出请求");
            responder.resolve(
                request_id(&request),
                ResponseResult::Error(ResponseError::Interrupted),
            );
        });

        let error = connection
            .call::<ThreadSetTitle>(ThreadSetTitleRequest {
                thread_id: "t1".to_owned(),
                title: "新标题".to_owned(),
            })
            .await
            .expect_err("框架级错误应报错");
        assert_eq!(error, CallError::Server(ResponseError::Interrupted));
        server.await.unwrap();
    }
}
