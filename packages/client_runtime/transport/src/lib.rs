//! aacode-server 的 Rust 传输层。
//!
//! - [`ConnectionTarget`]：怎么到达 server（本机引导 / 远端直连），**不带凭据**
//! - [`fetch_descriptor`]：配对前读 `GET /environment`，校验协议版本与期望身份
//! - [`connect`]：在已校验的 descriptor 上做 WebSocket 握手 + 认证
//! - [`RemoteConnection`]：认证后的命令 / 事件两个通道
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

#[cfg(feature = "native")]
use std::time::Duration;

use aacode_contracts::{
    AuthFailure, ClientInfo, ClientMessage, HostMessage, PROTOCOL_VERSION, SUPPORTED_PROTOCOL_MIN,
    ServerDescriptor, protocol_compatible,
};
use futures::{SinkExt, StreamExt};
use tokio::sync::mpsc;

/// 怎么到达 server。**不含凭据**：凭据由调用方单独给（`aacode_connection` 从
/// 凭据库按 `server_id` 取），路由只是到达方式与地址提示，不是信任来源。
///
/// 变体自带自己需要的数据（对齐 t3code 的 `ConnectionTarget` 联合体）：
/// 直连需要地址，中转只需要对端标识，SSH 需要凭据库里的 profile 引用。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ConnectionTarget {
    /// **主环境**：本客户端自带 / 托管它的那台 server。
    ///
    /// 地址与凭据都由宿主或页面给出（桌面端内置、网页端同源托管），不需要存档的
    /// profile 与凭据，也**不承诺是 loopback**——网页端的主环境可能是远端地址。
    /// 今天唯一的来源是同机 `local_server.json`，但变体本身不假设本机。
    /// TODO(web)：同源托管且 server 能注入凭据时，网页端也可走这条，而不是带配对码直连。
    Primary { host: String },
    /// 远端直连：地址 + 按 `server_id` 从凭据库取的长效凭据（首次是配对码）。
    Bearer { host: String },
    /// 云端中转（T3 Connect 式）：只有对端标识，端点与授权由 relay 换取。
    /// TODO(relay)：尚未实现，`connect` 会返回 `Unsupported`。
    Relay { environment_id: String },
    /// SSH 隧道：凭据库里的 SSH profile 负责建隧道，再在隧道上握手。
    /// TODO(ssh)：尚未实现，`connect` 会返回 `Unsupported`。
    Ssh { connection_id: String },
}

impl ConnectionTarget {
    /// 主环境入口（宿主 / 页面给出地址，凭据随宿主下发）。
    pub fn primary(host: impl Into<String>) -> Self {
        Self::Primary { host: host.into() }
    }

    /// 远端直连。
    pub fn bearer(host: impl Into<String>) -> Self {
        Self::Bearer { host: host.into() }
    }

    /// 云端中转（尚未实现）。
    pub fn relay(environment_id: impl Into<String>) -> Self {
        Self::Relay {
            environment_id: environment_id.into(),
        }
    }

    /// SSH 隧道（尚未实现）。
    pub fn ssh(connection_id: impl Into<String>) -> Self {
        Self::Ssh {
            connection_id: connection_id.into(),
        }
    }

    /// 展示与目录记录用的对端标识：直连是地址，中转 / 隧道是对端引用。
    pub fn address(&self) -> &str {
        match self {
            Self::Primary { host } | Self::Bearer { host } => host,
            Self::Relay { environment_id } => environment_id,
            Self::Ssh { connection_id } => connection_id,
        }
    }
}

/// 直连地址（host:port）。中转与 SSH 的地址要等端点解析，这里明确拒绝。
fn direct_host(target: &ConnectionTarget) -> Result<&str, ConnectError> {
    match target {
        ConnectionTarget::Primary { host } | ConnectionTarget::Bearer { host } => Ok(host),
        ConnectionTarget::Relay { .. } => Err(ConnectError::Unsupported("relay 接入尚未实现".into())),
        ConnectionTarget::Ssh { .. } => Err(ConnectError::Unsupported("SSH 隧道接入尚未实现".into())),
    }
}

/// 连接失败。分类决定「要不要重试」（需求 R6）：
/// 只有 [`ConnectError::Unreachable`] 值得退避重试；身份/协议不匹配与凭据
/// 被拒都要用户介入。`Display` 只给人类看的文案，不带分类前缀。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectError {
    /// 网络不可达 / 连接中断 / 认证超时：可重试。
    Unreachable(String),
    /// 地址上的服务不是预期的 aacode-server，或协议版本不在支持区间：不可重试。
    Incompatible(String),
    /// 凭据被 server 拒绝：不可重试，需要重新配对。
    Rejected(String),
    /// 该接入方式还没实现（relay / SSH）：不可重试。
    Unsupported(String),
}

