//! aacode-server 的 Rust 客户端库。
//!
//! - [`Route`]：怎么到达 server（本机引导 / 远端直连），凭据随 route 一起给
//! - [`ConnectionCatalog`]：本地保存的已知 server（多 server），按 server_id 分键
//! - [`fetch_descriptor`]：配对前读 `GET /environment`，校验协议版本
//! - [`connect`]：WebSocket 握手 + 配对码认证，返回命令/事件两个通道
//!
//! 传输与存储都按 feature 切：`native`（默认）用文件 + reqwest +
//! tokio-tungstenite；`browser`（wasm32）用 localStorage + gloo-net。
//! 目录存哪由调用方给 [`Storage`]：native 侧的 `catalog_path` 只是拼默认路径，
//! 桌面端的 `--user-data-dir` 会改写数据根目录，浏览器端也没有 home。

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
use std::path::{Path, PathBuf};
#[cfg(feature = "native")]
use std::time::Duration;

use aacode_protocol::{
    ClientMessage, HostMessage, PROTOCOL_VERSION, SUPPORTED_PROTOCOL_MIN, ServerDescriptor,
    protocol_compatible,
};
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

/// 怎么到达 server。传输路径在这里显式分叉，上层（GUI 订阅、CLI REPL）只认
/// 「拿到命令/事件通道」，不再自己拼 host + 凭据。
///
/// 今天只有两条真实路径；中继 / SSH 隧道接入时在这里加变体，
/// 并在 `connect` 里显式分派（顺带让所有调用方编译期审查一遍）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Route {
    /// 本机 server：引导文件里的 loopback 地址 + server 自签令牌，免配对码。
    Primary { host: String, credential: String },
    /// 远端直连：地址 + 凭据（配对码换回长效令牌，或目录里保存的长效令牌）。
    Bearer { host: String, credential: String },
}

impl Route {
    /// 地址 host（不含 scheme），供 HTTP 探测与目录记录使用。
    pub fn host(&self) -> &str {
        match self {
            Self::Primary { host, .. } | Self::Bearer { host, .. } => host,
        }
    }

    fn credential(&self) -> &str {
        match self {
            Self::Primary { credential, .. } | Self::Bearer { credential, .. } => credential,
        }
    }
}

/// 连接目录里的一条：server 身份 + 最近一次连上用的 route。
///
/// `host` / `access_token` 就是最近那次直连 route 的落盘形式（identity 与
/// 传输分开存，relay / ssh 将来加字段时按 `#[serde(default)]` 兼容老文件）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionEntry {
    pub server_id: String,
    pub host: String,
    pub label: String,
    /// 认证成功后 server 下发的长效令牌；有它才能在启动时自动连接。
    pub access_token: Option<String>,
    /// 设备类型（t3code EnvironmentMachineKind），设置页用来画环境图标。
    /// 老目录文件没有这个字段，按 None 处理。
    #[serde(default)]
    pub machine: Option<String>,
    /// 上次连上时 server 的版本号。
    #[serde(default)]
    pub version: Option<String>,
    pub last_connected_at: Option<String>,
}

impl ConnectionEntry {
    /// 上次怎么连上的：有长效令牌才可重放，否则得重新配对。
    pub fn route(&self) -> Option<Route> {
        self.access_token.as_ref().map(|token| Route::Bearer {
            host: self.host.clone(),
            credential: token.clone(),
        })
    }
}

/// 连接目录的落盘位置（浏览器端没有 home，目录也按 server_id 分键存在
/// localStorage 里；目录很小，读写各一次，暂不引入 IndexedDB 的异步接口）。
pub trait Storage: Send + Sync {
    /// 读原始 JSON；还没有目录时返回 `None`（不是错误）。
    fn load(&self) -> Result<Option<String>, String>;
    /// 覆盖写入整份 JSON。
    fn save(&self, text: &str) -> Result<(), String>;
}

/// 连接目录的默认位置：`$AACODE_CONNECTIONS` 优先，否则 `{home}/connections.json`。
///
/// home 由调用方传入：桌面端的 `--user-data-dir` 会改写数据根目录，
/// 客户端库不自己猜（browser 端也没有可用的 home）。
#[cfg(feature = "native")]
pub fn catalog_path(home: &Path) -> PathBuf {
    if let Some(path) = std::env::var_os("AACODE_CONNECTIONS") {
        return PathBuf::from(path);
    }
    home.join("connections.json")
}

/// 桌面端 / CLI 的连接目录：一个 JSON 文件，权限尽量收紧到 0600。
#[cfg(feature = "native")]
#[derive(Debug, Clone)]
pub struct FileStorage {
    path: PathBuf,
}

