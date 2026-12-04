//! `aacode-cli remote`：连 aacode-server 的远端 REPL。
//!
//! 连接、退避与重连由 `aacode_connection` 负责（和桌面端同一份实现），
//! 协议状态由 `aacode_client_state` 的投影负责（壳 / 线程游标 / agent 列表），
//! 这里只剩 REPL 逻辑与渲染。

use std::collections::HashMap;
use std::io::BufRead;

use acp_types::{
    AgentProvider, ConfigOption, ConfigOptionChoice, ConfigOptionKind, ConfigOptionValueChoice,
    DiscoveredAgentSession, ElicitationDecision, ImportSelection, PermissionDecision, ThreadEntry,
};
use aacode_client_state::{ClientState, EnvironmentCacheStore, Outcome, StorageCacheStore, Subscription};
use aacode_connection::{
    ClientConnector, ConnectRequest, ConnectionCatalog, ConnectionManager, ConnectionProfiles,
    ConnectionState, Credentials, Event as RemoteEvent, RetryPolicy, local_client,
    diagnosis::text_for_failure,
};
use aacode_contracts::{
    AgentAddRequest, AgentListSessionsRequest, CapabilitiesRequest, ClientKind, ClientMethod,
    ConfigOptionSetRequest, ElicitationDecideRequest, ModelSelection, PermissionDecideRequest,
    Project, ProjectAddRequest, ProjectBrowseRequest, ProjectRemoveRequest, ProjectUpdateRequest,
    PromptRequest, ResponseError, ResponseResult, ResponseValue, ServerFrame, StreamScope,
    ThreadCloseRequest, ThreadEvent, ThreadForkRequest, ThreadImportRequest, ThreadNewRequest,
    ThreadShell,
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
    // 环境缓存和桌面端共用一份数据根：CLI 先水合 / 断线后写回，切到桌面端时列表已经在了。
    let cache = StorageCacheStore::new(FileStorage::new(aacode_util::home()));
    let handle = started.handle.clone();
    let mut events = started.events;
    let mut manager = Box::pin(started.manager.run());

    // 发命令走 manager 的句柄：连接没就绪时排队，断开时由 manager 重连。
    let send = |message: ClientMethod| handle.send(message);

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

    // `/new` 交互流程：先选项目，再选 agent。
    let mut awaiting_project = false;
    let mut awaiting_new_agent = false;
    let mut pending_project: Option<String> = None;
    let mut stdin_open = true;
    let mut current_thread: Option<String> = None;
    // 协议状态（壳 / 线程游标 / agent 列表）全在投影里，这里只留 REPL 自己的东西。
    let mut state = ClientState::new();
    // 握手拿到的环境身份：环境缓存按它分环境（连上前不知道连的是哪台）。
    let mut environment_id: Option<String> = None;
    let mut config_options: HashMap<String, Vec<ConfigOption>> = HashMap::new();
    let mut agent_sessions: Vec<DiscoveredAgentSession> = Vec::new();
    let mut importing = false;
    loop {
        tokio::select! {
            _ = manager.as_mut() => {
                // manager 退出（不可重试失败）：把排队的事件读完，给出退出原因。
                while let Ok(event) = events.try_recv() {
                    match event {
                        RemoteEvent::Failed { failure, .. } => {
                        return Err(text_for_failure("server", failure, aacode_contracts::ConnectionVia::Direct));
                    }
                        RemoteEvent::Warning(message) => eprintln!("warning: {message}"),
                        _ => {}
                    }
                }
                return Err("连接已停止".to_owned());
            }
            event = events.recv() => {
                let Some(event) = event else { break };
                match event {
                    RemoteEvent::Host(ServerFrame::Response { result, .. }) => match result {
                        // 修改类方法只回 Ack：结果靠流里的增量体现。
                        ResponseResult::Ack => {}
                        ResponseResult::Error(error) => eprintln!("error: {error}"),
                        ResponseResult::Ok { value } => match value {
                            // 握手（Auth）已经由 aacode_transport 消费；客户端管理在 `aacode-cli clients`。
                            ResponseValue::Auth(_) | ResponseValue::Clients(_) => {}
                            ResponseValue::Agents(agents) => {
                                // `/agents` 是显式查询：应答只是拷贝，不写状态（配置流才是权威），
                                // 直接把这一份打印出来；有变化时投影会再触发一次打印。
                                print_agents(&agents);
                            }
                            ResponseValue::Threads(threads) => {
                                state.set_threads(threads);
                                print_threads(state.shell().threads().collect());
                                ensure_current_thread(&state, &mut current_thread, &send)?;
                            }
                            ResponseValue::Projects(projects) => {
                                state.set_projects(projects);
                                print_projects(state.shell().projects());
                            }
                            ResponseValue::ProjectEntries(browse) => {
                                for entry in &browse.entries {
                                    eprintln!("  [{}] {}", entry.kind, entry.path);
                                }
                                if browse.truncated {
                                    eprintln!("  ... 结果已截断");
                                }
                            }
                            ResponseValue::ThreadCreated(created) => {
                                // v4 只把新建/分叉的应答发给发起方，所以收到它就一定是自己发起的。
                                let thread = &created.thread;
                                eprintln!("已创建会话 {} ({} / {}){}",
                                    thread.thread_id, thread.agent_id, thread.cwd,
                                    if thread.archived { " [归档]" } else { "" });
                                // 线程表由壳流的 `thread.updated` 补齐，这里只管切过去。
                                let thread_id = created.thread_id;
                                current_thread = Some(thread_id.clone());
                                eprintln!("当前: {thread_id}");
                                send(state.thread_subscription(&thread_id).to_method())?;
                            }
                            ResponseValue::Imported(threads) => {
                                eprintln!("已导入 {} 个会话:", threads.len());
                                for item in &threads {
                                    eprintln!("  {} / {} -> {} ({})", item.agent,
                                        item.title.as_deref().unwrap_or("(无标题)"),
                                        item.thread_id, item.cwd);
                                }
                            }
                            ResponseValue::Capabilities(found) => {
                                let agent = &found.agent;
                                let acp_probe_result = &found.capabilities;
                                let yes = |value: bool| if value { "是" } else { "否" };
                                let init = &acp_probe_result.initialize_response;
                                let sessions = init.capabilities().session();
                                eprintln!(
                                    "{agent} 能力: protocol={} load={} list={} resume={} close={} delete={} fork={} models={}",
                                    init.protocol_version().as_u16(),
                                    yes(sessions.load()),
                                    yes(sessions.list()),
                                    yes(sessions.resume()),
                                    yes(sessions.close()),
                                    yes(sessions.delete()),
                                    yes(sessions.fork()),
                                    acp_probe_result.models.options.len(),
                                );
                            }
                            ResponseValue::AgentSessions(sessions) => {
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
                            ResponseValue::WorktreeCreated(created) => {
                                let project = &created.project;
                                eprintln!("worktree 已创建：{} ({})", project.title, project.path);
                                // 项目表由壳流的 `project.updated` 更新，不用再拉一次列表。
                            }
                            // TODO(0009): CLI 暂不发起改名；收到也只忽略（标题由壳流更新）。
                            ResponseValue::ThreadTitleChanged(_) => {}
                            // CLI 暂不发起 settings 查询；收到只忽略。
                            ResponseValue::Settings(_) => {}
                        },
                    },
                    // 流项整条交给投影：顺序、快照 / 增量、缺口重订阅都在那一份里。
                    RemoteEvent::Host(ServerFrame::Stream { item, .. }) => {
                        let Some(outcome) = state.apply(item) else { continue };
                        // 壳的每一处变化都写回缓存（内容去重在存储层）。
                        let persist = matches!(
                            &outcome,
                            Outcome::ShellSnapshot
                                | Outcome::ShellProjectUpdated(_)
                                | Outcome::ShellProjectRemoved(_)
                                | Outcome::ShellThreadUpdated(_)
                                | Outcome::ShellThreadRemoved(_)
                                | Outcome::ShellSynchronized
                        );
                        match outcome {
                            Outcome::Subscribe(subscription) => send(subscription.to_method())?,
                            Outcome::ShellSnapshot => {
                                print_projects(state.shell().projects());
                                print_threads(state.shell().threads().collect());
                            }
                            Outcome::ShellProjectUpdated(project) => eprintln!(
                                "项目 {} — {} ({})",
                                project.id, project.title, project.path
                            ),
                            Outcome::ShellProjectRemoved(project_id) => {
                                eprintln!("项目已删除: {project_id}")
                            }
                            Outcome::ShellThreadUpdated(_) => {}
                            Outcome::ShellThreadRemoved(thread_id) => {
                                eprintln!("会话已关闭: {thread_id}");
                                // 别的客户端关掉当前会话时，别继续往死会话发消息。
                                if current_thread.as_deref() == Some(thread_id.as_str()) {
                                    current_thread = None;
                                }
                                config_options.remove(&thread_id);
                            }
                            // 已追平：此时线程列表是完整的，可以确定当前会话并订阅它。
                            Outcome::ShellSynchronized => {
                                ensure_current_thread(&state, &mut current_thread, &send)?;
                            }
                            Outcome::ThreadSnapshot { thread_id, snapshot } => {
                                // CLI 是实时日志台：只提示已有多少历史，不重刷整段对话。
                                if current_thread.as_deref() == Some(thread_id.as_str()) {
                                    eprintln!(
                                        "-- 会话 {thread_id}：已同步 {} 条历史 --",
                                        snapshot.entries.len()
                                    );
                                }
                            }
                            Outcome::ThreadEvent { thread_id, event } => {
                                let current = current_thread.as_deref() == Some(thread_id.as_str());
                                if apply_thread_event(
                                    &thread_id,
                                    current,
                                    event,
                                    &mut config_options,
                                    &send,
                                )? {
                                    // 会话已结束：游标作废，当前会话让给别的分支
                                    // （壳流随后会发 `thread.removed`）。
                                    state.forget_thread(&thread_id);
                                    if current_thread.as_deref() == Some(thread_id.as_str()) {
                                        current_thread = None;
                                    }
                                }
                            }
                            // server 配置流：整份覆盖，内容没变时投影不会通知。
                            Outcome::ServerConfigChanged { providers, .. } => {
                                if providers {
                                    print_agents(state.server_config().providers());
                                }
                                if let Some(environment_id) = &environment_id {
                                    if let Err(error) = cache
                                        .save_server_config(
                                            environment_id,
                                            &state.server_config().snapshot(),
                                        )
                                        .await
                                    {
                                        eprintln!("warning: 写入缓存配置失败: {error}");
                                    }
                                }
                            }
                        }
                        if persist {
                            if let Some(environment_id) = &environment_id {
                                if let Err(error) = cache
                                    .save_shell(environment_id, &state.shell().snapshot())
                                    .await
                                {
                                    eprintln!("warning: 写入缓存壳失败: {error}");
                                }
                            }
                        }
                    }
                    RemoteEvent::StateChanged(ConnectionState::Ready { descriptor, .. }) => {
                        eprintln!(
                            "连接成功：{} ({})",
                            descriptor.environment.label, descriptor.environment.environment_id
                        );
                        eprintln!("(/agents 列 agent，/sessions 列会话，/new 新建，/import 导入，/exit 退出)");
                        // 先水合本地缓存：订阅带上缓存游标，server 只补增量（追不上会回快照）。
                        // 重连时壳已经是 live，不必再读一遍。
                        if !state.shell().is_loaded() {
                            match cache.load_shell(&descriptor.environment.environment_id).await {
                                Ok(Some(snapshot)) => {
                                    state.restore_shell(snapshot);
                                    eprintln!(
                                        "本地缓存：{} 个项目 / {} 个会话（等待 server 追平）",
                                        state.shell().projects().len(),
                                        state.shell().threads().count()
                                    );
                                }
                                Ok(None) => {}
                                Err(error) => eprintln!("warning: 读取缓存壳失败: {error}"),
                            }
                            match cache.load_server_config(&descriptor.environment.environment_id).await {
                                Ok(Some(config)) => state.restore_server_config(config),
                                Ok(None) => {}
                                Err(error) => eprintln!("warning: 读取缓存配置失败: {error}"),
                            }
                        }
                        environment_id = Some(descriptor.environment.environment_id.clone());
                        // 连上先订阅壳：带本地游标，断线期间漏的增量由 server 重放。
                        send(state.shell_subscription().to_method())?;
                        // agent provider 列表是 server 配置，另一条流：首项是整份 Snapshot。
                        send(Subscription::ServerConfig.to_method())?;
                    }
                    RemoteEvent::StateChanged(ConnectionState::Reconnecting { attempt, reason }) => {
                        eprintln!("{reason}（第 {attempt} 次重试）");
                    }
                    // 流终态：正常结束（线程被删 / 被新订阅替换）不打扰；慢订阅只结束了
                    // 这一条流，按本地游标重新订阅接上；其余失败按错误打印。
                    RemoteEvent::Host(ServerFrame::StreamEnd { scope, error, .. }) => match error {
                        Some(ResponseError::StreamBufferFull { .. }) => {
                            let subscription = match scope {
                                StreamScope::Shell => state.shell_subscription(),
                                StreamScope::Thread { thread_id } => {
                                    state.thread_subscription(&thread_id)
                                }
                                StreamScope::ServerConfig => Subscription::ServerConfig,
                            };
                            send(subscription.to_method())?;
                        }
                        Some(error) => eprintln!("error: {error}"),
                        None => {}
                    },
                    // 心跳应答：存活检测在传输层，CLI 不需要知道。
                    RemoteEvent::Host(ServerFrame::Pong) => {}
                    RemoteEvent::StateChanged(_) => {}
                    RemoteEvent::Failed { failure, .. } => {
                        return Err(text_for_failure("server", failure, aacode_contracts::ConnectionVia::Direct));
                    }
                    RemoteEvent::Warning(message) => eprintln!("warning: {message}"),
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
                            send(ClientMethod::AgentList)?;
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
                                let project = state.shell().projects().iter()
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
                                print_agents(state.server_config().providers());
                                eprintln!("输入 agent 名（/cancel 取消）：");
                                awaiting_new_agent = true;
                                continue;
                            }
                            awaiting_new_agent = false;
                            let project_id = pending_project.take().unwrap_or_default();
                            match pick_agent(state.server_config().providers(), Some(requested)) {
                                Ok(agent) => {
                                    send(ClientMethod::ThreadNew(ThreadNewRequest {
                                        agent,
                                        project_id,
                                        model_selection: None,
                                    }))?;
                                }
                                Err(error) => eprintln!("{error}"),
                            }
                            continue;
                        }
                        if line == "/new" {
                            if state.shell().projects().is_empty() {
                                eprintln!("还没有项目：先 /project add <path> 添加");
                                continue;
                            }
                            print_projects(state.shell().projects());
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
                            if !state.shell().projects().iter().any(|item| item.id == project_id) {
                                eprintln!("未知项目: {project_id}（先用 /projects 查看）");
                                continue;
                            }
                            match pick_agent(state.server_config().providers(), Some(agent)) {
                                Ok(agent) => {
                                    send(ClientMethod::ThreadNew(ThreadNewRequest {
                                        project_id: project_id.to_owned(),
                                        model_selection: model
                                            .map(|model| ModelSelection::new(agent.clone(), model)),
                                        agent,
                                    }))?;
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
                                send(ClientMethod::ConfigOptionSet(ConfigOptionSetRequest {
                                    thread_id: thread_id.clone(),
                                    choice: ConfigOptionChoice {
                                        config_id: option.config_id.clone(),
                                        value: ConfigOptionValueChoice::Id {
                                            value: value.trim().to_owned(),
                                        },
                                    },
                                }))?;
                            } else {
                                eprintln!("当前会话没有模型选项");
                            }
                            continue;
                        }
                        if let Some(rest) = line.strip_prefix("/agent add ") {
                            let parts: Vec<String> = rest.split_whitespace()
                                .map(str::to_owned).collect();
                            // /agent add <agent_id> [command args...]：
                            // 不给 command = 按 registry 里的该 agent 解析分发。
                            if let Some((agent_id, command_parts)) = parts.split_first() {
                                let (command, args) = command_parts
                                    .split_first()
                                    .map(|(command, args)| (command.clone(), args.to_vec()))
                                    .unwrap_or_default();
                                send(ClientMethod::AgentAdd(AgentAddRequest {
                                    agent_id: agent_id.clone(),
                                    command,
                                    args,
                                }))?;
                            }
                            continue;
                        }
                        if line == "/projects" {
                            send(ClientMethod::ProjectList)?;
                            continue;
                        }
                        if let Some(path) = line.strip_prefix("/project add ") {
                            send(ClientMethod::ProjectAdd(ProjectAddRequest {
                                path: path.trim().to_owned(),
                                title: None,
                            }))?;
                            continue;
                        }
                        if let Some(rest) = line.strip_prefix("/project rename ") {
                            let mut parts = rest.splitn(2, char::is_whitespace);
                            let id = parts.next().unwrap_or("").trim().to_owned();
                            let title = parts.next().unwrap_or("").trim().to_owned();
                            if !id.is_empty() && !title.is_empty() {
                                send(ClientMethod::ProjectUpdate(ProjectUpdateRequest { id, title }))?;
                            }
                            continue;
                        }
                        if let Some(id) = line.strip_prefix("/project remove ") {
                            send(ClientMethod::ProjectRemove(ProjectRemoveRequest {
                                id: id.trim().to_owned(),
                            }))?;
                            continue;
                        }
                        if let Some(path) = line.strip_prefix("/project browse ") {
                            send(ClientMethod::ProjectBrowse(ProjectBrowseRequest {
                                path: path.trim().to_owned(),
                            }))?;
                            continue;
                        }
                        if importing {
                            importing = false;
                            match parse_import_selection(
                                &line,
                                &agent_sessions,
                                state.server_config().providers(),
                            ) {
                                Ok(selections) => {
                                    send(ClientMethod::ThreadImport(ThreadImportRequest {
                                        selections,
                                    }))?;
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
                            send(ClientMethod::AgentListSessions(AgentListSessionsRequest {
                                agents: selected,
                            }))?;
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
                            match pick_agent(state.server_config().providers(), requested) {
                                Ok(agent) => {
                                    send(ClientMethod::Capabilities(CapabilitiesRequest { agent }))?;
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
                            match pick_agent(state.server_config().providers(), Some(requested)) {
                                Ok(agent) => {
                                    send(ClientMethod::ThreadFork(ThreadForkRequest {
                                        agent,
                                        parent_thread_id: parent,
                                    }))?;
                                }
                                Err(error) => eprintln!("{error}"),
                            }
                            continue;
                        }
                        if line == "/close" {
                            if let Some(id) = current_thread.clone() {
                                send(ClientMethod::ThreadClose(ThreadCloseRequest { thread_id: id }))?;
                            }
                            continue;
                        }
                        if line == "/sessions" {
                            // 重新查询，拿到最新的元信息（含归档标记）。
                            send(ClientMethod::ThreadList)?;
                            continue;
                        }
                        if line == "/archive" {
                            print_threads(state.shell().archived_threads().iter().collect());
                            continue;
                        }
                        if let Some(id) = line.strip_prefix("/use ") {
                            let id = id.trim();
                            if state.shell().thread(id).is_some() {
                                current_thread = Some(id.to_owned());
                                eprintln!("当前会话: {id}");
                                // 切会话 = 换订阅，否则收不到这个线程的条目。
                                send(state.thread_subscription(id).to_method())?;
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
                        send(ClientMethod::Prompt(PromptRequest {
                            thread_id,
                            text: line,
                            steer: true,
                        }))?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// 维护当前会话：没有就选第一个活跃会话；列表里已经没有它了（别处关掉）就清空。
///
/// 壳流刚追平时调用：此时线程列表是权威的，顺手在这个线程的流上订阅——
/// v4 的条目只从线程流来，不订阅就一条也收不到。
fn ensure_current_thread(
    state: &ClientState,
    current: &mut Option<String>,
    send: &impl Fn(ClientMethod) -> Result<(), String>,
) -> Result<(), String> {
    if let Some(id) = current.as_deref()
        && state.shell().thread(id).is_none()
    {
        eprintln!("当前会话已不在列表里: {id}");
        *current = None;
    }
    let picking = current.is_none();
    let Some(thread_id) = current
        .clone()
        .or_else(|| state.shell().active_threads().first().map(|thread| thread.thread_id.clone()))
    else {
        return Ok(());
    };
    if picking {
        eprintln!("当前: {thread_id}");
    }
    send(state.thread_subscription(&thread_id).to_method())?;
    *current = Some(thread_id);
    Ok(())
}

/// 应用一条线程事件。返回 `true` 表示该线程已结束（调用方据此清理当前会话）。
///
/// `render` 只对当前会话为真：切走的线程仍在流动，但内容不该混进当前会话的日志。
fn apply_thread_event(
    thread_id: &str,
    render: bool,
    event: ThreadEvent,
    config_options: &mut HashMap<String, Vec<ConfigOption>>,
    send: &impl Fn(ClientMethod) -> Result<(), String>,
) -> Result<bool, String> {
    match event {
        ThreadEvent::Entries { entries } => {
            if render {
                // server 把一批条目合成一条事件，保持原始顺序逐条渲染。
                for entry in entries {
                    println!("{}", render_entry(entry));
                }
            }
        }
        ThreadEvent::PermissionRequested { prompt } => {
            // 远端最小版没有交互 UI：允许 Allow* 选项，否则取消。
            // 必须明确回答，否则 agent 会一直等决策。
            let option_id = prompt
                .options
                .iter()
                .find(|option| option.kind.starts_with("Allow"))
                .map(|option| option.id.clone());
            eprintln!(
                "权限请求: {} -> {}",
                prompt.title,
                option_id.as_deref().unwrap_or("取消")
            );
            send(ClientMethod::PermissionDecide(PermissionDecideRequest {
                thread_id: thread_id.to_owned(),
                decision: PermissionDecision { option_id },
            }))?;
        }
        ThreadEvent::ElicitationRequested { prompt } => {
            eprintln!("信息请求: {:?} -> 拒绝", prompt.mode);
            send(ClientMethod::ElicitationDecide(ElicitationDecideRequest {
                thread_id: thread_id.to_owned(),
                decision: ElicitationDecision::Decline,
            }))?;
        }
        ThreadEvent::ConfigOptions { options } => {
            // agent 上报的是整体替换，不是增量。
            config_options.insert(thread_id.to_owned(), options);
            let models: Vec<_> = config_options[thread_id]
                .iter()
                .filter(|option| option.category == "model")
                .collect();
            for option in models {
                if let ConfigOptionKind::Select {
                    current_value,
                    options,
                } = &option.kind
                {
                    eprintln!(
                        "会话 {thread_id} 模型 {} 当前 {:?}: {}",
                        option.name,
                        current_value,
                        options
                            .iter()
                            .map(|item| item.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                    // 打印每个模型的完整协议字段，便于核对 agent 下发的
                    // description / _meta（ACP select option 原生字段）。
                    for item in options {
                        eprintln!(
                            "  - value={} name={} description={:?} meta={}",
                            item.value,
                            item.name,
                            item.description,
                            serde_json::to_string(&item.meta).unwrap_or_else(|_| "?".into()),
                        );
                    }
                }
            }
        }
        ThreadEvent::SubagentUpdate {
            child_thread_id,
            title,
            state,
        } => {
            eprintln!(
                "[subagent {thread_id} -> {child_thread_id}] {}: {}",
                title.unwrap_or_else(|| "?".into()),
                state.unwrap_or_else(|| "?".into())
            );
        }
        ThreadEvent::ThreadEnded { reason } => {
            eprintln!(
                "会话 {thread_id} 已结束: {}",
                reason.unwrap_or_else(|| "正常".into())
            );
            return Ok(true);
        }
    }
    Ok(false)
}

fn render_entry(entry: ThreadEntry) -> String {
    match entry {
        ThreadEntry::UserText(text) => format!("you> {text}"),
        ThreadEntry::Assistant { text, .. } => format!("agent> {text}"),
        ThreadEntry::ToolCall { id, title, status } => {
            format!("tool[{status:?}] {}", if title.is_empty() { id } else { title })
        }
        other => format!("{other:?}"),
    }
}

/// 没指定 agent 时用第一个；agent 列表还没到就明确报错，不猜。
fn pick_agent(agents: &[AgentProvider], requested: Option<&str>) -> Result<String, String> {
    if let Some(agent_id) = requested {
        return agents
            .iter()
            .find(|agent| agent.agent_id == agent_id)
            .map(|agent| agent.agent_id.clone())
            .ok_or_else(|| format!("未知 agent: {agent_id}"));
    }
    agents
        .first()
        .map(|agent| agent.agent_id.clone())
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
    listed: &[DiscoveredAgentSession],
    agents: &[AgentProvider],
) -> Result<Vec<ImportSelection>, String> {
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
            if !agents.iter().any(|item| item.agent_id == agent) {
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
        .map(|(agent, session_ids)| ImportSelection { agent, session_ids })
        .collect())
}

/// 活跃与归档分开显示；归档会话不会被自动选中，要用 /use。
fn print_threads(sessions: Vec<&ThreadShell>) {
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
                item.title.as_deref().unwrap_or("(无标题)"), item.agent_id, item.cwd);
        }
    }
    if !archived.is_empty() {
        eprintln!("归档会话 ({}):", archived.len());
        for item in archived.iter().take(20) {
            eprintln!("  {} — {} ({}) {}", item.thread_id,
                item.title.as_deref().unwrap_or("(无标题)"), item.agent_id, item.cwd);
        }
        if archived.len() > 20 {
            eprintln!("  ... 还有 {} 个（/archive 看全部）", archived.len() - 20);
        }
    }
}

/// 与 agent 进程的连接状态（与「活动状态」无关）。

fn print_projects(projects: &[Project]) {
    if projects.is_empty() {
        eprintln!("还没有项目。输入 /project add <path> 添加（server 所在设备上的绝对路径）。");
        return;
    }
    eprintln!("项目 ({}):", projects.len());
    for project in projects {
        eprintln!("  {} — {} ({})", project.id, project.title, project.path);
    }
}

fn print_agents(agents: &[AgentProvider]) {
    eprintln!("可用 agent：");
    for agent in agents {
        let name = agent.label.as_deref().unwrap_or(&agent.agent_id);
        let mut line = format!("  {} ({})", agent.agent_id, name);
        if agent.status != acp_types::AgentStatus::Ready {
            line.push_str(&format!(" — 不可用: {}", agent.status_detail.as_deref().unwrap_or("未知原因")));
        }
        eprintln!("{line}");
    }
}
