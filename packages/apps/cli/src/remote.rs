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
    let url = format!("ws://{}/ws", host.trim_end_matches('/'));
    let (ws, _) = connect_async(&url)
        .await
        .map_err(|error| format!("连接 {url} 失败: {error}"))?;
    let (mut writer, mut reader) = ws.split();

    writer
        .send(Message::Text(
            ClientMessage::Auth {
                code: code.to_owned(),
                cwd: std::env::current_dir().ok()
                    .map(|path| path.to_string_lossy().into_owned()),
            }.to_json().into(),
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
    let mut my_client_id: Option<String> = None;
    /// 只有 /new、/fork 发起的 SessionCreated 才切换当前会话；导入是纯登记。
    let mut select_next_created = false;
    /// `/new` 交互流程：先选项目，再选 agent。
    let mut awaiting_project = false;
    let mut awaiting_new_agent = false;
    let mut pending_project: Option<String> = None;
    let mut stdin_open = true;
    let mut current_session: Option<String> = None;
    let mut config_options: std::collections::HashMap<String, Vec<acp_client::ConfigOption>> =
        std::collections::HashMap::new();
    let mut known_sessions: Vec<acp_client::SessionSummary> = Vec::new();
    let mut agents: Vec<acp_client::AgentDescriptor> = Vec::new();
    let mut projects: Vec<crate::protocol::Project> = Vec::new();
    let mut recent_projects: Vec<String> = Vec::new();
    let mut agent_sessions: Vec<acp_client::DiscoveredAgentSession> = Vec::new();
    let mut importing = false;
    let mut pending_prompts: Vec<String> = Vec::new();
    loop {
        tokio::select! {
            incoming = reader.next() => {
                let Some(Ok(Message::Text(text))) = incoming else { break };
                let Some(message) = HostMessage::from_json(&text) else { continue };
                match message {
                    HostMessage::AuthResult { ok, reason, client_id, default_cwd: cwd, access_token: _ } => {
                        if ok {
                            my_client_id = client_id;
                            let _ = cwd; // 旧字段：现在 cwd 从项目取
                            eprintln!("连接成功。 (/agents 列 agent，/sessions 列会话，/new 新建，/import 导入，/exit 退出)");
                            authenticated = true;
                            writer.send(Message::Text(
                                ClientMessage::AgentList.to_json().into()
                            )).await.map_err(|error| error.to_string())?;
                            writer.send(Message::Text(
                                ClientMessage::ProjectList { after_sequence: None }.to_json().into()
                            )).await.map_err(|error| error.to_string())?;
                            writer.send(Message::Text(
                                ClientMessage::SessionList.to_json().into()
                            )).await.map_err(|error| error.to_string())?;
                        } else {
                            return Err(format!("认证失败: {}", reason.unwrap_or_default()));
                        }
                    }
                    HostMessage::SessionListed { sessions } => {
                        known_sessions = sessions;
                        print_sessions(&known_sessions);
                        // 不自动选中归档会话；没有活跃会话时就不设当前会话。
                        if current_session.is_none() {
                            current_session = known_sessions.iter()
                                .find(|session| !session.archived)
                                .map(|session| session.session_id.clone());
                        }
                        if let Some(id) = &current_session {
                            eprintln!("当前: {id}");
                        }
                    }
                    HostMessage::SessionCreated { session_id, origin, summary } => {
                        let _ = session_id;
                        eprintln!("已创建会话 {} ({} / {}){}",
                            summary.session_id, summary.agent, summary.cwd,
                            if summary.archived { " [归档]" } else { "" });
                        if !known_sessions.iter().any(|item| item.session_id == summary.session_id) {
                            known_sessions.push(summary.clone());
                        }
                        let mine = origin.is_some() && origin == my_client_id;
                        if mine && select_next_created {
                            select_next_created = false;
                            current_session = Some(session_id.clone());
                            for prompt in pending_prompts.drain(..) {
                                writer.send(Message::Text(
                                    ClientMessage::Prompt { session_id: session_id.clone(), text: prompt, steer: true }
                                        .to_json().into()
                                )).await.map_err(|error| error.to_string())?;
                            }
                        }
                    }
                    HostMessage::Entry { entry, .. } => println!("{}", render_entry(entry)),
                    HostMessage::PermissionRequest { session_id, prompt } => {
                        // 远端最小版没有交互 UI：允许 Allow* 选项，否则取消。
                        // 必须明确回答，否则 agent 会一直等决策。
                        let option_id = prompt.options.iter()
                            .find(|option| option.kind.starts_with("Allow"))
                            .map(|option| option.id.clone());
                        eprintln!("权限请求: {} -> {}", prompt.title,
                            option_id.as_deref().unwrap_or("取消"));
                        writer.send(Message::Text(
                            ClientMessage::PermissionDecision {
                                session_id,
                                decision: acp_client::PermissionDecision { option_id },
                            }.to_json().into()
                        )).await.map_err(|error| error.to_string())?;
                    }
                    HostMessage::ElicitationRequest { session_id, prompt } => {
                        eprintln!("信息请求: {:?} -> 拒绝", prompt.mode);
                        writer.send(Message::Text(
                            ClientMessage::ElicitationDecision {
                                session_id,
                                decision: acp_client::ElicitationDecision::Decline,
                            }.to_json().into()
                        )).await.map_err(|error| error.to_string())?;
                    }
                    HostMessage::TurnEnd { stop_reason, .. } => {
                        eprintln!("[结束: {}]", stop_reason.unwrap_or_else(|| "?".into()))
                    }
                    HostMessage::Projects { projects: listed, recent, sequence: _ } => {
                        projects = listed;
                        recent_projects = recent;
                        print_projects(&projects, &recent_projects);
                    }
                    HostMessage::SessionConfigOptions { session_id, options } => {
                        config_options.insert(session_id.clone(), options);
                        let models: Vec<_> = config_options[&session_id].iter()
                            .filter(|option| option.category == "model")
                            .collect();
                        for option in &models {
                            if let acp_client::ConfigOptionKind::Select { current_value, options } = &option.kind {
                                eprintln!("会话 {session_id} 模型 {} 当前 {:?}: {}",
                                    option.name, current_value,
                                    options.iter().map(|item| item.name.as_str())
                                        .collect::<Vec<_>>().join(", "));
                            }
                        }
                    }
                    HostMessage::ProjectAdded { project, origin: _, sequence: _ } => {
                        eprintln!("已添加项目 {} — {} ({})", project.id, project.title, project.path);
                        if !projects.iter().any(|item| item.id == project.id) {
                            projects.push(project);
                        }
                    }
                    HostMessage::ProjectEntries { entries, truncated } => {
                        for entry in &entries {
                            eprintln!("  [{}] {}", entry.kind, entry.path);
                        }
                        if truncated {
                            eprintln!("  ... 结果已截断");
                        }
                    }
                    HostMessage::Agents { agents: listed, .. } => {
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
                    HostMessage::SessionsImported { sessions } => {
                        eprintln!("已导入 {} 个会话:", sessions.len());
                        for item in &sessions {
                            eprintln!("  {} / {} -> {} ({})", item.agent,
                                item.title.as_deref().unwrap_or("(无标题)"),
                                item.session_id, item.cwd);
                        }
                    }
                    HostMessage::ProjectRemoved { project_id, origin: _, sequence: _ } => {
                        eprintln!("项目已删除: {project_id}");
                    }
                    HostMessage::CapabilitiesResult { agent, capabilities } => {
                        let yes = |v: bool| if v { "是" } else { "否" };
                        eprintln!(
                            "{agent} 能力: protocol={} load={} list={} resume={} close={} delete={} fork={}",
                            capabilities.protocol,
                            yes(capabilities.load),
                            yes(capabilities.list),
                            yes(capabilities.resume),
                            yes(capabilities.close),
                            yes(capabilities.delete),
                            yes(capabilities.fork),
                        );
                    }
                    HostMessage::SessionEnded { session_id, reason } => {
                        eprintln!("会话 {session_id} 已结束: {}", reason.unwrap_or_else(|| "正常".into()));
                        known_sessions.retain(|item| item.session_id != session_id);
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
                    HostMessage::WorktreeCreated { project, .. } => {
                        eprintln!("worktree 已创建：{} ({})", project.title, project.path);
                        writer.send(Message::Text(
                            ClientMessage::ProjectList { after_sequence: None }.to_json().into()
                        )).await.map_err(|error| error.to_string())?;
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
                        if awaiting_project || awaiting_new_agent {
                            let requested = line.trim();
                            if requested == "/cancel" {
                                awaiting_project = false;
                                awaiting_new_agent = false;
                                pending_project = None;
                                eprintln!("已取消");
                                continue;
                            }
                            if awaiting_project {
                                awaiting_project = false;
                                let project = projects.iter()
                                    .find(|item| item.id == requested || item.title == requested)
                                    .cloned();
                                let project = match project {
                                    Some(project) => project,
                                    None => {
                                        eprintln!("未知项目: {requested}（先用 /projects 查看）");
                                        continue;
                                    }
                                };
                                pending_project = Some(project.id);
                                eprintln!("选择 agent:");
                                for agent in &agents {
                                    eprintln!("  {} — {} {:?}", agent.name, agent.command, agent.args);
                                }
                                eprintln!("输入 agent 名（/cancel 取消）：");
                                awaiting_new_agent = true;
                                continue;
                            }
                            awaiting_new_agent = false;
                            let project_id = pending_project.take().unwrap_or_default();
                            match pick_agent(&agents, Some(requested)) {
                                Ok(agent) => {
                                    select_next_created = true;
                                    writer.send(Message::Text(
                                        ClientMessage::SessionNew { agent, project_id }
                                            .to_json().into()
                                    )).await.map_err(|error| error.to_string())?;
                                }
                                Err(error) => eprintln!("{error}"),
                            }
                            continue;
                        }
                        if line == "/new" {
                            if projects.is_empty() {
                                eprintln!("还没有项目：先 /project add <path> 添加");
                                continue;
                            }
                            print_projects(&projects, &recent_projects);
                            eprintln!("输入项目 id 或标题（/cancel 取消）：");
                            awaiting_project = true;
                            continue;
                        }
                        if let Some(rest) = line.strip_prefix("/new ") {
                            // 一次性传两个：`/new <agent> <project_id>`
                            let rest = rest.trim();
                            let (agent, project_id) = match rest.split_once(char::is_whitespace) {
                                Some((agent, id)) => (agent, id.trim()),
                                None => {
                                    eprintln!("用法: /new <agent> <project_id>；或直接 /new 交互选择");
                                    continue;
                                }
                            };
                            if !projects.iter().any(|item| item.id == project_id) {
                                eprintln!("未知项目: {project_id}（先用 /projects 查看）");
                                continue;
                            }
                            match pick_agent(&agents, Some(agent)) {
                                Ok(agent) => {
                                    select_next_created = true;
                                    writer.send(Message::Text(
                                        ClientMessage::SessionNew {
                                            agent,
                                            project_id: project_id.to_owned(),
                                        }.to_json().into()
                                    )).await.map_err(|error| error.to_string())?;
                                }
                                Err(error) => eprintln!("{error}"),
                            }
                            continue;
                        }
                        if let Some(value) = line.strip_prefix("/model ") {
                            if let (Some(session_id), Some(option)) = (
                                &current_session,
                                config_options.get(current_session.as_deref().unwrap_or(""))
                                    .and_then(|options| options.iter()
                                        .find(|option| option.category == "model")),
                            ) {
                                writer.send(Message::Text(
                                    ClientMessage::ConfigOptionSelect {
                                        session_id: session_id.clone(),
                                        config_id: option.config_id.clone(),
                                        value: acp_client::ConfigOptionValueChoice::Id {
                                            value: value.trim().to_owned(),
                                        },
                                    }.to_json().into()
                                )).await.map_err(|error| error.to_string())?;
                            } else {
                                eprintln!("当前会话没有模型选项");
                            }
                            continue;
                        }
                        if let Some(rest) = line.strip_prefix("/agent add ") {
                            let parts: Vec<String> = rest.split_whitespace()
                                .map(str::to_owned).collect();
                            if let Some((command, args)) = parts.split_first() {
                                writer.send(Message::Text(
                                    ClientMessage::AgentAdd {
                                        command: command.clone(),
                                        args: args.to_vec(),
                                        name: None,
                                    }.to_json().into()
                                )).await.map_err(|error| error.to_string())?;
                            }
                            continue;
                        }
                        if line == "/projects" {
                            writer.send(Message::Text(
                                ClientMessage::ProjectList { after_sequence: None }.to_json().into()
                            )).await.map_err(|error| error.to_string())?;
                            continue;
                        }
                        if let Some(path) = line.strip_prefix("/project add ") {
                            writer.send(Message::Text(
                                ClientMessage::ProjectAdd {
                                    path: path.trim().to_owned(),
                                    title: None,
                                }.to_json().into()
                            )).await.map_err(|error| error.to_string())?;
                            continue;
                        }
                        if let Some(rest) = line.strip_prefix("/project rename ") {
                            let mut parts = rest.splitn(2, char::is_whitespace);
                            let id = parts.next().unwrap_or("").trim().to_owned();
                            let title = parts.next().unwrap_or("").trim().to_owned();
                            if !id.is_empty() && !title.is_empty() {
                                writer.send(Message::Text(
                                    ClientMessage::ProjectUpdate { id, title }.to_json().into()
                                )).await.map_err(|error| error.to_string())?;
                            }
                            continue;
                        }
                        if let Some(id) = line.strip_prefix("/project remove ") {
                            writer.send(Message::Text(
                                ClientMessage::ProjectRemove { id: id.trim().to_owned() }
                                    .to_json().into()
                            )).await.map_err(|error| error.to_string())?;
                            continue;
                        }
                        if let Some(path) = line.strip_prefix("/project browse ") {
                            writer.send(Message::Text(
                                ClientMessage::ProjectBrowse { path: path.trim().to_owned() }
                                    .to_json().into()
                            )).await.map_err(|error| error.to_string())?;
                            continue;
                        }
                        if importing {
                            importing = false;
                            match parse_import_selection(&line, &agent_sessions, &agents) {
                                Ok(selections) => {
                                    writer.send(Message::Text(
                                        ClientMessage::SessionImport { selections }.to_json().into()
                                    )).await.map_err(|error| error.to_string())?;
                                }
                                Err(error) => eprintln!("导入选择无效: {error}"),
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
                                "/agents 列 agent；/import [agent1,agent2] 查会话；选择: 1,3 多条 / agent:* 全部 / * 全部 agent；",
                                "/model <value> 切换模型；/agent add <command> [args...]；/projects /project add <path> /project rename <id> <title> /project remove <id> /project browse <path>；/new 交互选项目→agent 或 /new <agent> <project_id>；/capabilities [agent]；/fork <agent> <parent_id>；",
                                "/sessions /archive /use <id> /close /exit"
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
                            // `/fork <agent> <parent_id>`：agent 必须显式给出。
                            let mut parts = rest.split_whitespace();
                            let requested = parts.next().unwrap_or("");
                            let parent = parts.collect::<Vec<_>>().join(" ");
                            if parent.is_empty() {
                                eprintln!("用法: /fork <agent> <parent_id>");
                                continue;
                            }
                            match pick_agent(&agents, Some(requested)) {
                                Ok(agent) => {
                                    select_next_created = true;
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
                            // 重新查询，拿到最新的元信息（含归档标记）。
                            writer.send(Message::Text(
                                ClientMessage::SessionList.to_json().into()
                            )).await.map_err(|error| error.to_string())?;
                            continue;
                        }
                        if line == "/archive" {
                            print_sessions(&known_sessions.iter()
                                .filter(|item| item.archived).cloned().collect::<Vec<_>>());
                            continue;
                        }
                        if let Some(id) = line.strip_prefix("/use ") {
                            let id = id.trim();
                            if known_sessions.iter().any(|item| item.session_id == id) {
                                current_session = Some(id.to_owned());
                                eprintln!("当前会话: {id}");
                            } else {
                                eprintln!("未知会话: {id}（先用 /sessions 查看）");
                            }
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

/// 解析导入选择。列表编号是当前 /import 结果里的全局序号。
///
/// - `1` / `1,3,5`：按编号选一条或多条（可跨 agent）
/// - `opencode:*`：该 agent 的全部会话（server 重新查，覆盖该 agent 所有目录）
/// - `opencode:1,2`：该 agent 名下的这两条
/// - `*`：所有 agent 的全部会话（Zed 的选择方式）
fn parse_import_selection(
    input: &str,
    listed: &[acp_client::DiscoveredAgentSession],
    agents: &[acp_client::AgentDescriptor],
) -> Result<Vec<acp_client::ImportSelection>, String> {
    use std::collections::BTreeMap;

    let input = input.trim();
    if input.is_empty() {
        return Err("空的导入选择".into());
    }
    if input == "*" {
        return Ok(Vec::new()); // 空 selections = 所有 agent
    }

    let resolve_index = |raw: &str, agent_filter: Option<&str>| -> Result<String, String> {
        let index: usize = raw.trim().parse()
            .map_err(|_| format!("非法序号 `{raw}`"))?;
        listed.get(index.wrapping_sub(1))
            .filter(|item| agent_filter.is_none() || item.agent == agent_filter.unwrap_or_default())
            .map(|item| item.session.id.clone())
            .ok_or_else(|| format!("序号 {index} 不在当前列表中"))
    };

    let mut grouped: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for token in input.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|token| !token.is_empty())
    {
        if token == "*" {
            return Ok(Vec::new());
        }
        if let Some((agent, rest)) = token.split_once(':') {
            if !agents.iter().any(|item| item.name == agent) {
                return Err(format!("未知 agent: {agent}"));
            }
            if rest == "*" {
                grouped.entry(agent.to_owned()).or_default(); // 空 id 列表 = 全部
            } else {
                for raw in rest.split(',') {
                    grouped.entry(agent.to_owned())
                        .or_default()
                        .push(resolve_index(raw, Some(agent))?);
                }
            }
        } else {
            let index = token.parse::<usize>().ok()
                .and_then(|index| index.checked_sub(1))
                .ok_or_else(|| format!("序号 `{token}` 不在当前列表中"))?;
            let item = listed.get(index)
                .ok_or_else(|| format!("序号 `{token}` 不在当前列表中"))?;
            grouped.entry(item.agent.clone())
                .or_default()
                .push(item.session.id.clone());
        }
    }
    Ok(grouped.into_iter()
        .map(|(agent, session_ids)| acp_client::ImportSelection { agent, session_ids })
        .collect())
}

/// 活跃与归档分开显示；归档会话不会被自动选中，要用 /use。
fn print_sessions(sessions: &[acp_client::SessionSummary]) {
    let active: Vec<_> = sessions.iter().filter(|item| !item.archived).collect();
    let archived: Vec<_> = sessions.iter().filter(|item| item.archived).collect();
    if active.is_empty() && archived.is_empty() {
        eprintln!("没有会话。输入 /new 创建，或由其它客户端创建。");
        return;
    }
    if !active.is_empty() {
        eprintln!("活跃会话 ({}):", active.len());
        for item in &active {
            eprintln!("  {} — {} ({}) {}", item.session_id,
                item.title.as_deref().unwrap_or("(无标题)"), item.agent, item.cwd);
        }
    }
    if !archived.is_empty() {
        eprintln!("归档会话 ({}):", archived.len());
        for item in archived.iter().take(20) {
            eprintln!("  {} — {} ({}) {}", item.session_id,
                item.title.as_deref().unwrap_or("(无标题)"), item.agent, item.cwd);
        }
        if archived.len() > 20 {
            eprintln!("  ... 还有 {} 个（/archive 看全部）", archived.len() - 20);
        }
    }
}

fn print_projects(projects: &[crate::protocol::Project], recent: &[String]) {
    if projects.is_empty() {
        eprintln!("还没有项目。输入 /project add <path> 添加（server 所在设备上的绝对路径）。");
        return;
    }
    eprintln!("项目 ({}):", projects.len());
    for project in projects {
        let mark = if recent.first().map(String::as_str) == Some(project.id.as_str()) { " *" } else { "" };
        eprintln!("  {} — {} ({}){}", project.id, project.title, project.path, mark);
    }
}