#[cfg(feature = "native")]
impl FileStorage {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(feature = "native")]
impl Storage for FileStorage {
    fn load(&self) -> Result<Option<String>, String> {
        restrict_permissions(&self.path);
        match std::fs::read_to_string(&self.path) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("读取 {} 失败: {error}", self.path.display())),
        }
    }

    fn save(&self, text: &str) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
        }
        // 临时文件必须每进程唯一：固定名字会让并发写入（多实例/并行测试）
        // 互相截断，rename 之后得到一个半截的 JSON。
        let temp = self
            .path
            .with_file_name(format!(".connections.{}.tmp", std::process::id()));
        std::fs::write(&temp, text)
            .map_err(|error| format!("写入 {} 失败: {error}", temp.display()))?;
        std::fs::rename(&temp, &self.path)
            .map_err(|error| format!("重命名 {} 失败: {error}", self.path.display()))?;
        restrict_permissions(&self.path);
        Ok(())
    }
}

#[cfg(unix)]
fn restrict_permissions(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(all(feature = "native", not(unix)))]
fn restrict_permissions(_path: &std::path::Path) {}

/// 浏览器端的连接目录：localStorage 一个固定 key。
#[cfg(feature = "browser")]
#[derive(Debug, Clone)]
pub struct LocalStorage {
    key: String,
}

#[cfg(feature = "browser")]
impl LocalStorage {
    pub fn new(key: impl Into<String>) -> Self {
        Self { key: key.into() }
    }
}

#[cfg(feature = "browser")]
impl Default for LocalStorage {
    fn default() -> Self {
        Self::new("aacode.connections")
    }
}

#[cfg(feature = "browser")]
impl Storage for LocalStorage {
    fn load(&self) -> Result<Option<String>, String> {
        local_storage()?
            .get_item(&self.key)
            .map_err(|error| format!("读取 localStorage 失败: {error:?}"))
    }

    fn save(&self, text: &str) -> Result<(), String> {
        local_storage()?
            .set_item(&self.key, text)
            .map_err(|error| format!("写入 localStorage 失败: {error:?}"))
    }
}

#[cfg(feature = "browser")]
fn local_storage() -> Result<web_sys::Storage, String> {
    web_sys::window()
        .ok_or_else(|| "当前环境没有 window".to_owned())?
        .local_storage()
        .map_err(|error| format!("localStorage 不可用: {error:?}"))?
        .ok_or_else(|| "localStorage 不可用（隐私模式？）".to_owned())
}

/// 客户端本地的连接目录；不是 source of truth，只记「连过哪些 server」。
pub struct ConnectionCatalog {
    store: Box<dyn Storage>,
    entries: Vec<ConnectionEntry>,
}

impl ConnectionCatalog {
    /// 从存储读目录；文件/记录损坏时返回错误，调用方可用 [`Self::empty`] 兜底。
    pub fn new(store: impl Storage + 'static) -> Result<Self, String> {
        let entries = match store.load()? {
            Some(text) => serde_json::from_str(&text)
                .map_err(|error| format!("解析连接目录失败: {error}"))?,
            None => Vec::new(),
        };
        Ok(Self {
            store: Box::new(store),
            entries,
        })
    }

    /// 空目录（文件损坏时的兜底）：只丢连接记录，不该让整个应用起不来。
    pub fn empty(store: impl Storage + 'static) -> Self {
        Self {
            store: Box::new(store),
            entries: Vec::new(),
        }
    }

    pub fn entries(&self) -> &[ConnectionEntry] {
        &self.entries
    }

    pub fn remember(
        &mut self,
        descriptor: &ServerDescriptor,
        host: &str,
        access_token: Option<String>,
    ) -> Result<(), String> {
        if let Some(entry) = self.entries.iter_mut().find(|entry| entry.server_id == descriptor.server_id) {
            entry.host = host.to_owned();
            entry.label = descriptor.label.clone();
            entry.machine = descriptor.machine.clone();
            entry.version = Some(descriptor.version.clone());
            if access_token.is_some() {
                entry.access_token = access_token.clone();
            }
            entry.last_connected_at = Some(now());
        } else {
            self.entries.push(ConnectionEntry {
                server_id: descriptor.server_id.clone(),
                host: host.to_owned(),
                label: descriptor.label.clone(),
                access_token,
                machine: descriptor.machine.clone(),
                version: Some(descriptor.version.clone()),
                last_connected_at: Some(now()),
            });
        }
        self.persist()
    }

    /// 从目录里删掉某个 server（设置页 Environments 的移除按钮）。
    pub fn remove(&mut self, server_id: &str) -> Result<(), String> {
        self.entries.retain(|entry| entry.server_id != server_id);
        self.persist()
    }

