//! aacode-server：远程最小版的独立 server 进程。
//!
//! 内部跑多个 acp_client 会话；对外 WebSocket + 配对码。
//! 最小版：LAN/Tailscale 直连、不做公网/后台服务。

mod protocol;
mod session_registry;

use std::path::PathBuf;
use std::sync::Arc;

use acp_client::{AcpAgentSpec, SessionInput};
use futures::{SinkExt, StreamExt};
use protocol::{ClientMessage, HostMessage};
use rand::Rng;
use session_registry::SessionRegistry;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::Message;

const DEFAULT_PORT: u16 = 3773;

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("server 错误: {error}");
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
    let listener = TcpListener::bind(format!("0.0.0.0:{port}"))
        .await
        .map_err(|error| format!("监听 0.0.0.0:{port} 失败: {error}"))?;

    eprintln!("aacode-server 已启动");
    eprintln!("配对码: {code}");
    eprintln!("监听: 0.0.0.0:{port}");
    eprintln!("agent: {} {:?}", spec.command, spec.args);

    let (broadcast_tx, _) = broadcast::channel::<HostMessage>(256);
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    let state = Arc::new(ServerState {
        code,
        registry: Arc::new(SessionRegistry::new(spec, cwd.clone(), broadcast_tx.clone())),
        broadcast_tx,
        cwd,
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

struct ServerState {
    code: String,
    registry: Arc<SessionRegistry>,
    broadcast_tx: broadcast::Sender<HostMessage>,
    cwd: std::path::PathBuf,
}

async fn handle_client(
    stream: TcpStream,
    state: Arc<ServerState>,
) -> Result<(), Box<dyn std::error::Error>> {
    let ws = tokio_tungstenite::accept_async(stream).await?;
    let (mut writer, mut reader) = ws.split();
    let mut authenticated = false;
    let mut rx = state.broadcast_tx.subscribe();

    loop {
        tokio::select! {
            incoming = reader.next() => {
                let Some(Ok(Message::Text(text))) = incoming else { break };
                let Some(message) = ClientMessage::from_json(&text) else { continue };
                match message {
                    ClientMessage::Auth { code } => {
                        let ok = code == state.code;
                        writer.send(Message::Text(
                            HostMessage::AuthResult {
                                ok,
                                reason: if ok { None } else { Some("配对码错误".into()) },
                            }.to_json().into()
                        )).await?;
                        authenticated = ok;
                    }
                    message if !authenticated => {
                        let _ = writer.send(Message::Text(
                            HostMessage::Error { message: "未认证".into() }.to_json().into()
                        )).await;
                    }
                    ClientMessage::Capabilities => {
                        writer.send(Message::Text(
                            HostMessage::CapabilitiesResult {
                                fork: state.registry.supports_fork(),
                            }.to_json().into()
                        )).await?;
                    }
                    ClientMessage::SessionFork { parent_session_id } => {
                        if !state.registry.supports_fork() {
                            writer.send(Message::Text(
                                HostMessage::Error {
                                    message: "agent 不支持 session/fork".into(),
                                }.to_json().into()
                            )).await?;
                            continue;
                        }
                        let id = state.registry.create_fork(parent_session_id).await;
                        let _ = state.broadcast_tx.send(HostMessage::SessionCreated {
                            session_id: id.clone(),
                        });
                        writer.send(Message::Text(
                            HostMessage::SessionCreated { session_id: id }.to_json().into()
                        )).await?;
                    }
                    ClientMessage::AgentListSessions => {
                        match acp_client::list_agent_sessions(&state.registry.spec(), &state.cwd).await {
                            Ok(sessions) => {
                                writer.send(Message::Text(
                                    HostMessage::AgentSessions { sessions }.to_json().into()
                                )).await?;
                            }
                            Err(error) => {
                                writer.send(Message::Text(
                                    HostMessage::Error { message: error.to_string() }.to_json().into()
                                )).await?;
                            }
                        }
                    }
                    ClientMessage::SessionImport { agent_session_id, cwd } => {
                        let id = state.registry.import(agent_session_id, PathBuf::from(cwd)).await;
                        let _ = state.broadcast_tx.send(HostMessage::SessionCreated { session_id: id.clone() });
                        writer.send(Message::Text(
                            HostMessage::SessionCreated { session_id: id }.to_json().into()
                        )).await?;
                    }
                    ClientMessage::SessionList => {
                        let sessions = state.registry.list().await;
                        writer.send(Message::Text(
                            HostMessage::SessionListed { sessions }.to_json().into()
                        )).await?;
                    }
                    ClientMessage::SessionNew => {
                        let id = state.registry.create().await;
                        // 广播让所有客户端知道有新会话
                        let _ = state.broadcast_tx.send(HostMessage::SessionCreated {
                            session_id: id.clone(),
                        });
                        writer.send(Message::Text(
                            HostMessage::SessionCreated { session_id: id }.to_json().into()
                        )).await?;
                    }
                    ClientMessage::Prompt { session_id, text, steer } => {
                        if let Some(handle) = state.registry.handle(&session_id).await {
                            let input = if steer {
                                SessionInput::steer(text)
                            } else {
                                SessionInput::follow_up(text)
                            };
                            let _ = handle.input_tx.send(input);
                        }
                    }
                    ClientMessage::SessionClose { session_id } => {
                        // drop handle（关闭 input_tx/decision_tx）→ session loop 退出 →
                        // terminal settlement 在 session task 里完成。
                        state.registry.remove(&session_id).await;
                    }
                    ClientMessage::Cancel { session_id } => {
                        if let Some(handle) = state.registry.handle(&session_id).await {
                            let _ = handle.cancel_tx.send(());
                        }
                    }
                    ClientMessage::PermissionDecision { session_id, decision } => {
                        if let Some(handle) = state.registry.handle(&session_id).await {
                            let _ = handle.permission_tx.send(decision);
                        }
                    }
                    ClientMessage::ElicitationDecision { session_id, decision } => {
                        if let Some(handle) = state.registry.handle(&session_id).await {
                            let _ = handle.elicitation_tx.send(decision);
                        }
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
