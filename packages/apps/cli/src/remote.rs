//! `aacode-cli remote`：连 aacode-server 的远端 REPL。
//!
//! 连接、退避与重连由 `aacode_connection` 负责（和桌面端同一份实现），
//! 这里只剩 REPL 逻辑。
//!
//! 协议 v4：状态只能从两条订阅流来——壳流给项目 / 线程壳 / agent，线程流给条目与
//! 回合事件；一元方法只留应答。游标由本端持有：断线重连后带 `after_sequence`
//! 续传，server 重放不了才回 `snapshot-required`，此时丢掉游标重新拿快照。

use std::collections::HashMap;
use std::io::BufRead;

use acp_types::{
    AgentDescriptor, ConfigOption, ConfigOptionChoice, ConfigOptionKind, ConfigOptionValueChoice,
    DiscoveredAgentSession, ElicitationDecision, ImportSelection, PermissionDecision, ThreadEntry,
};
use aacode_connection::{
    ClientConnector, ConnectRequest, ConnectionCatalog, ConnectionManager, ConnectionProfiles,
    ConnectionState, Credentials, Event as RemoteEvent, RetryPolicy, local_client,
};
use aacode_contracts::{
    AgentsSnapshot, ClientKind, ClientMethod, Project, ResponseResult, ResponseValue, ServerConfigItem,
    ServerFrame, ShellSnapshot, ShellStreamItem, StreamItem, ThreadEvent, ThreadShell,
    ThreadStreamItem,
};
use aacode_storage::FileStorage;

/// stdin 的一行，或 EOF（管道结束）。EOF 不代表退出——agent 可能还在慢慢回。
enum RemoteInput {
    Line(String),
    Eof,
}

/// 一条流（壳一条、每个线程各一条）的序号推进结论。
enum Step {
    /// 序号连续，可以应用。
    Apply,
    /// 重复（`sequence <= last`）或重放期间的越序项：丢弃。
    Drop,
    /// 缺口（`sequence > last + 1`）：调用方应带游标重订阅。
    Gap,
}

/// 订阅流的游标。
///
/// v4 的顺序保证是「快照 → 重放 → 实时」，所以只接受 `last + 1`：重复项直接丢弃
/// （同一线程被订阅了两次、或重放与实时重叠时会出现），缺口则重订阅让 server
/// 从 `last` 之后补齐。
#[derive(Debug, Default)]
struct Cursor {
    last: Option<u64>,
    /// 已因缺口重订阅：等重放期间的非连续项都丢掉，免得越序应用。
    awaiting_replay: bool,
}

impl Cursor {
    fn accept(&mut self, sequence: u64) -> Step {
        match self.last {
            Some(last) if sequence <= last => Step::Drop,
            Some(last) if sequence == last + 1 => {
                self.last = Some(sequence);
                self.awaiting_replay = false;
                Step::Apply
            }
            Some(_) if self.awaiting_replay => Step::Drop,
            Some(_) => {
                self.awaiting_replay = true;
                Step::Gap
            }
            // 还没有快照作起点：server 保证订阅先发快照，这里直接接受。
            None => {
                self.last = Some(sequence);
                Step::Apply
            }
        }
    }

    /// 收到快照：整体替换本地状态，游标对齐到快照序号。
    fn reset(&mut self, sequence: u64) {
        self.last = Some(sequence);
        self.awaiting_replay = false;
    }

    /// 收到 `snapshot-required`：游标作废，下次订阅不带游标。
    fn invalidate(&mut self) {
        self.last = None;
        self.awaiting_replay = false;
    }
}

/// 壳流项处理后的下一步。
enum ShellStep {
    /// 增量已应用。
    Applied,
    /// 序号重复 / 重放中：丢弃了。
    Dropped,
    /// 已追平（`synchronized`）：可以按最新列表重订当前会话的线程流。
    Synchronized,
    /// 缺口：带游标重订阅。
    Resume,
    /// server 要求重新拿快照：不带游标重订阅。
    Resnapshot,
}

/// 壳状态：项目与线程壳。快照整体替换它，增量逐条应用。
///
/// agent 列表不在这里：它是 server 配置，走独立的 `SubscribeServerConfig` 整份覆盖流。
#[derive(Default)]
struct ShellState {
    projects: Vec<Project>,
    /// 活跃与归档放在一起（`ThreadShell::archived` 区分），和 `ThreadList` 应答同形。
    threads: Vec<ThreadShell>,
    cursor: Cursor,
}

