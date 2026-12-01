//! `aacode-cli remote`：连 aacode-server 的远端 REPL。
//!
//! 连接、退避与重连由 `aacode_connection` 负责（和桌面端同一份实现），
//! 这里只剩 REPL 逻辑。

use std::io::BufRead;

use aacode_contracts::{
    ClientKind, ClientMessage, HostFrame, HostMessage, Project, ResponseResult,
};
use aacode_connection::{
    ClientConnector, ConnectRequest, ConnectionCatalog, ConnectionManager, ConnectionProfiles,
    ConnectionState, Credentials, Event as RemoteEvent, RetryPolicy, local_client,
};
use aacode_storage::FileStorage;

/// stdin 的一行，或 EOF（管道结束）。EOF 不代表退出——agent 可能还在慢慢回。
enum RemoteInput {
    Line(String),
    Eof,
}

pub async fn run(host: &str, code: &str) -> Result<(), String> {
    // 目录与凭据和桌面端共用一份数据根：CLI 只是同一台机器上的另一个入口。
    let store = FileStorage::new(aacode_util::home());
    let catalog = match ConnectionCatalog::load(store.clone()).await {
        Ok(catalog) => catalog,
        Err(error) => {
            eprintln!("warning: {error}；按空目录启动");
            ConnectionCatalog::empty(store.clone())
        }
    };
    let profiles = match ConnectionProfiles::load(store.clone()).await {
        Ok(profiles) => profiles,
        Err(error) => {
            eprintln!("warning: {error}；按空配置启动（需要重新配对）");
            ConnectionProfiles::empty(store.clone())
        }
    };
    let credentials = match Credentials::load(store.clone()).await {
        Ok(credentials) => credentials,
        Err(error) => {
            eprintln!("warning: {error}；需要重新配对");
            Credentials::empty(store)
        }
    };
    let started = ConnectionManager::start(
        ClientConnector,
        ConnectRequest::pairing(host, code)
            .identifying(local_client(ClientKind::Cli, env!("CARGO_PKG_VERSION"))),
        catalog,
        profiles,
        credentials,
        RetryPolicy::default(),
    );
    let handle = started.handle.clone();
    let mut events = started.events;
    let mut manager = Box::pin(started.manager.run());

    // 发命令走 manager 的句柄：连接没就绪时排队，断开时由 manager 重连。
    let send = |message: ClientMessage| handle.send(message);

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

    let mut my_client_id: Option<String> = None;
    // 只有 /new、/fork 发起的 ThreadCreated 才切换当前会话；导入是纯登记。
    let mut select_next_created = false;
    // `/new` 交互流程：先选项目，再选 agent。
    let mut awaiting_project = false;
    let mut awaiting_new_agent = false;
    let mut pending_project: Option<String> = None;
    let mut stdin_open = true;
    let mut current_thread: Option<String> = None;
    let mut config_options: std::collections::HashMap<String, Vec<acp_types::ConfigOption>> =
        std::collections::HashMap::new();
    let mut known_threads: Vec<acp_types::ThreadSummary> = Vec::new();
    let mut agents: Vec<acp_types::AgentDescriptor> = Vec::new();
    let mut projects: Vec<Project> = Vec::new();
    let mut recent_projects: Vec<String> = Vec::new();
    let mut agent_sessions: Vec<acp_types::DiscoveredAgentSession> = Vec::new();
    let mut importing = false;
    let mut pending_prompts: Vec<String> = Vec::new();
    loop {
        tokio::select! {
            _ = manager.as_mut() => {
                // manager 退出（不可重试失败）：把排队的事件读完，给出退出原因。
                while let Ok(event) = events.try_recv() {
                    match event {
                        RemoteEvent::Failed { reason } => return Err(format!("连接失败: {reason}")),
                        RemoteEvent::Warning(message) => eprintln!("warning: {message}"),
                        _ => {}
                    }
                }
                return Err("连接已停止".to_owned());
            }
            event = events.recv() => {
                let Some(event) = event else { break };
                let message = match event {
                    RemoteEvent::Host(frame) => match frame {
                        HostFrame::Event { event, .. } => event,
                        HostFrame::Response { result: ResponseResult::Ok { message }, .. } => message,
                        // 修改类请求只回 Ack：结果靠事件广播体现，没有要打印的内容。
                        HostFrame::Response { result: ResponseResult::Ack, .. } => continue,
                        HostFrame::Response { result: ResponseResult::Error { message }, .. } => {
                            eprintln!("error: {message}");
                            continue;
                        }
                    },
                    RemoteEvent::StateChanged(ConnectionState::Ready { descriptor, client_id }) => {
                        eprintln!("连接成功：{} ({})", descriptor.label, descriptor.server_id);
                        eprintln!("(/agents 列 agent，/sessions 列会话，/new 新建，/import 导入，/exit 退出)");
                        my_client_id = Some(client_id);
                        // 每次连成都先拉一轮基础列表（重连后也重新对齐）。
                        for message in [
                            ClientMessage::AgentList,
                            ClientMessage::ProjectList { after_sequence: None },
                            ClientMessage::ThreadList,
                        ] {
                            send(message)?;
                        }
                        continue;
                    }
                    RemoteEvent::StateChanged(ConnectionState::Reconnecting { attempt, reason }) => {
                        eprintln!("{reason}（第 {attempt} 次重试）");
                        continue;
                    }
                    RemoteEvent::StateChanged(_) => continue,
                    RemoteEvent::Failed { reason } => return Err(format!("连接失败: {reason}")),
                    RemoteEvent::Warning(message) => {
                        eprintln!("warning: {message}");
                        continue;
                    }
                };
                match message {
                    // 握手（Auth/AuthResult）已经由 aacode_transport 消费，这里不会收到。
                    HostMessage::AuthResult { .. } => {}
                    // 客户端管理只在 `aacode-cli clients` 里用。
                    HostMessage::ClientsListed { .. } => {}
                    HostMessage::ThreadListed { threads } => {
                        known_threads = threads;
                        print_threads(&known_threads);
                        // 不自动选中归档会话；没有活跃会话时就不设当前会话。
                        if current_thread.is_none() {
                            current_thread = known_threads.iter()
                                .find(|session| !session.archived)
                                .map(|session| session.thread_id.clone());
                        }
                        if let Some(id) = &current_thread {
                            eprintln!("当前: {id}");
                            // 协议 v3：线程条目只推给打开过它的连接，所以要先订阅。
                            send(ClientMessage::ThreadOpen { thread_id: id.clone() })?;
                        }
                    }
                    HostMessage::ThreadCreated { thread_id, origin, summary } => {
                        let _ = thread_id;
                        eprintln!("已创建会话 {} ({} / {}){}",
                            summary.thread_id, summary.agent, summary.cwd,
                            if summary.archived { " [归档]" } else { "" });
                        if !known_threads.iter().any(|item| item.thread_id == summary.thread_id) {
                            known_threads.push(summary.clone());
                        }
                        let mine = origin.is_some() && origin == my_client_id;
                        if mine && select_next_created {
                            select_next_created = false;
                            current_thread = Some(thread_id.clone());
                            // 新会话同样要先订阅才收得到条目。
                            send(ClientMessage::ThreadOpen { thread_id: thread_id.clone() })?;
                            for prompt in pending_prompts.drain(..) {
                                send(ClientMessage::Prompt {
                                    thread_id: thread_id.clone(),
                                    text: prompt,
                                    steer: true,
                                })?;
                            }
                        }
                    }
                    HostMessage::Entry { entry, .. } => println!("{}", render_entry(entry)),
                    // `ThreadOpen` 的应答是订阅时的快照；CLI 只打印实时条目，忽略它。
                    HostMessage::ThreadEntries { .. } => {}
                    HostMessage::PermissionRequest { thread_id, prompt } => {
                        // 远端最小版没有交互 UI：允许 Allow* 选项，否则取消。
                        // 必须明确回答，否则 agent 会一直等决策。
                        let option_id = prompt.options.iter()
                            .find(|option| option.kind.starts_with("Allow"))
                            .map(|option| option.id.clone());
                        eprintln!("权限请求: {} -> {}", prompt.title,
                            option_id.as_deref().unwrap_or("取消"));
                        send(ClientMessage::PermissionDecision {
                            thread_id,
                            decision: acp_types::PermissionDecision { option_id },
                        })?;
                    }
                    HostMessage::ElicitationRequest { thread_id, prompt } => {
                        eprintln!("信息请求: {:?} -> 拒绝", prompt.mode);
                        send(ClientMessage::ElicitationDecision {
                            thread_id,
                            decision: acp_types::ElicitationDecision::Decline,
                        })?;
                    }
                    HostMessage::TurnEnd { stop_reason, .. } => {
                        eprintln!("[结束: {}]", stop_reason.unwrap_or_else(|| "?".into()))
                    }
                    HostMessage::Projects { projects: listed, recent, sequence: _ } => {
                        projects = listed;
                        recent_projects = recent;
                        print_projects(&projects, &recent_projects);
                    }
                    HostMessage::ThreadConfigOptions { thread_id, options } => {
                        config_options.insert(thread_id.clone(), options);
                        let models: Vec<_> = config_options[&thread_id].iter()
                            .filter(|option| option.category == "model")
                            .collect();
                        for option in &models {
                            if let acp_types::ConfigOptionKind::Select { current_value, options } = &option.kind {
                                eprintln!("会话 {thread_id} 模型 {} 当前 {:?}: {}",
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
                    HostMessage::ThreadsImported { threads } => {
                        eprintln!("已导入 {} 个会话:", threads.len());
                        for item in &threads {
                            eprintln!("  {} / {} -> {} ({})", item.agent,
                                item.title.as_deref().unwrap_or("(无标题)"),
                                item.thread_id, item.cwd);
                        }
                    }
                    HostMessage::ProjectRemoved { project_id, origin: _, sequence: _ } => {
                        eprintln!("项目已删除: {project_id}");
                    }
                    HostMessage::CapabilitiesResult { agent, capabilities } => {
                        let yes = |v: bool| if v { "是" } else { "否" };
                        eprintln!(
                            "{agent} 能力: protocol={} load={} list={} resume={} close={} delete={} fork={} models={}",
                            capabilities.capabilities.protocol,
                            yes(capabilities.capabilities.load),
                            yes(capabilities.capabilities.list),
                            yes(capabilities.capabilities.resume),
                            yes(capabilities.capabilities.close),
                            yes(capabilities.capabilities.delete),
                            yes(capabilities.capabilities.fork),
                            capabilities.models.len(),
                        );
                    }
                    HostMessage::ThreadEnded { thread_id, reason } => {
                        eprintln!("会话 {thread_id} 已结束: {}", reason.unwrap_or_else(|| "正常".into()));
                        known_threads.retain(|item| item.thread_id != thread_id);
                        if current_thread.as_deref() == Some(thread_id.as_str()) {
                            current_thread = None;
                        }
                    }
                    HostMessage::SubagentUpdate {
                        parent_thread_id, child_thread_id, title, state
                    } => {
                        eprintln!("[subagent {parent_thread_id} -> {child_thread_id}] {}: {}",
                            title.unwrap_or_else(|| "?".into()),
                            state.unwrap_or_else(|| "?".into()));
                    }
                    HostMessage::WorktreeCreated { project, .. } => {
                        eprintln!("worktree 已创建：{} ({})", project.title, project.path);
                        send(ClientMessage::ProjectList { after_sequence: None })?;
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
                        if line == "/exit" { break; }
                        if line == "/agents" {
                            send(ClientMessage::AgentList)?;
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
                                    send(ClientMessage::ThreadNew { agent, project_id, model: None })?;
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
                            // 一次性传：`/new <agent> <project_id> [model]`
                            let rest = rest.trim();
                            let mut parts = rest.split_whitespace();
                            let (agent, project_id, model) = match (parts.next(), parts.next()) {
                                (Some(agent), Some(id)) => (agent, id, parts.next().map(str::to_owned)),
                                _ => {
                                    eprintln!("用法: /new <agent> <project_id> [model]；或直接 /new 交互选择");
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
                                    send(ClientMessage::ThreadNew {
                                        agent,
                                        project_id: project_id.to_owned(),
                                        model,
                                    })?;
                                }
                                Err(error) => eprintln!("{error}"),
                            }
                            continue;
                        }
                        if let Some(value) = line.strip_prefix("/model ") {
                            if let (Some(thread_id), Some(option)) = (
                                &current_thread,
                                config_options.get(current_thread.as_deref().unwrap_or(""))
                                    .and_then(|options| options.iter()
                                        .find(|option| option.category == "model")),
                            ) {
                                send(ClientMessage::ConfigOptionSelect {
                                    thread_id: thread_id.clone(),
                                    config_id: option.config_id.clone(),
                                    value: acp_types::ConfigOptionValueChoice::Id {
                                        value: value.trim().to_owned(),
                                    },
                                })?;
                            } else {
                                eprintln!("当前会话没有模型选项");
                            }
                            continue;
                        }
                        if let Some(rest) = line.strip_prefix("/agent add ") {
                            let parts: Vec<String> = rest.split_whitespace()
                                .map(str::to_owned).collect();
                            if let Some((command, args)) = parts.split_first() {
                                send(ClientMessage::AgentAdd {
                                    command: command.clone(),
                                    args: args.to_vec(),
                                    name: None,
                                })?;
                            }
                            continue;
                        }
                        if line == "/projects" {
                            send(ClientMessage::ProjectList { after_sequence: None })?;
                            continue;
                        }
                        if let Some(path) = line.strip_prefix("/project add ") {
                            send(ClientMessage::ProjectAdd {
                                path: path.trim().to_owned(),
                                title: None,
                            })?;
                            continue;
                        }
                        if let Some(rest) = line.strip_prefix("/project rename ") {
                            let mut parts = rest.splitn(2, char::is_whitespace);
                            let id = parts.next().unwrap_or("").trim().to_owned();
                            let title = parts.next().unwrap_or("").trim().to_owned();
                            if !id.is_empty() && !title.is_empty() {
                                send(ClientMessage::ProjectUpdate { id, title })?;
                            }
                            continue;
                        }
                        if let Some(id) = line.strip_prefix("/project remove ") {
                            send(ClientMessage::ProjectRemove { id: id.trim().to_owned() })?;
                            continue;
                        }
                        if let Some(path) = line.strip_prefix("/project browse ") {
                            send(ClientMessage::ProjectBrowse { path: path.trim().to_owned() })?;
                            continue;
                        }
                        if importing {
                            importing = false;
                            match parse_import_selection(&line, &agent_sessions, &agents) {
                                Ok(selections) => {
                                    send(ClientMessage::ThreadImport { selections })?;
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
                            send(ClientMessage::AgentListSessions { agents: selected })?;
                            continue;
                        }
                        if line == "/help" {
                            eprintln!("{}", concat!(
                                "/agents 列 agent；/import [agent1,agent2] 查会话；选择: 1,3 多条 / agent:* 全部 / * 全部 agent；",
                                "/model <value> 切换模型；/agent add <command> [args...]；/projects /project add <path> /project rename <id> <title> /project remove <id> /project browse <path>；/new 交互选项目→agent 或 /new <agent> <project_id> [model]；/capabilities [agent]；/fork <agent> <parent_id>；",
                                "/sessions /archive /use <id> /close /exit"
                            ));
                            continue;
                        }
                        if line == "/capabilities" || line.starts_with("/capabilities ") {
                            let requested = line.strip_prefix("/capabilities ").map(str::trim);
                            match pick_agent(&agents, requested) {
                                Ok(agent) => {
                                    send(ClientMessage::Capabilities { agent })?;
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
                                    send(ClientMessage::ThreadFork {
                                        agent,
                                        parent_thread_id: parent,
                                    })?;
                                }
                                Err(error) => eprintln!("{error}"),
                            }
                            continue;
                        }
                        if line == "/close" {
                            if let Some(id) = current_thread.clone() {
                                send(ClientMessage::ThreadClose { thread_id: id })?;
                            }
                            continue;
                        }
                        if line == "/sessions" {
                            // 重新查询，拿到最新的元信息（含归档标记）。
                            send(ClientMessage::ThreadList)?;
                            continue;
                        }
                        if line == "/archive" {
                            print_threads(&known_threads.iter()
                                .filter(|item| item.archived).cloned().collect::<Vec<_>>());
                            continue;
                        }
                        if let Some(id) = line.strip_prefix("/use ") {
                            let id = id.trim();
                            if known_threads.iter().any(|item| item.thread_id == id) {
                                current_thread = Some(id.to_owned());
                                eprintln!("当前会话: {id}");
                                // 切会话 = 换订阅，否则收不到这个线程的条目。
                                send(ClientMessage::ThreadOpen { thread_id: id.to_owned() })?;
                            } else {
                                eprintln!("未知会话: {id}（先用 /sessions 查看）");
                            }
                            continue;
                        }
                        if line.is_empty() { continue; }
                        let Some(thread_id) = current_thread.clone() else {
                            eprintln!("没有会话：输入 /new 创建后再发消息。消息未发送：{line}");
                            continue;
                        };
                        send(ClientMessage::Prompt { thread_id, text: line, steer: true })?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn render_entry(entry: acp_types::ThreadEntry) -> String {
    match entry {
        acp_types::ThreadEntry::UserText(text) => format!("you> {text}"),
        acp_types::ThreadEntry::Assistant { text, .. } => format!("agent> {text}"),
        acp_types::ThreadEntry::ToolCall { id, title, status } => {
            format!("tool[{status:?}] {}", if title.is_empty() { id } else { title })
        }
        other => format!("{other:?}"),
    }
}

/// 没指定 agent 时用第一个；agent 列表还没到就明确报错，不猜。
fn pick_agent(agents: &[acp_types::AgentDescriptor], requested: Option<&str>) -> Result<String, String> {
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
    listed: &[acp_types::DiscoveredAgentSession],
    agents: &[acp_types::AgentDescriptor],
) -> Result<Vec<acp_types::ImportSelection>, String> {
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
        .map(|(agent, session_ids)| acp_types::ImportSelection { agent, session_ids })
        .collect())
}

/// 活跃与归档分开显示；归档会话不会被自动选中，要用 /use。
fn print_threads(sessions: &[acp_types::ThreadSummary]) {
    let active: Vec<_> = sessions.iter().filter(|item| !item.archived).collect();
    let archived: Vec<_> = sessions.iter().filter(|item| item.archived).collect();
    if active.is_empty() && archived.is_empty() {
        eprintln!("没有会话。输入 /new 创建，或由其它客户端创建。");
        return;
    }
    if !active.is_empty() {
        eprintln!("活跃会话 ({}):", active.len());
        for item in &active {
            eprintln!("  {} — {} ({}) {}", item.thread_id,
                item.title.as_deref().unwrap_or("(无标题)"), item.agent, item.cwd);
        }
    }
    if !archived.is_empty() {
        eprintln!("归档会话 ({}):", archived.len());
        for item in archived.iter().take(20) {
            eprintln!("  {} — {} ({}) {}", item.thread_id,
                item.title.as_deref().unwrap_or("(无标题)"), item.agent, item.cwd);
        }
        if archived.len() > 20 {
            eprintln!("  ... 还有 {} 个（/archive 看全部）", archived.len() - 20);
        }
    }
}

fn print_projects(projects: &[Project], recent: &[String]) {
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