impl ConnectError {
    pub fn retryable(&self) -> bool {
        matches!(self, Self::Unreachable(_))
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Unreachable(message)
            | Self::Incompatible(message)
            | Self::Rejected(message)
            | Self::Unsupported(message) => message,
        }
    }
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for ConnectError {}

/// 已建立并完成认证的连接：往 `outgoing` 发命令，从 `incoming` 收事件。
pub struct RemoteConnection {
    pub descriptor: ServerDescriptor,
    /// 认证后应保存的凭据：server 下发的**本客户端**凭据（本机引导路径则是引导令牌）。
    pub credential: String,
    /// server 给本次连接的身份，用于判断广播消息是不是自己发起的。
    pub client_id: String,
    pub outgoing: mpsc::UnboundedSender<ClientMessage>,
    pub incoming: mpsc::UnboundedReceiver<HostMessage>,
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
    expected_server_id: Option<&str>,
) -> Result<ServerDescriptor, ConnectError> {
    if !protocol_compatible(descriptor.protocol_version) {
        return Err(ConnectError::Incompatible(format!(
            "server {} 的协议版本 {} 不在客户端支持区间 {}..={}",
            descriptor.server_id,
            descriptor.protocol_version,
            SUPPORTED_PROTOCOL_MIN,
            PROTOCOL_VERSION
        )));
    }
    if let Some(expected) = expected_server_id
        && expected != descriptor.server_id
    {
        return Err(ConnectError::Incompatible(format!(
            "server 身份不匹配：期望 {expected}，地址上是 {}",
            descriptor.server_id
        )));
    }
    Ok(descriptor)
}

/// 配对前读 server 描述（native：reqwest）。
#[cfg(feature = "native")]
pub async fn fetch_descriptor(
    target: &ConnectionTarget,
    expected_server_id: Option<&str>,
) -> Result<ServerDescriptor, ConnectError> {
    let url = descriptor_url(direct_host(target)?);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|error| ConnectError::Unreachable(format!("创建 HTTP 客户端失败: {error}")))?;
    let response = client
        .get(&url)
        .send()
        .await
        .map_err(|error| ConnectError::Unreachable(format!("连接 {url} 失败: {error}")))?;
    if !response.status().is_success() {
        return Err(ConnectError::Incompatible(format!(
            "server 不兼容: {url} 返回 {}",
            response.status()
        )));
    }
    let descriptor: ServerDescriptor = response.json().await.map_err(|error| {
        ConnectError::Incompatible(format!(
            "server 不兼容: {url} 返回的不是 aacode-server 描述（{error}）"
        ))
    })?;
    check_descriptor(descriptor, expected_server_id)
}

/// 配对前读 server 描述（browser：gloo-net fetch，浏览器自己管超时）。
#[cfg(feature = "browser")]
pub async fn fetch_descriptor(
    target: &ConnectionTarget,
    expected_server_id: Option<&str>,
) -> Result<ServerDescriptor, ConnectError> {
    let url = descriptor_url(direct_host(target)?);
    let response = gloo_net::http::Request::get(&url)
        .send()
        .await
        .map_err(|error| ConnectError::Unreachable(format!("连接 {url} 失败: {error}")))?;
    if !response.ok() {
        return Err(ConnectError::Incompatible(format!(
            "server 不兼容: {url} 返回 {}",
            response.status()
        )));
    }
    let descriptor: ServerDescriptor = response.json().await.map_err(|error| {
        ConnectError::Incompatible(format!(
            "server 不兼容: {url} 返回的不是 aacode-server 描述（{error}）"
        ))
    })?;
    check_descriptor(descriptor, expected_server_id)
}

/// 握手：在已探测并校验过的 descriptor 上连 WS → 发 Auth → 等 AuthResult。
///
/// descriptor 由调用方传入（来自 [`fetch_descriptor`]），避免重复探测、
/// 也保证「先校验身份再发凭据」不会被绕过。`client` 是自报身份（展示用），
/// 其中的协议版本由这里按 [`PROTOCOL_VERSION`] 覆盖。
pub async fn connect(
    target: &ConnectionTarget,
    descriptor: ServerDescriptor,
    credential: &str,
    client: &ClientInfo,
) -> Result<RemoteConnection, ConnectError> {
    match target {
        // 两条直连路径目前共用同一条握手；relay / SSH 在实现前明确拒绝。
        ConnectionTarget::Primary { host } | ConnectionTarget::Bearer { host } => {
            handshake(host, descriptor, credential, client).await
        }
        ConnectionTarget::Relay { .. } => Err(ConnectError::Unsupported("relay 接入尚未实现".into())),
        ConnectionTarget::Ssh { .. } => Err(ConnectError::Unsupported("SSH 隧道接入尚未实现".into())),
    }
}

