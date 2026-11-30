//! aacode-server 的 Rust 客户端库。
//!
//! - [`Route`]：怎么到达 server（本机引导 / 远端直连），凭据随 route 一起给
//! - `ConnectionCatalog`：本地保存的已知 server（多 server），按 server_id 分键
//! - `fetch_descriptor`：配对前读 `GET /environment`，校验协议版本
//! - `connect`：WebSocket 握手 + 配对码认证，返回命令/事件两个通道
//!
//! 存储位置由调用方给（见 [`catalog_path`]）：lib 不自己猜 home，
//! 桌面端可能用 `--user-data-dir` 改写数据根目录。

use std::path::{Path, PathBuf};
use std::time::Duration;

use aacode_protocol::{
    ClientMessage, HostMessage, LocalBootstrap, PROTOCOL_VERSION, SUPPORTED_PROTOCOL_MIN,
    ServerDescriptor, protocol_compatible,
};
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

/// 怎么到达 server。传输路径在这里显式分叉，上层（GUI 订阅、CLI REPL）只认
/// 「拿到命令/事件通道」，不再自己拼 host + 凭据。
///
/// 今天只有两条真实路径；中继 / SSH 隧道接入时在这里加变体，
/// 并在 [`connect`] 里显式分派（顺带让所有调用方编译期审查一遍）。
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

/// 连接目录的默认位置：`$AACODE_CONNECTIONS` 优先，否则 `{home}/connections.json`。
///
/// home 由调用方传入：桌面端的 `--user-data-dir` 会改写数据根目录，
/// 客户端库不自己猜（browser 端也没有可用的 home）。
pub fn catalog_path(home: &Path) -> PathBuf {
    if let Some(path) = std::env::var_os("AACODE_CONNECTIONS") {
        return PathBuf::from(path);
    }
    home.join("connections.json")
}

/// 客户端本地的连接目录；不是 source of truth，只记「连过哪些 server」。
pub struct ConnectionCatalog {
    path: PathBuf,
    entries: Vec<ConnectionEntry>,
}

impl ConnectionCatalog {
    pub fn load(path: PathBuf) -> Result<Self, String> {
        restrict_permissions(&path);
        let entries = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|error| format!("解析 {} 失败: {error}", path.display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(format!("读取 {} 失败: {error}", path.display())),
        };
        Ok(Self { path, entries })
    }

    /// 空目录（文件损坏时的兜底）：只丢连接记录，不该让整个应用起不来。
    pub fn empty(path: PathBuf) -> Self {
        Self {
            path,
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
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
        }
        // 临时文件必须每进程唯一：固定名字会让并发写入（多实例/并行测试）
        // 互相截断，rename 之后得到一个半截的 JSON。
        let temp = self.path.with_file_name(format!(
            ".connections.{}.tmp",
            std::process::id()
        ));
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

#[cfg(not(unix))]
fn restrict_permissions(_path: &std::path::Path) {}

/// 配对前读 server 描述；协议版本不兼容时明确报错，不猜。
pub async fn fetch_descriptor(host: &str) -> Result<ServerDescriptor, String> {
    let host = host.trim_end_matches('/')
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    let url = format!("http://{host}/environment");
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
    if !protocol_compatible(descriptor.protocol_version) {
        return Err(format!(
            "server {} 的协议版本 {} 不在客户端支持区间 {}..={}",
            descriptor.server_id, descriptor.protocol_version, SUPPORTED_PROTOCOL_MIN,
            PROTOCOL_VERSION
        ));
    }
    Ok(descriptor)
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

async fn handshake(host: &str, code: &str) -> Result<RemoteConnection, String> {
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
                cwd: std::env::current_dir().ok()
                    .map(|path| path.to_string_lossy().into_owned()),
            }
            .to_json()
            .into(),
        ))
        .await
        .map_err(|error| error.to_string())?;

    // 等认证结果；其它消息先缓存，连接建立后按协议顺序回放。
    let mut pending = Vec::new();
    let mut client_id = String::new();
    let mut access_token = String::new();
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(10), reader.next())
            .await
            .map_err(|_| "认证超时：server 没有回 AuthResult".to_owned())?;
        let Some(Ok(Message::Text(text))) = frame else {
            return Err("认证期间连接断开".into());
        };
        let Some(message) = HostMessage::from_json(&text) else { continue };
        if let HostMessage::AuthResult { ok, reason, client_id: id, access_token: token, .. } = &message {
            if !ok {
                return Err(format!("认证失败: {}", reason.clone().unwrap_or_default()));
            }
            client_id = id.clone().unwrap_or_default();
            access_token = token.clone().unwrap_or_default();
            break;
        }
        pending.push(message);
    }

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

fn now() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    format!("{seconds}")
}

/// 同设备桌面端的免配对码引导：读 server 写的 local_server.json。
///
/// 文件里带真实 host、server_id 和 token，GUI 不会去猜默认端口，
/// 也不会误连端口上跑的其它服务。远端场景没有这个文件，返回 None。
pub fn local_bootstrap() -> Option<LocalBootstrap> {
    let path = if let Some(path) = std::env::var_os("AACODE_LOCAL_SERVER") {
        std::path::PathBuf::from(path)
    } else {
        aacode_config::home().join("local_server.json")
    };
    read_bootstrap(&path)
}

/// 读指定路径的引导文件。dev 模式用独立文件，避免和稳定版/上一次运行的 server 串台。
pub fn read_bootstrap(path: &std::path::Path) -> Option<LocalBootstrap> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<LocalBootstrap>(&text).ok()
}
