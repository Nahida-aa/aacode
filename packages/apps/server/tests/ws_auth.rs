//! server 的 WS 级集成测试：真实起进程、走 WebSocket 验认证边界。
//!
//! 用 `--bind=0.0.0.0 --port=0` 起 server，再从 127.0.0.1 连过去：
//! `RemoteReachable` 策略下 loopback 对端不算可信，等同于「远端首次连接」（R2）。
//! 覆盖：未认证被拒（R2）、配对码错误可区分且不泄漏（R6）、配对成功拿客户端凭据、
//! 凭据重启内复用（R5）、撤销后连接断开（R4）。

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aacode_contracts::{
    AuthFailure, ClientFrame, ClientInfo, ClientKind, ClientMessage, HostFrame, HostMessage,
    PROTOCOL_VERSION, ResponseResult,
};
use futures::{SinkExt, StreamExt};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// 测试用 server：随机端口 + 临时 home，drop 时杀进程并清目录。
struct Server {
    child: tokio::process::Child,
    home: PathBuf,
    port: u16,
    /// 启动时终端打印的配对码（只在这里出现一次，用掉即换新）。
    code: String,
    /// 继续排空 stderr：读端一关，server 后续的 eprintln 会写失败。
    _lines: mpsc::UnboundedReceiver<String>,
}

impl Server {
    async fn start() -> Self {
        let home = std::env::temp_dir().join(format!(
            "aacode-ws-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("系统时间")
                .as_nanos()
        ));
        std::fs::create_dir_all(&home).expect("创建临时 home");

        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_aacode-server"))
            .args(["up", "--bind=0.0.0.0", "--port=0"])
            .env("AACODE_HOME", &home)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("启动 aacode-server");

        let stderr = child.stderr.take().expect("拿到 stderr");
        let mut lines = BufReader::new(stderr).lines();
        let (tx, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });

        // 启动打印里认端口与配对码；其余行直接跳过。
        let (mut port, mut code) = (None, None);
        while port.is_none() || code.is_none() {
            let line = timeout(Duration::from_secs(30), rx.recv())
                .await
                .expect("server 启动超时")
                .expect("server 启动前退出");
            let text = line.trim();
            if let Some(rest) = text.strip_prefix("监听: ") {
                let addr = rest.split('（').next().unwrap_or(rest).trim();
                port = addr.rsplit(':').next().and_then(|value| value.parse().ok());
            } else if let Some(rest) = text.strip_prefix("配对码: ") {
                code = Some(rest.split('（').next().unwrap_or(rest).trim().to_owned());
            }
        }

        Self {
            child,
            home,
            port: port.expect("启动打印里没有监听端口"),
            code: code.expect("启动打印里没有配对码"),
            _lines: rx,
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // 先杀进程再删目录：避免它还在写引导文件。
        let _ = self.child.start_kill();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

async fn connect(port: u16) -> Socket {
    let (socket, response) = connect_async(format!("ws://127.0.0.1:{port}/ws"))
        .await
        .expect("连上 /ws");
    assert_eq!(response.status().as_u16(), 101, "应升级成 WebSocket");
    socket
}

async fn send(socket: &mut Socket, message: ClientMessage) {
    // 请求号只用于归属应答，测试里递增即可。
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let frame = ClientFrame {
        request_id: NEXT.fetch_add(1, Ordering::Relaxed),
        message,
    };
    socket
        .send(Message::Text(frame.to_json().into()))
        .await
        .expect("发送 ClientFrame");
}

/// 取下一条载荷：应答取 `Ok` 里的消息，应答错误折成 `HostMessage::Error`，
/// 推送原样返回（顺序由 server 保证，测试按到达顺序断言）。
async fn next_host(socket: &mut Socket) -> HostMessage {
    loop {
        match timeout(Duration::from_secs(10), socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                let frame = HostFrame::from_json(&text).expect("server 帧可解析");
                match frame {
                    HostFrame::Event { event, .. } => return event,
                    HostFrame::Response { result, .. } => match result {
                        ResponseResult::Ok { message } => return message,
                        ResponseResult::Ack => continue,
                        ResponseResult::Error { message } => return HostMessage::Error { message },
                    },
                }
            }
            Ok(Some(Ok(Message::Close(_))) | None) => panic!("server 提前关闭连接"),
            Ok(Some(Ok(_))) => continue,
            Ok(Some(Err(error))) => panic!("WebSocket 出错: {error}"),
            Err(_) => panic!("等 server 消息超时"),
        }
    }
}

/// 等连接被 server 关掉（撤销后两条连接都该断）。
async fn wait_closed(socket: &mut Socket) {
    let closed = timeout(Duration::from_secs(10), async {
        loop {
            match socket.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(_)) => continue,
            }
        }
    });
    assert!(closed.await.is_ok(), "撤销后连接应被断开");
}

