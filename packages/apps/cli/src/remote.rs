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
    let mut current_session: Option<String> = None;
    let mut agents: Vec<acp_client::AgentDescriptor> = Vec::new();
    let mut agent_sessions: Vec<acp_client::DiscoveredAgentSession> = Vec::new();
    let mut importing = false;
    let mut pending_prompts: Vec<String> = Vec::new();
    loop {
        tokio::select! {
            incoming = reader.next() => {
                let Some(Ok(Message::Text(text))) = incoming else { break };
                let Some(message) = HostMessage::from_json(&text) else { continue };
                match message {
                    HostMessage::AuthResult { ok, reason } => {
                        if ok {
                            eprintln!("连接成功。 (/agents 列 agent，/sessions 列会话，/new 新建，/import 导入，/exit 退出)");
                            authenticated = true;
                            writer.send(Message::Text(
                                ClientMessage::AgentList.to_json().into()
                            )).await.map_err(|error| error.to_string())?;
                            writer.send(Message::Text(
                                ClientMessage::SessionList.to_json().into()
                            )).await.map_err(|error| error.to_string())?;
                        } else {
                            return Err(format!("认证失败: {}", reason.unwrap_or_default()));
                        }
                    }
                    HostMessage::SessionListed { sessions } => {
                        if sessions.is_empty() {
                            eprintln!("没有会话。输入 /new 创建，或由其它客户端创建。");
                        } else {
                            eprintln!("会话: {}", sessions.join(", "));
                            current_session = sessions.into_iter().next();
                            eprintln!("当前: {:?}", current_session);
                        }
                    }
                    HostMessage::SessionCreated { session_id } => {
                        eprintln!("已创建会话 {session_id}");
                        current_session = Some(session_id.clone());
                        for prompt in pending_prompts.drain(..) {
                            writer.send(Message::Text(
                                ClientMessage::Prompt { session_id: session_id.clone(), text: prompt, steer: true }
                                    .to_json().into()
                            )).await.map_err(|error| error.to_string())?;
                        }
                    }
                    HostMessage::Entry { entry, .. } => println!("{}", render_entry(entry)),
                    HostMessage::PermissionRequest { .. } => eprintln!("权限请求（远端暂用默认回答）"),
                    HostMessage::ElicitationRequest { .. } => eprintln!("信息请求（远端暂跳过）"),
                    HostMessage::TurnEnd { stop_reason, .. } => {
                        eprintln!("[结束: {}]", stop_reason.unwrap_or_else(|| "?".into()))
                    }
                    HostMessage::Agents { agents: listed } => {
                        eprintln!("可用 agent：");
                        for agent in &listed {
                            eprintln!("  {} — {} {:?}", agent.name, agent.command, agent.args);
                        }
                        agents = listed;
                    }
                    HostMessage::AgentSessions { sessions } => {
                        eprintln!("agent 上的会话：");
                        for (i, item) in sessions.iter().enumerate() {
                            let dirs = std::iter::once(item.session.cwd.as_str())
                                .chain(item.session.additional_directories.iter().map(String::as_str))
                                .collect::<Vec<_>>().join(", ");
                            eprintln!("  [{}] {} / {} — {} ({}){}", i + 1,
                                item.agent,
                                item.session.title.as_deref().unwrap_or("(无标题)"),
                                item.session.id, dirs,
                                item.session.updated_at.as_deref()
                                    .map(|time| format!(" @ {time}")).unwrap_or_default());
                        }
                        agent_sessions = sessions;
                        eprintln!("输入序号导入，其它输入取消：");
                    }
                    HostMessage::CapabilitiesResult { agent, capabilities } => {
                        eprintln!("{agent} 能力: protocol={} fork={}",
                            capabilities.protocol,
                            if capabilities.fork { "支持" } else { "不支持" });
                    }
                    HostMessage::SessionEnded { session_id, reason } => {
                        eprintln!("会话 {session_id} 已结束: {}", reason.unwrap_or_else(|| "正常".into()));
                        if current_session.as_deref() == Some(session_id.as_str()) {
                            current_session = None;
                        }
                    }
                    HostMessage::SubagentUpdate {
                        parent_session_id, child_session_id, title, state
                    } => {
                        eprintln!("[subagent {parent_session_id} -> {child_session_id}] {}: {}",
                            title.unwrap_or_else(|| "?".into()),
                            state.unwrap_or_else(|| "?".into()));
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
                        if line == "/agents" {
                            writer.send(Message::Text(
                                ClientMessage::AgentList.to_json().into()
                            )).await.map_err(|error| error.to_string())?;
                            continue;
                        }
                        if line == "/new" || line.starts_with("/new ") {
                            let requested = line.strip_prefix("/new ").map(str::trim);
                            let agent = pick_agent(&agents, requested);
                            match agent {
                                Ok(agent) => {
                                    writer.send(Message::Text(
                                        ClientMessage::SessionNew { agent }.to_json().into()
                                    )).await.map_err(|error| error.to_string())?;
                                }
                                Err(error) => eprintln!("{error}"),
                            }
                            continue;
                        }
                        if importing {
                            importing = false;
                            if let Ok(i) = line.parse::<usize>() {
                                if i >= 1 && i <= agent_sessions.len() {
                                    let session = agent_sessions[i - 1].clone();
                                    writer.send(Message::Text(
                                        ClientMessage::SessionImport {
                                            agent: session.agent,
                                            agent_session_id: session.session.id,
                                            cwd: session.session.cwd,
                                        }.to_json().into()
                                    )).await.map_err(|error| error.to_string())?;
                                }
                            }
                            continue;
                        }
                        if line == "/import" || line.starts_with("/import ") {
                            // `/import opencode,glm` 只查指定 agent；`/import` 查全部。
                            let selected = line.strip_prefix("/import ")
                                .map(|rest| rest.split(',').map(|name| name.trim().to_owned())
                                    .filter(|name| !name.is_empty()).collect::<Vec<_>>())
                                .unwrap_or_default();
                            importing = true;
                            writer.send(Message::Text(
                                ClientMessage::AgentListSessions { agents: selected }.to_json().into()
                            )).await.map_err(|error| error.to_string())?;
                            continue;
                        }
                        if line == "/help" {
                            eprintln!("{}", concat!(
                                "/agents 列 agent；/new [agent] 新建；/import [agent1,agent2] 查会话并导入；",
                                "/capabilities [agent] 查能力；/fork [agent] <parent_id>；",
                                "/sessions /close /exit"
                            ));
                            continue;
                        }
                        if line == "/capabilities" || line.starts_with("/capabilities ") {
                            let requested = line.strip_prefix("/capabilities ").map(str::trim);
                            match pick_agent(&agents, requested) {
                                Ok(agent) => {
                                    writer.send(Message::Text(
                                        ClientMessage::Capabilities { agent }.to_json().into()
                                    )).await.map_err(|error| error.to_string())?;
                                }
                                Err(error) => eprintln!("{error}"),
                            }
                            continue;
                        }
                        if let Some(rest) = line.strip_prefix("/fork ") {
                            // `/fork [agent] <parent_id>`
                            let mut parts = rest.split_whitespace();
                            let first = parts.next().unwrap_or("");
                            let (agent, parent) = if agents.iter().any(|item| item.name == first) {
                                (Some(first), parts.collect::<Vec<_>>().join(" "))
                            } else {
                                (None, rest.trim().to_owned())
                            };
                            match pick_agent(&agents, agent) {
                                Ok(agent) => {
                                    writer.send(Message::Text(
                                        ClientMessage::SessionFork { agent, parent_session_id: parent }
                                            .to_json().into()
                                    )).await.map_err(|error| error.to_string())?;
                                }
                                Err(error) => eprintln!("{error}"),
                            }
                            continue;
                        }
                        if line == "/close" {
                            if let Some(id) = current_session.clone() {
                                writer.send(Message::Text(
                                    ClientMessage::SessionClose { session_id: id }.to_json().into()
                                )).await.map_err(|error| error.to_string())?;
                            }
                            continue;
                        }
                        if line == "/sessions" {
                            writer.send(Message::Text(
                                ClientMessage::SessionList.to_json().into()
                            )).await.map_err(|error| error.to_string())?;
                            continue;
                        }
                        if line.is_empty() { continue; }
                        let Some(session_id) = current_session.clone() else {
                            eprintln!("没有会话：输入 /new 创建后再发消息。消息未发送：{line}");
                            continue;
                        };
                        writer.send(Message::Text(
                            ClientMessage::Prompt { session_id, text: line, steer: true }.to_json().into(),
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

/// 没指定 agent 时用第一个；agent 列表还没到就明确报错，不猜。
fn pick_agent(agents: &[acp_client::AgentDescriptor], requested: Option<&str>) -> Result<String, String> {
    if let Some(name) = requested {
        return agents
            .iter()
            .find(|agent| agent.name == name)
            .map(|agent| agent.name.clone())
            .ok_or_else(|| format!("未知 agent: {name}"));
    }
    agents
        .first()
        .map(|agent| agent.name.clone())
        .ok_or_else(|| "agent 列表还没到，稍后再试".into())
}