    fn persist(&self) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&self.entries)
            .map_err(|error| format!("序列化连接目录失败: {error}"))?;
        self.store.save(&text)
    }
}

/// 探测地址：`GET /environment`（只支持明文 http，和 server 的监听方式一致）。
fn descriptor_url(host: &str) -> String {
    let host = host.trim_end_matches('/')
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    format!("http://{host}/environment")
}

/// 协议版本不兼容时明确报错，不猜。
fn check_descriptor(descriptor: ServerDescriptor) -> Result<ServerDescriptor, String> {
    if !protocol_compatible(descriptor.protocol_version) {
        return Err(format!(
            "server {} 的协议版本 {} 不在客户端支持区间 {}..={}",
            descriptor.server_id, descriptor.protocol_version, SUPPORTED_PROTOCOL_MIN,
            PROTOCOL_VERSION
        ));
    }
    Ok(descriptor)
}

/// 配对前读 server 描述（native：reqwest）。
#[cfg(feature = "native")]
pub async fn fetch_descriptor(host: &str) -> Result<ServerDescriptor, String> {
    let url = descriptor_url(host);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|error| format!("创建 HTTP 客户端失败: {error}"))?;
    let response = client.get(&url)
        .send()
        .await
        .map_err(|error| format!("连接 {url} 失败: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("server 不兼容: {url} 返回 {}", response.status()));
    }
    let descriptor: ServerDescriptor = response
        .json()
        .await
        .map_err(|error| format!(
            "server 不兼容: {url} 返回的不是 aacode-server 描述（{error}）"
        ))?;
    check_descriptor(descriptor)
}

/// 配对前读 server 描述（browser：gloo-net fetch，浏览器自己管超时）。
#[cfg(feature = "browser")]
pub async fn fetch_descriptor(host: &str) -> Result<ServerDescriptor, String> {
    let url = descriptor_url(host);
    let response = gloo_net::http::Request::get(&url)
        .send()
        .await
        .map_err(|error| format!("连接 {url} 失败: {error}"))?;
    if !response.ok() {
        return Err(format!("server 不兼容: {url} 返回 {}", response.status()));
    }
    let descriptor: ServerDescriptor = response
        .json()
        .await
        .map_err(|error| format!(
            "server 不兼容: {url} 返回的不是 aacode-server 描述（{error}）"
        ))?;
    check_descriptor(descriptor)
}

/// 已建立的连接：往 `outgoing` 发命令，从 `incoming` 收事件。
pub struct RemoteConnection {
    pub descriptor: ServerDescriptor,
    /// 认证成功后下发的长效令牌，调用方应保存到连接目录。
    pub access_token: String,
    /// server 给本次连接的身份，用于判断广播消息是不是自己发起的。
    pub client_id: String,
    pub outgoing: mpsc::UnboundedSender<ClientMessage>,
    pub incoming: mpsc::UnboundedReceiver<HostMessage>,
}

