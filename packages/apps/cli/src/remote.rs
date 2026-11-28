//! `aacode-cli remote`：连 aacode-server 的远端 REPL。

use std::io::BufRead;

use futures::{SinkExt, StreamExt};
use tokio_tungstenite::{connect_async, tungstenite::Message};

use crate::protocol::{ClientMessage, HostMessage};

/// stdin 的一行，或 EOF（管道结束）。EOF 不代表退出——agent 可能还在慢慢回。
enum RemoteInput {
    Line(String),
    Eof,
}

pub async fn run(host: &str, code: &str) -> Result<(), String> {
    let url = format!("ws://{host}");
    let (ws, _) = connect_async(&url)
        .await
        .map_err(|error| format!("连接 {url} 失败: {error}"))?;
    let (mut writer, mut reader) = ws.split();

    writer
        .send(Message::Text(
            ClientMessage::Auth { code: code.to_owned() }.to_json().into(),
        ))
        .await
        .map_err(|error| error.to_string())?;

    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<RemoteInput>();
    tokio::spawn(async move {
        loop {
            let line = tokio::task::spawn_blocking(|| {
                let mut line = String::new();
                match std::io::stdin().lock().read_line(&mut line) {
                    Ok(0) => None,
                    Ok(_) => Some(line.trim_end().to_owned()),
                    Err(_) => None,
                }
            })
            .await
            .ok()
            .flatten();
            match line {
                Some(line) => {
                    if line_tx.send(RemoteInput::Line(line)).is_err() {
                        break;
                    }
                }
                None => {
                    let _ = line_tx.send(RemoteInput::Eof);
                    break;
                }
            }
        }
    });

    let mut authenticated = false;
    let mut stdin_open = true;
    loop {
        tokio::select! {
            incoming = reader.next() => {
                let Some(Ok(Message::Text(text))) = incoming else { break };
                let Some(message) = HostMessage::from_json(&text) else { continue };
                match message {
                    HostMessage::AuthResult { ok, reason } => {
                        if ok {
                            eprintln!("连接成功。输入消息开始对话；/exit 退出。");
                            authenticated = true;
                        } else {
                            return Err(format!("认证失败: {}", reason.unwrap_or_default()));
                        }
                    }
                    HostMessage::Entry { entry, .. } => println!("{}", render_entry(entry)),
                    HostMessage::PermissionRequest { .. } => eprintln!("权限请求（远端暂用默认回答）"),
                    HostMessage::ElicitationRequest { .. } => eprintln!("信息请求（远端暂跳过）"),
                    HostMessage::TurnEnd { stop_reason, .. } => {
                        eprintln!("[结束: {}]", stop_reason.unwrap_or_else(|| "?".into()))
                    }
                    HostMessage::Error { message } => eprintln!("error: {message}"),
                }
            }
            input = line_rx.recv(), if stdin_open => {
                let Some(input) = input else { break };
                match input {
                    RemoteInput::Eof => {
                        eprintln!("stdin 已关闭；仍在等待 agent 消息，Ctrl-C 退出。");
                        stdin_open = false; // 禁用 line 分支，避免 closed channel 忙循环
                    }
                    RemoteInput::Line(line) => {
                        if !authenticated { continue; }
                        if line == "/exit" { break; }
                        if line.is_empty() { continue; }
                        writer.send(Message::Text(
                            ClientMessage::Prompt { session_id: String::new(), text: line }.to_json().into(),
                        )).await.map_err(|error| error.to_string())?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn render_entry(entry: acp_client::ThreadEntry) -> String {
    match entry {
        acp_client::ThreadEntry::UserText(text) => format!("you> {text}"),
        acp_client::ThreadEntry::Assistant { text, .. } => format!("agent> {text}"),
        acp_client::ThreadEntry::ToolCall { id, title, status } => {
            format!("tool[{status:?}] {}", if title.is_empty() { id } else { title })
        }
        other => format!("{other:?}"),
    }
}