impl ShellState {
    fn upsert_thread(&mut self, thread: ThreadShell) {
        match self
            .threads
            .iter_mut()
            .find(|existing| existing.thread_id == thread.thread_id)
        {
            Some(existing) => *existing = thread,
            None => self.threads.push(thread),
        }
    }

    /// 应用一条壳流项。
    fn apply(&mut self, item: ShellStreamItem) -> ShellStep {
        match item {
            ShellStreamItem::Synchronized => ShellStep::Synchronized,
            ShellStreamItem::SnapshotRequired => {
                self.cursor.invalidate();
                ShellStep::Resnapshot
            }
            ShellStreamItem::Snapshot { snapshot } => {
                self.apply_snapshot(snapshot);
                ShellStep::Applied
            }
            ShellStreamItem::ProjectUpdated { sequence, project } => {
                match self.cursor.accept(sequence) {
                    Step::Apply => {
                        eprintln!(
                            "项目 {} — {} ({})",
                            project.id, project.title, project.path
                        );
                        match self
                            .projects
                            .iter_mut()
                            .find(|existing| existing.id == project.id)
                        {
                            Some(existing) => *existing = project,
                            None => self.projects.push(project),
                        }
                        ShellStep::Applied
                    }
                    Step::Drop => ShellStep::Dropped,
                    Step::Gap => ShellStep::Resume,
                }
            }
            ShellStreamItem::ProjectRemoved {
                sequence,
                project_id,
            } => match self.cursor.accept(sequence) {
                Step::Apply => {
                    self.projects.retain(|project| project.id != project_id);
                    eprintln!("项目已删除: {project_id}");
                    ShellStep::Applied
                }
                Step::Drop => ShellStep::Dropped,
                Step::Gap => ShellStep::Resume,
            },
            ShellStreamItem::ThreadUpdated {
                sequence, thread, ..
            } => match self.cursor.accept(sequence) {
                Step::Apply => {
                    self.upsert_thread(thread);
                    ShellStep::Applied
                }
                Step::Drop => ShellStep::Dropped,
                Step::Gap => ShellStep::Resume,
            },
            ShellStreamItem::ThreadRemoved {
                sequence,
                thread_id,
                ..
            } => match self.cursor.accept(sequence) {
                Step::Apply => {
                    self.threads.retain(|thread| thread.thread_id != thread_id);
                    eprintln!("会话已关闭: {thread_id}");
                    ShellStep::Applied
                }
                Step::Drop => ShellStep::Dropped,
                Step::Gap => ShellStep::Resume,
            },
        }
    }