/// 握手：读 descriptor → WS 连接 → 发 Auth → 等 AuthResult。
pub async fn connect(route: &Route) -> Result<RemoteConnection, String> {
    match route {
        // 两条直连路径目前共用同一条 HTTP 探测 + WS 握手；
        // 中继 / SSH 隧道接入时在这里分叉。
        Route::Primary { .. } | Route::Bearer { .. } => {
            handshake(route.host(), route.credential()).await
        }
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
async fn handshake(host: &str, code: &str) -> Result<RemoteConnection, String> {
    use tokio_tungstenite::tungstenite::Message;

    let descriptor = fetch_descriptor(host).await?;
    let url = format!("ws://{}/ws", host.trim_end_matches('/'));
    let (ws, _) = tokio_tungstenite::connect_async(&url)
        .await
        .map_err(|error| format!("连接 {url} 失败: {error}"))?;
    let (mut writer, mut reader) = ws.split();

    writer
        .send(Message::Text(
            ClientMessage::Auth {
                code: code.to_owned(),
                cwd: auth_cwd(),
            }
            .to_json()
            .into(),
        ))
        .await
        .map_err(|error| error.to_string())?;

    // 等认证结果；其它消息先缓存，连接建立后按协议顺序回放。
    let mut pending = Vec::new();
    let (client_id, access_token) = loop {
        let frame = tokio::time::timeout(AUTH_TIMEOUT, reader.next())
            .await
            .map_err(|_| "认证超时：server 没有回 AuthResult".to_owned())?;
        let Some(Ok(Message::Text(text))) = frame else {
            return Err("认证期间连接断开".into());
        };
        let Some(message) = HostMessage::from_json(&text) else { continue };
        if let Some(result) = auth_result(&message)? {
            break result;
        }
        pending.push(message);
    };

    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel::<ClientMessage>();
    let (incoming_tx, incoming_rx) = mpsc::unbounded_channel::<HostMessage>();

    tokio::spawn(async move {
        while let Some(message) = outgoing_rx.recv().await {
            if writer.send(Message::Text(message.to_json().into())).await.is_err() {
                break;
            }
        }
    });
    tokio::spawn(async move {
        for message in pending {
            let _ = incoming_tx.send(message);
        }
        while let Some(Ok(Message::Text(text))) = reader.next().await {
            let Some(message) = HostMessage::from_json(&text) else { continue };
            if incoming_tx.send(message).is_err() {
                break;
            }
        }
    });

    Ok(RemoteConnection {
        descriptor,
        access_token,
        client_id,
        outgoing: outgoing_tx,
        incoming: incoming_rx,
    })
}

/// browser 握手（gloo-net WebSocket + spawn_local）。
#[cfg(feature = "browser")]
async fn handshake(host: &str, code: &str) -> Result<RemoteConnection, String> {
    use futures::future::{Either, select};
    use gloo_net::websocket::Message;
    use gloo_net::websocket::futures::WebSocket;
    use gloo_timers::future::TimeoutFuture;

    let descriptor = fetch_descriptor(host).await?;
    let url = format!("ws://{}/ws", host.trim_end_matches('/'));
    let mut socket = WebSocket::open(&url).map_err(|error| format!("连接 {url} 失败: {error}"))?;

    socket
        .send(Message::Text(
            ClientMessage::Auth {
                code: code.to_owned(),
                cwd: auth_cwd(),
            }
            .to_json(),
        ))
        .await
        .map_err(|error| error.to_string())?;

    // 等认证结果；其它消息先缓存，连接建立后按协议顺序回放。
    let mut pending = Vec::new();
    let (client_id, access_token) = loop {
        // 浏览器没有 tokio runtime，超时用 gloo-timers。
        let frame = match select(
            Box::pin(socket.next()),
            Box::pin(TimeoutFuture::new(AUTH_TIMEOUT_MS)),
        )
        .await
        {
            Either::Left((frame, _)) => frame,
            Either::Right(_) => return Err("认证超时：server 没有回 AuthResult".to_owned()),
        };
        let Some(Ok(Message::Text(text))) = frame else {
            return Err("认证期间连接断开".into());
        };
        let Some(message) = HostMessage::from_json(&text) else { continue };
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
            let Some(message) = HostMessage::from_json(&text) else { continue };
            if incoming_tx.send(message).is_err() {
                break;
            }
        }
    });

    Ok(RemoteConnection {
        descriptor,
        access_token,
        client_id,
        outgoing: outgoing_tx,
        incoming: incoming_rx,
    })
}

/// 认证应答：`Ok(None)` 表示「不是 AuthResult」，继续等。
fn auth_result(message: &HostMessage) -> Result<Option<(String, String)>, String> {
    let HostMessage::AuthResult { ok, reason, client_id, access_token, .. } = message else {
        return Ok(None);
    };
    if !*ok {
        return Err(format!("认证失败: {}", reason.clone().unwrap_or_default()));
    }
    Ok(Some((
        client_id.clone().unwrap_or_default(),
        access_token.clone().unwrap_or_default(),
    )))
}

#[cfg(feature = "native")]
fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(feature = "browser")]
fn unix_seconds() -> u64 {
    (js_sys::Date::now() / 1000.0) as u64
}

fn now() -> String {
    format!("{}", unix_seconds())
}

/// 同设备桌面端的免配对码引导：读 server 写的 local_server.json。
///
/// 文件里带真实 host、server_id 和 token，GUI 不会去猜默认端口，
/// 也不会误连端口上跑的其它服务。远端场景没有这个文件，返回 None。
/// 浏览器端没有本机文件，不提供这个入口。
#[cfg(feature = "native")]
pub fn local_bootstrap() -> Option<aacode_protocol::LocalBootstrap> {
    let path = if let Some(path) = std::env::var_os("AACODE_LOCAL_SERVER") {
        PathBuf::from(path)
    } else {
        aacode_config::home().join("local_server.json")
    };
    read_bootstrap(&path)
}

/// 读指定路径的引导文件。dev 模式用独立文件，避免和稳定版/上一次运行的 server 串台。
#[cfg(feature = "native")]
pub fn read_bootstrap(path: &Path) -> Option<aacode_protocol::LocalBootstrap> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<aacode_protocol::LocalBootstrap>(&text).ok()
}