fn client(label: &str) -> ClientInfo {
    ClientInfo {
        label: label.to_owned(),
        kind: ClientKind::Cli,
        version: "2027.1.1".to_owned(),
        protocol_version: PROTOCOL_VERSION,
    }
}

fn auth(credential: &str, label: &str) -> ClientMessage {
    ClientMessage::Auth {
        credential: credential.to_owned(),
        client: client(label),
        cwd: None,
    }
}

/// R2 + R6：未认证的连接拿不到任何数据；错误配对码只回分类失败，不泄漏凭据。
#[tokio::test]
async fn unauthenticated_connection_gets_no_data() {
    let server = Server::start().await;
    let mut socket = connect(server.port).await;

    send(&mut socket, ClientMessage::ThreadList).await;
    match next_host(&mut socket).await {
        HostMessage::Error { message } => assert_eq!(message, "未认证"),
        other => panic!("未认证的连接不该拿到数据: {other:?}"),
    }

    // 形如配对码但不是当前值的输入：走配对码分支，回可区分的失败分类。
    let wrong = format!("A{}", &server.code[1..]);
    send(&mut socket, auth(&wrong, "intruder")).await;
    match next_host(&mut socket).await {
        HostMessage::AuthResult {
            ok: false,
            reason: Some(AuthFailure::InvalidPairingCode),
            client_id: None,
            client_token: None,
            ..
        } => {}
        other => panic!("错误配对码应回 InvalidPairingCode: {other:?}"),
    }
}

/// R3 + R5 + R4：配对拿每客户端凭据 → 复用它重连 → 撤销后连接断开。
#[tokio::test]
async fn pairing_issues_reusable_client_token_and_revoke_disconnects() {
    let server = Server::start().await;
    let mut first = connect(server.port).await;
    send(&mut first, auth(&server.code, "laptop")).await;

    let (client_id, client_token) = match next_host(&mut first).await {
        HostMessage::AuthResult {
            ok: true,
            client_id: Some(client_id),
            client_token: Some(client_token),
            default_cwd,
            ..
        } => {
            assert!(!default_cwd.is_empty(), "认证结果要给出默认 cwd");
            (client_id, client_token)
        }
        other => panic!("正确配对码应认证成功: {other:?}"),
    };
    // client_token 是客户端自己的凭据，不是配对码。
    assert_ne!(client_token, server.code, "不该回显全局/配对凭据");

    // 认证后命令可用。
    send(&mut first, ClientMessage::ThreadList).await;
    match next_host(&mut first).await {
        HostMessage::ThreadListed { threads } => assert!(threads.is_empty()),
        other => panic!("认证后应能列会话: {other:?}"),
    }

    // 打开线程走请求/应答：回快照 + 修订号（未知线程为空、序号 0）。
    send(
        &mut first,
        ClientMessage::ThreadOpen {
            thread_id: "s1".to_owned(),
        },
    )
    .await;
    match next_host(&mut first).await {
        HostMessage::ThreadEntries {
            thread_id,
            entries,
            sequence,
        } => {
            assert_eq!(thread_id, "s1");
            assert!(entries.is_empty());
            assert_eq!(sequence, 0);
        }
        other => panic!("ThreadOpen 应回条目快照: {other:?}"),
    }

    // 凭据复用：第二次连接直接用 client_token，不再消耗配对码，且是同一条记录（R5）。
    let mut second = connect(server.port).await;
    send(&mut second, auth(&client_token, "laptop")).await;
    match next_host(&mut second).await {
        HostMessage::AuthResult {
            ok: true,
            client_id: Some(again),
            client_token: Some(reused),
            ..
        } => {
            assert_eq!(again, client_id, "复用凭据应命中同一条记录");
            assert_eq!(reused, client_token, "已登记的凭据不再换新");
        }
        other => panic!("客户端凭据应可直接认证: {other:?}"),
    }

    // 撤销：登记表置撤销时间，并断开该客户端的所有连接（R4）。
    send(
        &mut first,
        ClientMessage::ClientRevoke {
            client_id: client_id.clone(),
        },
    )
    .await;
    match next_host(&mut first).await {
        HostMessage::ClientsListed { clients } => {
            let revoked = clients
                .iter()
                .find(|entry| entry.client_id == client_id)
                .expect("登记表里应有该客户端");
            assert!(revoked.revoked_at.is_some(), "撤销后应带撤销时间");
        }
        other => panic!("撤销应回最新客户端列表: {other:?}"),
    }
    wait_closed(&mut first).await;
    wait_closed(&mut second).await;

    // 撤销后的凭据不能再用：分类为 RevokedCredential，提示需要重新配对。
    let mut third = connect(server.port).await;
    send(&mut third, auth(&client_token, "laptop")).await;
    match next_host(&mut third).await {
        HostMessage::AuthResult {
            ok: false,
            reason: Some(AuthFailure::RevokedCredential),
            ..
        } => {}
        other => panic!("已撤销的凭据应被拒绝: {other:?}"),
    }
}
