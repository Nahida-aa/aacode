//! aacode-server 的 Rust 客户端库。
//!
//! - `ConnectionCatalog`：本地保存的已知 server（多 environment），按 server_id 分键
//! - `fetch_descriptor`：配对前读 `GET /environment`，校验协议版本
//! - `connect`：WebSocket 握手 + 配对码认证，返回命令/事件两个通道

use std::path::PathBuf;
use std::time::Duration;

use aacode_protocol::{
    ClientMessage, HostMessage, LocalBootstrap, PROTOCOL_VERSION, ServerDescriptor,
};
use futures::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionEntry {
    pub server_id: String,
    pub host: String,
    pub label: String,
    /// 认证成功后 server 下发的长效令牌；有它才能在启动时自动连接。
    pub access_token: Option<String>,
    pub last_connected_at: Option<String>,
}

fn catalog_path() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("AACODE_CONNECTIONS") {
        return Ok(PathBuf::from(path));
    }
    dirs::config_dir()
        .map(|dir| dir.join("aacode").join("connections.json"))
        .ok_or_else(|| "无法定位配置目录".into())
}

/// 客户端本地的连接目录；不是 source of truth，只记「连过哪些 server」。
pub struct ConnectionCatalog {
    path: PathBuf,
    entries: Vec<ConnectionEntry>,
}

impl ConnectionCatalog {
    pub fn load() -> Result<Self, String> {
        let path = catalog_path()?;
        restrict_permissions(&path);
        let entries = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|error| format!("解析 {} 失败: {error}", path.display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(format!("读取 {} 失败: {error}", path.display())),
        };
        Ok(Self { path, entries })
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
                last_connected_at: Some(now()),
            });
        }
        self.persist()
    }

    fn persist(&self) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&self.entries)
            .map_err(|error| format!("序列化连接目录失败: {error}"))?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建 {} 失败: {error}", parent.display()))?;
        }
        let temp = self.path.with_extension("tmp");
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
    if descriptor.protocol_version != PROTOCOL_VERSION {
        return Err(format!(
            "server {} 的协议版本 {} 与客户端 {} 不兼容",
            descriptor.server_id, descriptor.protocol_version, PROTOCOL_VERSION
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
pub async fn connect(host: &str, code: &str) -> Result<RemoteConnection, String> {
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
        dirs::config_dir()?.join("aacode").join("local_server.json")
    };
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<LocalBootstrap>(&text).ok()
}
