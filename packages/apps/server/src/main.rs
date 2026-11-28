//! aacode-server：远程最小版的独立 server 进程。
//!
//! 内部跑 acp_client 连外部 agent；对外 WebSocket + 配对码。
//! 最小版：单会话、LAN/Tailscale 直连、不做公网/后台服务。

mod protocol;

use std::sync::Arc;
use tokio::sync::Mutex;

use acp_client::{
    AcpAgentSpec, ElicitationDecision, PermissionDecision,
    SessionInput, ThreadEntry, elicitation_channels, permission_channels,
};
use futures::{SinkExt, StreamExt};
use protocol::{ClientMessage, HostMessage};
use rand::Rng;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::tungstenite::Message;

const DEFAULT_PORT: u16 = 3773;

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("host 错误: {error}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let all: Vec<String> = std::env::args().skip(1).collect();
    let mut port = DEFAULT_PORT;
    let mut agent_args: Vec<String> = Vec::new();
    for arg in all {
        if arg == "--lan" {
            continue;
        }
        if let Some(value) = arg.strip_prefix("--port=") {
            port = value.parse().map_err(|_| format!("非法端口 {value}"))?;
            continue;
        }
        agent_args.push(arg);
    }
    let command = agent_args
        .first()
        .ok_or("用法: aacode-server [--port=N] [--lan] <agent 命令> [参数...]")?
        .clone();
    let mut spec = AcpAgentSpec::from_command(&command);
    spec.args.extend(agent_args.into_iter().skip(1));

    let code = generate_code();
    let bind = "0.0.0.0"; // 最小版只监听 LAN；配对码是唯一门禁
    let listener = TcpListener::bind(format!("{bind}:{port}"))
        .await
        .map_err(|error| format!("监听 {bind}:{port} 失败: {error}"))?;

    eprintln!("aacode-server 已启动");
    eprintln!("配对码: {code}");
    eprintln!("监听: {bind}:{port}");
    eprintln!("agent: {} {:?}", spec.command, spec.args);

    // acp_client 会话的输入 / 广播 / 交互通道
    let (input_tx, input_rx) = mpsc::unbounded_channel::<SessionInput>();
    let (broadcast_tx, _) = broadcast::channel::<HostMessage>(256);
    let (cancel_tx, cancel_rx) = mpsc::unbounded_channel::<()>();
    let (permissions, permission_client) = permission_channels();
    let (elicitations, elicitation_client) = elicitation_channels();

    // 权限 / elicitation 请求 → 广播给客户端。
    // 客户端的回答经 HostState 里的 decision_tx 回送 handler。
    let perm_tx = broadcast_tx.clone();
    let mut permission_rx = permissions.prompt_rx;
    tokio::spawn(async move {
        while let Some(prompt) = permission_rx.recv().await {
            let _ = perm_tx.send(HostMessage::PermissionRequest {
                session_id: String::new(), // 最小版单会话
                prompt,
            });
        }
    });
    let eli_tx = broadcast_tx.clone();
    let mut elicitation_rx = elicitations.prompt_rx;
    tokio::spawn(async move {
        while let Some(prompt) = elicitation_rx.recv().await {
            let _ = eli_tx.send(HostMessage::ElicitationRequest {
                session_id: String::new(),
                prompt,
            });
        }
    });

    // 运行 ACP 会话（后台 task）
    let entry_tx = broadcast_tx.clone();
    let session_spec = spec;
    let session_cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    tokio::spawn(async move {
        let result = acp_client::run_session_auto(
            &session_spec,
            &session_cwd,
            Arc::new(Mutex::new(input_rx)),
            move |entry: ThreadEntry| {
                let _ = entry_tx.send(HostMessage::Entry {
                    session_id: String::new(),
                    entry,
                });
            },
            Arc::new(Mutex::new(cancel_rx)),
            Some(Arc::new(permission_client)),
            Some(Arc::new(elicitation_client)),
            None,
            None,
        )
        .await;
        if let Err(error) = result {
            eprintln!("ACP 会话错误: {error}");
        }
    });

    // WebSocket 客户端循环
    let state = Arc::new(HostState {
        code,
        input_tx,
        cancel_tx,
        broadcast_tx,
        permission_decision_tx: permissions.decision_tx,
        elicitation_decision_tx: elicitations.decision_tx,
    });

    loop {
        let (stream, address) = listener
            .accept()
            .await
            .map_err(|error| format!("accept 失败: {error}"))?;
        eprintln!("连接: {address}");
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            if let Err(error) = handle_client(stream, state).await {
                eprintln!("客户端处理错误: {error}");
            }
        });
    }
}

struct HostState {
    code: String,
    input_tx: mpsc::UnboundedSender<SessionInput>,
    cancel_tx: mpsc::UnboundedSender<()>,
    broadcast_tx: broadcast::Sender<HostMessage>,
    permission_decision_tx: mpsc::UnboundedSender<PermissionDecision>,
    elicitation_decision_tx: mpsc::UnboundedSender<ElicitationDecision>,
}

async fn handle_client(
    stream: TcpStream,
    state: Arc<HostState>,
) -> Result<(), Box<dyn std::error::Error>> {
    let ws = tokio_tungstenite::accept_async(stream).await?;
    let (mut writer, mut reader) = ws.split();
    let mut rx = state.broadcast_tx.subscribe();

    loop {
        tokio::select! {
            incoming = reader.next() => {
                let Some(Ok(Message::Text(text))) = incoming else { break };
                let Some(message) = ClientMessage::from_json(&text) else { continue };
                match message {
                    ClientMessage::Auth { code } => {
                        let ok = code == state.code;
                        let response = HostMessage::AuthResult {
                            ok,
                            reason: if ok { None } else { Some("配对码错误".into()) },
                        };
                        writer.send(Message::Text(response.to_json().into())).await?;
                    }
                    ClientMessage::Prompt { text, .. } => {
                        let _ = state.input_tx.send(SessionInput::Prompt(text));
                    }
                    ClientMessage::Cancel { .. } => {
                        let _ = state.cancel_tx.send(());
                    }
                    ClientMessage::PermissionDecision { decision, .. } => {
                        let _ = state.permission_decision_tx.send(decision);
                    }
                    ClientMessage::ElicitationDecision { decision, .. } => {
                        let _ = state.elicitation_decision_tx.send(decision);
                    }
                }
            }
            outgoing = rx.recv() => {
                if let Ok(message) = outgoing {
                    writer.send(Message::Text(message.to_json().into())).await?;
                }
            }
        }
    }
    Ok(())
}

fn generate_code() -> String {
    let mut rng = rand::rng();
    (0..6)
        .map(|_| rng.random_range(b'0'..=b'9') as char)
        .collect()
}