    fn apply_snapshot(&mut self, snapshot: ShellSnapshot) {
        let ShellSnapshot {
            snapshot_sequence,
            projects,
            threads,
            archived_threads,
        } = snapshot;
        self.cursor.reset(snapshot_sequence);
        self.projects = projects;
        self.threads = threads;
        self.threads.extend(archived_threads);
        print_projects(&self.projects);
        print_threads(&self.threads);
    }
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
    // 每个线程一条游标：切走再切回来、断线重连都靠它续传。
    let mut thread_cursors: HashMap<String, Cursor> = HashMap::new();
    let mut config_options: HashMap<String, Vec<ConfigOption>> = HashMap::new();
    let mut shell = ShellState::default();
    // agent 列表来自 server 配置流（整份覆盖）：按 revision 丢旧版。
    let mut agents: Vec<AgentDescriptor> = Vec::new();
    let mut agents_revision: u64 = 0;
    let mut agent_sessions: Vec<DiscoveredAgentSession> = Vec::new();
    let mut importing = false;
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
                match event {
                    RemoteEvent::Host(ServerFrame::Response { result, .. }) => match result {
                        // 修改类方法只回 Ack：结果靠流里的增量体现。
                        ResponseResult::Ack => {}
                        ResponseResult::Error { message } => eprintln!("error: {message}"),
                        ResponseResult::Ok { value } => match value {
                            // 握手（Auth）已经由 aacode_transport 消费；客户端管理在 `aacode-cli clients`。
                            ResponseValue::Auth(_) | ResponseValue::Clients(_) => {}
                            ResponseValue::Agents(configured) => {
                                // `/agents` 是显式查询：先按应答打印，再按 revision 更新本地。
                                print_agents(&configured.agents);
                                apply_agent_config(&mut agents, &mut agents_revision, configured);
                            }
                            ResponseValue::Threads(threads) => {
                                shell.threads = threads;
                                print_threads(&shell.threads);
                                ensure_current_thread(&shell, &mut current_thread, &thread_cursors, &send)?;
                            }
                            ResponseValue::Projects(projects) => {
                                shell.projects = projects;
                                print_projects(&shell.projects);
                            }
                            ResponseValue::ProjectEntries { entries, truncated } => {
                                for entry in &entries {
                                    eprintln!("  [{}] {}", entry.kind, entry.path);
                                }
                                if truncated {
                                    eprintln!("  ... 结果已截断");
                                }
                            }
                            ResponseValue::ThreadCreated { thread_id, thread } => {
                                // v4 只把新建/分叉的应答发给发起方，所以收到它就一定是自己发起的。
                                eprintln!("已创建会话 {} ({} / {}){}",
                                    thread.thread_id, thread.agent, thread.cwd,
                                    if thread.archived { " [归档]" } else { "" });
                                shell.upsert_thread(thread);
                                current_thread = Some(thread_id.clone());
                                eprintln!("当前: {thread_id}");
                                send(subscribe_thread(&thread_id, &thread_cursors))?;
                            }
                            ResponseValue::Imported(threads) => {
                                eprintln!("已导入 {} 个会话:", threads.len());
                                for item in &threads {
                                    eprintln!("  {} / {} -> {} ({})", item.agent,
                                        item.title.as_deref().unwrap_or("(无标题)"),
                                        item.thread_id, item.cwd);
                                }
                            }
                            ResponseValue::Capabilities { agent, capabilities } => {
                                let yes = |value: bool| if value { "是" } else { "否" };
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
                            ResponseValue::WorktreeCreated { project } => {
                                eprintln!("worktree 已创建：{} ({})", project.title, project.path);
                                // 项目表由壳流的 `project.updated` 更新，不用再拉一次列表。
                            }
                        },
                    },
                    RemoteEvent::Host(ServerFrame::Stream { item, .. }) => match item {
                        StreamItem::Shell(item) => {
                            match shell.apply(item) {
                                ShellStep::Dropped => {}
                                ShellStep::Applied => {
                                    // 别的客户端关掉当前会话时，别继续往死会话发消息。
                                    if let Some(id) = current_thread.as_deref()
                                        && !shell.threads.iter().any(|thread| thread.thread_id == id)
                                    {
                                        eprintln!("当前会话已不在列表里: {id}");
                                        current_thread = None;
                                    }
                                }
                                // 已追平：此时线程列表是完整的，可以确定当前会话并订阅它。
                                ShellStep::Synchronized => {
                                    ensure_current_thread(&shell, &mut current_thread, &thread_cursors, &send)?;
                                }
                                // 缺口：先让 server 把 `last` 之后的重放出来，别越序应用。
                                ShellStep::Resume => send(ClientMethod::SubscribeShell {
                                    after_sequence: shell.cursor.last,
                                    request_completion_marker: Some(true),
                                })?,
                                ShellStep::Resnapshot => send(ClientMethod::SubscribeShell {
                                    after_sequence: None,
                                    request_completion_marker: Some(true),
                                })?,
                            }
                        }
                        // 线程项自带 thread_id：不用记订阅时的流 id。
                        StreamItem::Thread { thread_id, item } => {
                            let current = current_thread.as_deref() == Some(thread_id.as_str());
                            // 要重订阅时记下用哪个游标：`Some(None)` = 不带游标重拿快照。
                            let mut resubscribe: Option<Option<u64>> = None;
                            let mut ended = false;
                            {
                                let cursor = thread_cursors.entry(thread_id.clone()).or_default();
                                match item {
                                    ThreadStreamItem::Synchronized => {}
                                    ThreadStreamItem::SnapshotRequired => {
                                        cursor.invalidate();
                                        resubscribe = Some(None);
                                    }
                                    ThreadStreamItem::Snapshot { snapshot } => {
                                        cursor.reset(snapshot.snapshot_sequence);
                                        // CLI 是实时日志台：只提示已有多少历史，不重刷整段对话。
                                        if current {
                                            eprintln!("-- 会话 {thread_id}：已同步 {} 条历史 --",
                                                snapshot.entries.len());
                                        }
                                    }
                                    ThreadStreamItem::Event { sequence, event } => {
                                        match cursor.accept(sequence) {
                                            Step::Apply => {
                                                ended = apply_thread_event(
                                                    &thread_id,
                                                    current,
                                                    event,
                                                    &mut config_options,
                                                    &send,
                                                )?;
                                            }
                                            Step::Drop => {}
                                            Step::Gap => resubscribe = Some(cursor.last),
                                        }
                                    }
                                }
                            }
                            if let Some(after_sequence) = resubscribe {
                                send(ClientMethod::SubscribeThread {
                                    thread_id: thread_id.clone(),
                                    after_sequence,
                                    request_completion_marker: Some(true),
                                })?;
                            }
                            if ended {
                                // 会话已结束：游标作废，当前会话让给别的分支（壳流随后会发 thread.removed）。
                                thread_cursors.remove(&thread_id);
                                if current_thread.as_deref() == Some(thread_id.as_str()) {
                                    current_thread = None;
                                }
                            }
                        }
                        // server 配置流：整份覆盖，不进壳游标（没有序号、没有重放）。
                        StreamItem::ServerConfig(ServerConfigItem::Configured {
                            agents: configured,
                        }) => {
                            if apply_agent_config(&mut agents, &mut agents_revision, configured) {
                                print_agents(&agents);
                            }
                        }
                    },
                    RemoteEvent::StateChanged(ConnectionState::Ready { descriptor, .. }) => {
                        eprintln!("连接成功：{} ({})", descriptor.label, descriptor.server_id);
                        eprintln!("(/agents 列 agent，/sessions 列会话，/new 新建，/import 导入，/exit 退出)");
                        // 连上先订阅壳：带本地游标，断线期间漏的增量由 server 重放。
                        send(ClientMethod::SubscribeShell {
                            after_sequence: shell.cursor.last,
                            request_completion_marker: Some(true),
                        })?;
                        // agent 列表是 server 配置，另一条流（订阅即推一份当前值）。
                        send(ClientMethod::SubscribeServerConfig)?;
                    }
                    RemoteEvent::StateChanged(ConnectionState::Reconnecting { attempt, reason }) => {
                        eprintln!("{reason}（第 {attempt} 次重试）");
                    }
                    RemoteEvent::StateChanged(_) => {}
                    RemoteEvent::Failed { reason } => return Err(format!("连接失败: {reason}")),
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
                                let project = shell.projects.iter()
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
                                print_agents(&agents);
                                eprintln!("输入 agent 名（/cancel 取消）：");
                                awaiting_new_agent = true;
                                continue;
                            }
                            awaiting_new_agent = false;
                            let project_id = pending_project.take().unwrap_or_default();
                            match pick_agent(&agents, Some(requested)) {
                                Ok(agent) => {
                                    send(ClientMethod::ThreadNew { agent, project_id, model: None })?;
                                }
                                Err(error) => eprintln!("{error}"),
                            }
                            continue;
                        }
                        if line == "/new" {
                            if shell.projects.is_empty() {
                                eprintln!("还没有项目：先 /project add <path> 添加");
                                continue;
                            }
                            print_projects(&shell.projects);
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
                            if !shell.projects.iter().any(|item| item.id == project_id) {
                                eprintln!("未知项目: {project_id}（先用 /projects 查看）");
                                continue;
                            }
                            match pick_agent(&agents, Some(agent)) {
                                Ok(agent) => {
                                    send(ClientMethod::ThreadNew {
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
                                send(ClientMethod::ConfigOptionSet {
                                    thread_id: thread_id.clone(),
                                    choice: ConfigOptionChoice {
                                        config_id: option.config_id.clone(),
                                        value: ConfigOptionValueChoice::Id {
                                            value: value.trim().to_owned(),
                                        },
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
                                send(ClientMethod::AgentAdd {
                                    command: command.clone(),
                                    args: args.to_vec(),
                                    name: None,
                                })?;
                            }
                            continue;
                        }
                        if line == "/projects" {
                            send(ClientMethod::ProjectList)?;
                            continue;
                        }
                        if let Some(path) = line.strip_prefix("/project add ") {
                            send(ClientMethod::ProjectAdd {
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
                                send(ClientMethod::ProjectUpdate { id, title })?;
                            }
                            continue;
                        }
                        if let Some(id) = line.strip_prefix("/project remove ") {
                            send(ClientMethod::ProjectRemove { id: id.trim().to_owned() })?;
                            continue;
                        }
                        if let Some(path) = line.strip_prefix("/project browse ") {
                            send(ClientMethod::ProjectBrowse { path: path.trim().to_owned() })?;
                            continue;
                        }
                        if importing {
                            importing = false;
                            match parse_import_selection(&line, &agent_sessions, &agents) {
                                Ok(selections) => {
                                    send(ClientMethod::ThreadImport { selections })?;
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
                            send(ClientMethod::AgentListSessions { agents: selected })?;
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
                                    send(ClientMethod::Capabilities { agent })?;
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
                                    send(ClientMethod::ThreadFork {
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
                                send(ClientMethod::ThreadClose { thread_id: id })?;
                            }
                            continue;
                        }
                        if line == "/sessions" {
                            // 重新查询，拿到最新的元信息（含归档标记）。
                            send(ClientMethod::ThreadList)?;
                            continue;
                        }
                        if line == "/archive" {
                            print_threads(&shell.threads.iter()
                                .filter(|item| item.archived).cloned().collect::<Vec<_>>());
                            continue;
                        }
                        if let Some(id) = line.strip_prefix("/use ") {
                            let id = id.trim();
                            if shell.threads.iter().any(|item| item.thread_id == id) {
                                current_thread = Some(id.to_owned());
                                eprintln!("当前会话: {id}");
                                // 切会话 = 换订阅，否则收不到这个线程的条目。
                                send(subscribe_thread(id, &thread_cursors))?;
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
                        send(ClientMethod::Prompt { thread_id, text: line, steer: true })?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// 订阅一个线程的流。游标带上这个线程上次追平的位置：切回来 / 重连后只补缺口。
fn subscribe_thread(thread_id: &str, cursors: &HashMap<String, Cursor>) -> ClientMethod {
    ClientMethod::SubscribeThread {
        thread_id: thread_id.to_owned(),
        after_sequence: cursors.get(thread_id).and_then(|cursor| cursor.last),
        request_completion_marker: Some(true),
    }
}

/// 维护当前会话：没有就选第一个活跃会话；列表里已经没有它了（别处关掉）就清空。
///
/// 壳流刚追平时调用：此时线程列表是权威的，顺手在这个线程的流上订阅——
/// v4 的条目只从线程流来，不订阅就一条也收不到。
fn ensure_current_thread(
    shell: &ShellState,
    current: &mut Option<String>,
    cursors: &HashMap<String, Cursor>,
    send: &impl Fn(ClientMethod) -> Result<(), String>,
) -> Result<(), String> {
    if let Some(id) = current.as_deref()
        && !shell.threads.iter().any(|thread| thread.thread_id == id)
    {
        eprintln!("当前会话已不在列表里: {id}");
        *current = None;
    }
    let picking = current.is_none();
    let Some(thread_id) = current.clone().or_else(|| {
        shell
            .threads
            .iter()
            .find(|thread| !thread.archived)
            .map(|thread| thread.thread_id.clone())
    }) else {
        return Ok(());
    };
    if picking {
        eprintln!("当前: {thread_id}");
    }
    send(subscribe_thread(&thread_id, cursors))?;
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
            send(ClientMethod::PermissionDecide {
                thread_id: thread_id.to_owned(),
                decision: PermissionDecision { option_id },
            })?;
        }
        ThreadEvent::ElicitationRequested { prompt } => {
            eprintln!("信息请求: {:?} -> 拒绝", prompt.mode);
            send(ClientMethod::ElicitationDecide {
                thread_id: thread_id.to_owned(),
                decision: ElicitationDecision::Decline,
            })?;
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

/// 应用一版 agent 配置。返回 `true` 表示采纳（调用方据此打印）。
///
/// server 配置流是整份覆盖、没有序号：只按 `revision` 丢旧，不做游标/重放判断。
fn apply_agent_config(
    agents: &mut Vec<AgentDescriptor>,
    revision: &mut u64,
    configured: AgentsSnapshot,
) -> bool {
    if configured.revision < *revision {
        return false;
    }
    *revision = configured.revision;
    *agents = configured.agents;
    true
}

/// 没指定 agent 时用第一个；agent 列表还没到就明确报错，不猜。
fn pick_agent(agents: &[AgentDescriptor], requested: Option<&str>) -> Result<String, String> {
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
    listed: &[DiscoveredAgentSession],
    agents: &[AgentDescriptor],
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
        .map(|(agent, session_ids)| ImportSelection { agent, session_ids })
        .collect())
}

/// 活跃与归档分开显示；归档会话不会被自动选中，要用 /use。
fn print_threads(sessions: &[ThreadShell]) {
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

fn print_agents(agents: &[AgentDescriptor]) {
    eprintln!("可用 agent：");
    for agent in agents {
        eprintln!("  {} — {} {:?}", agent.name, agent.command, agent.args);
    }
}