/// 认证消息里的客户端身份：协议版本以本 crate 的常量为准，不信任调用方填的值。
fn auth_message(credential: &str, client: &ClientInfo) -> ClientMessage {
    ClientMessage::Auth {
        credential: credential.to_owned(),
        client: ClientInfo {
            protocol_version: PROTOCOL_VERSION,
            ..client.clone()
        },
        cwd: auth_cwd(),
    }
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
        .map_err(|error| ConnectError::Unreachable(format!("连接 {url} 失败: {error}")))?;
    let (mut writer, mut reader) = ws.split();

    writer
        .send(Message::Text(auth_message(credential, client).to_json().into()))
        .await
        .map_err(|error| ConnectError::Unreachable(error.to_string()))?;

    // 等认证结果；其它消息先缓存，连接建立后按协议顺序回放。
    let mut pending = Vec::new();
    let (client_id, credential) = loop {
        let frame = tokio::time::timeout(AUTH_TIMEOUT, reader.next())
            .await
            .map_err(|_| {
                ConnectError::Unreachable("认证超时：server 没有回 AuthResult".to_owned())
            })?;
        let Some(Ok(Message::Text(text))) = frame else {
            return Err(ConnectError::Unreachable("认证期间连接断开".into()));
        };
        let Some(message) = HostMessage::from_json(&text) else {
            continue;
        };
        if let Some(result) = auth_result(&message)? {
            break result;
        }
        pending.push(message);
    };

    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel::<ClientMessage>();
    let (incoming_tx, incoming_rx) = mpsc::unbounded_channel::<HostMessage>();

    tokio::spawn(async move {
        while let Some(message) = outgoing_rx.recv().await {
            if writer
                .send(Message::Text(message.to_json().into()))
                .await
                .is_err()
            {
                break;
            }
        }
    });
    tokio::spawn(async move {
        for message in pending {
            let _ = incoming_tx.send(message);
        }
        while let Some(Ok(Message::Text(text))) = reader.next().await {
            let Some(message) = HostMessage::from_json(&text) else {
                continue;
            };
            if incoming_tx.send(message).is_err() {
                break;
            }
        }
    });

    Ok(RemoteConnection {
        descriptor,
        credential,
        client_id,
        outgoing: outgoing_tx,
        incoming: incoming_rx,
    })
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

    let url = format!("{}://{}/ws", ws_scheme(), host.trim_end_matches('/'));
    let mut socket = WebSocket::open(&url)
        .map_err(|error| ConnectError::Unreachable(format!("连接 {url} 失败: {error}")))?;

    socket
        .send(Message::Text(auth_message(credential, client).to_json()))
        .await
        .map_err(|error| ConnectError::Unreachable(error.to_string()))?;

    // 等认证结果；其它消息先缓存，连接建立后按协议顺序回放。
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
                return Err(ConnectError::Unreachable(
                    "认证超时：server 没有回 AuthResult".to_owned(),
                ));
            }
        };
        let Some(Ok(Message::Text(text))) = frame else {
            return Err(ConnectError::Unreachable("认证期间连接断开".into()));
        };
        let Some(message) = HostMessage::from_json(&text) else {
            continue;
        };
        if let Some(result) = auth_result(&message)? {
            break result;
        }
        pending.push(message);
    };

    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel::<ClientMessage>();
    let (incoming_tx, incoming_rx) = mpsc::unbounded_channel::<HostMessage>();
    let (mut writer, mut reader) = socket.split();

    wasm_bindgen_futures::spawn_local(async move {
        while let Some(message) = outgoing_rx.recv().await {
            if writer.send(Message::Text(message.to_json())).await.is_err() {
                break;
            }
        }
    });
    wasm_bindgen_futures::spawn_local(async move {
        for message in pending {
            let _ = incoming_tx.send(message);
        }
        while let Some(Ok(Message::Text(text))) = reader.next().await {
            let Some(message) = HostMessage::from_json(&text) else {
                continue;
            };
            if incoming_tx.send(message).is_err() {
                break;
            }
        }
    });

    Ok(RemoteConnection {
        descriptor,
        credential,
        client_id,
        outgoing: outgoing_tx,
        incoming: incoming_rx,
    })
}

/// 认证应答：`Ok(None)` 表示「不是 AuthResult」，继续等。
///
/// 失败时按 server 给的分类转成 [`ConnectError::Rejected`]（R6：可区分、不泄密）；
/// 成功时返回 (client_id, client_token)——`client_token` 是该客户端自己的长期凭据。
fn auth_result(message: &HostMessage) -> Result<Option<(String, String)>, ConnectError> {
    let HostMessage::AuthResult {
        ok,
        reason,
        client_id,
        client_token,
        ..
    } = message
    else {
        return Ok(None);
    };
    if !*ok {
        return Err(ConnectError::Rejected(
            reason
                .clone()
                .unwrap_or(AuthFailure::InvalidPairingCode)
                .message(),
        ));
    }
    Ok(Some((
        client_id.clone().unwrap_or_default(),
        client_token.clone().unwrap_or_default(),
    )))
}
