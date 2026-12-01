//! 连接状态：本机/远端 server、握手、重连与 `HostMessage` 分发。
//!
//! 命令通道由 [`crate::server_client`] 的 subscription 建立后回传；这里只保存
//! 句柄并把 server 事件翻译成项目/会话状态。UI 不直接碰 socket。

use iced::Task;

use aacode_contracts::ClientKind;
use aacode_connection::{
    ConnectRequest, ConnectionCatalog, ConnectionProfiles, ConnectionTarget, Credentials,
    local_client,
};
use aacode_storage::FileStorage;

use crate::app::{App, Message as AppMessage};
use crate::events;
use crate::server_client;
use crate::threads::PendingRequest;
use crate::thread_status::ThreadStatus;

/// 桌面端的连接目标：路由 + 凭据 + 自报身份（server 端「谁连过」列表用）。
pub(crate) fn desktop_target(target: ConnectionTarget, credential: impl Into<String>) -> ConnectRequest {
    ConnectRequest::new(target, credential).identifying(local_client(
        ClientKind::Desktop,
        crate::version::app_version(),
    ))
}

/// 手动配对：地址 + 配对码，顺带生成接入配置（首次连上后落库）。
pub(crate) fn desktop_pairing(
    host: impl Into<String>,
    credential: impl Into<String>,
) -> ConnectRequest {
    ConnectRequest::pairing(host, credential).identifying(local_client(
        ClientKind::Desktop,
        crate::version::app_version(),
    ))
}

/// 已连接 server 的句柄。命令通道由 subscription 建立后回传。
#[derive(Debug)]
pub struct ServerSession {
    pub outgoing: tokio::sync::mpsc::UnboundedSender<aacode_contracts::ClientMessage>,
}

/// 应用状态：连接与 server 句柄。
pub struct Connection {
    pub remote_host: String,
    pub remote_code: String,
    /// 当前订阅的连接目标（地址 + 凭据 + 期望身份）；Some 时启用 WS subscription。
    pub active: Option<ConnectRequest>,
    /// 当前连接的 host（自动连接时也要记住，供上报项目用）。
    pub connected_host: String,
    pub server: Option<ServerSession>,
    /// server 分配给本次连接的 id（判断广播是不是自己发起的）。
    pub my_client_id: Option<String>,
    /// server 名（ServerDescriptor.label）。
    pub server_label: Option<String>,
    /// 设备类型（ServerDescriptor.machine），用来选侧边栏环境图标。
    pub server_machine: Option<String>,
    /// server 版本（ServerDescriptor.version），用于和桌面端自己的版本比对。
    pub server_version: Option<String>,
    /// server 发布通道：dev 构建之间版本串天然不同，不做版本不一致提示。
    pub server_channel: Option<aacode_contracts::ServerChannel>,
    /// 每个已打开线程最后应用到的修订号：用来发现缺口并重开线程拿快照。
    pub thread_sequences: std::collections::HashMap<String, u64>,
    /// 本机 server 进程 pid（dev 下用来确认连的是哪一个）。
    pub local_server_pid: Option<u32>,
    /// 是否复用了已经在跑的 server（而不是本次拉起的）。
    pub local_server_reused: bool,
    /// 正在自动重启本机 server（防重复触发）。
    pub recovery_in_progress: bool,
    pub status: String,
    /// 展示用的连接目录（不含凭据）。
    pub catalog: ConnectionCatalog<FileStorage>,
    /// 接入配置（地址按 connection_id / 地址存）——Bearer 的目标靠它解析。
    pub profiles: ConnectionProfiles<FileStorage>,
    /// 凭据库（和目录分开落盘）。
    pub credentials: Credentials<FileStorage>,
}

#[derive(Debug, Clone)]
pub enum Message {
    RemoteHostChanged(String),
    RemoteCodeChanged(String),
    Connect {
        host: String,
        code: String,
    },
    /// 启动本机 server 的结果（t3code DesktopBackend 同款流程）。
    LocalServerStarted(Result<crate::local_server::StartedServer, String>),
    /// 本机 server 崩溃后的自动重启结果。
    LocalServerRecovered(Result<crate::local_server::StartedServer, String>),
    Event(server_client::Event),
}

impl App {
    pub(crate) fn update_connection(&mut self, message: Message) -> Task<AppMessage> {
        match message {
            Message::RemoteHostChanged(value) => {
                self.connection.remote_host = value;
                Task::none()
            }
            Message::RemoteCodeChanged(value) => {
                self.connection.remote_code = value;
                Task::none()
            }
            Message::Connect { host, code } => {
                self.overlays.connect_menu = None;
                // 手动连接走配对码，不声明期望身份（首次配对还不知道 server_id）。
                self.connection.active = Some(desktop_pairing(host.clone(), code));
                self.connection.connected_host = host.clone();
                self.connection.status = format!("连接 {host}…");
                self.active_panel_mut().clear_chat();
                Task::none()
            }
            Message::LocalServerStarted(result) => match result {
                Ok(started) => {
                    let bootstrap = started.bootstrap;
                    self.connection.connected_host = bootstrap.host.clone();
                    self.connection.local_server_pid = bootstrap.pid;
                    self.connection.local_server_reused = started.reused;
                    eprintln!(
                        "[desktop] 本机 server {}: {} pid={:?}",
                        if started.reused { "复用" } else { "已启动" },
                        bootstrap.host,
                        bootstrap.pid
                    );
                    self.connection.active = Some(
                        desktop_target(ConnectionTarget::primary(bootstrap.host), bootstrap.token)
                            .expecting(bootstrap.server_id),
                    );
                    self.connection.status = "本机 server 已启动，正在连接…".to_owned();
                    Task::none()
                }
                Err(error) => {
                    eprintln!("[desktop] 本机 server 启动失败: {error}");
                    self.connection.status = format!("本机 server 未启动: {error}");
                    self.show_error_toast(format!("本机 server 未启动: {error}"))
                }
            },
            Message::LocalServerRecovered(result) => {
                self.connection.recovery_in_progress = false;
                match result {
                    Ok(started) => {
                        let bootstrap = started.bootstrap;
                        self.connection.connected_host = bootstrap.host.clone();
                        self.connection.local_server_pid = bootstrap.pid;
                        self.connection.local_server_reused = started.reused;
                        eprintln!(
                            "[desktop] 本机 server 已重启: {} pid={:?}",
                            bootstrap.host, bootstrap.pid
                        );
                        // active 变了（新端口/令牌）→ 订阅按新地址重建。
                        self.connection.active = Some(
                            desktop_target(ConnectionTarget::primary(bootstrap.host), bootstrap.token)
                                .expecting(bootstrap.server_id),
                        );
                        self.connection.status = "本机 server 已重启，正在连接…".to_owned();
                        Task::none()
                    }
                    Err(error) => {
                        eprintln!("[desktop] 本机 server 重启失败: {error}");
                        self.connection.status = format!("本机 server 已退出，重启失败: {error}");
                        self.show_error_toast(
                            "本机 server 已退出且重启失败：请用 `just dev` 重新启动".to_owned(),
                        )
                    }
                }
            }
            Message::Event(event) => match event {
                server_client::Event::Connected {
                    descriptor,
                    client_id,
                    outgoing,
                } => {
                    self.connection.my_client_id = Some(client_id);
                    // 新连接上的线程还没订阅，旧序号不再有意义（等 ThreadOpen 快照重置）。
                    self.connection.thread_sequences.clear();
                    // 环境名/平台随握手拿到，线程列表第二行用（t3code 同款来源）。
                    self.connection.server_label = Some(descriptor.label.clone());
                    self.connection.server_machine = descriptor.machine.clone();
                    self.connection.server_version = Some(descriptor.version.clone());
                    self.connection.server_channel = Some(descriptor.channel);
                    // 版本不一致只在 stable 之间提示：dev 版本串带各自的编译时刻，永远不会相等。
                    // 兼容性不看版本号（那是 protocol_version 的活），这里只回答「谁更新」。
                    let client_version = crate::version::app_version();
                    let version_note =
                        if descriptor.channel == aacode_contracts::ServerChannel::Dev
                            || crate::version::channel() == aacode_contracts::ServerChannel::Dev
                        {
                            format!(" · v{} · dev", descriptor.version)
                        } else {
                            match aacode_contracts::compare_versions(
                                &descriptor.version,
                                &client_version,
                            ) {
                                Some(std::cmp::Ordering::Less) => format!(
                                    " · v{}（server 较旧，客户端 {}）",
                                    descriptor.version, client_version
                                ),
                                Some(std::cmp::Ordering::Greater) => format!(
                                    " · v{}（server 较新，客户端 {}）",
                                    descriptor.version, client_version
                                ),
                                _ => format!(" · v{}", descriptor.version),
                            }
                        };
                    // dev 下把「连的是哪个本机进程」也显示出来：手动起的和桌面端起的很容易混。
                    let local_note = if crate::version::channel()
                        == aacode_contracts::ServerChannel::Dev
                    {
                        match (self.connection.local_server_reused, self.connection.local_server_pid)
                        {
                            (true, Some(pid)) => format!(" · 复用本机 server pid {pid}"),
                            (false, Some(pid)) => format!(" · 本机 server pid {pid}"),
                            _ => String::new(),
                        }
                    } else {
                        String::new()
                    };
                    self.connection.status = format!(
                        "已连接 {} ({}){}{}",
                        descriptor.label, descriptor.server_id, version_note, local_note
                    );
                    eprintln!(
                        "[desktop] 已连接 server {} ({})",
                        descriptor.label, descriptor.server_id
                    );
                    // 目录与凭据由 manager 在连接就绪时落盘（失败走 Warning），这里不再重复写。
                    let session = ServerSession { outgoing };
                    // 连接前登记在本地的项目补报到 server，避免被 Projects 快照覆盖掉。
                    for project in self
                        .projects
                        .list
                        .iter()
                        .filter(|item| item.id.starts_with("local:"))
                    {
                        let _ = session
                            .outgoing
                            .send(aacode_contracts::ClientMessage::ProjectAdd {
                                path: project.path.clone(),
                                title: Some(project.title.clone()),
                            });
                    }
                    for message in [
                        aacode_contracts::ClientMessage::AgentList,
                        aacode_contracts::ClientMessage::ProjectList {
                            after_sequence: self.projects.sequence,
                        },
                        aacode_contracts::ClientMessage::ThreadList,
                    ] {
                        let _ = session.outgoing.send(message);
                    }
                    self.connection.server = Some(session);
                    Task::none()
                }
                server_client::Event::Host(frame) => self.handle_host_frame(frame),
                server_client::Event::Reconnecting { attempt, reason } => {
                    self.connection.server = None;
                    self.connection.thread_sequences.clear();
                    // 自己拉起的 dev server 退出：自动重启（t3code DesktopBackend 同款）。
                    // 复用/attach 的 server 不重启——那可能是用户手动起的，不该抢。
                    if !self.connection.recovery_in_progress
                        && crate::version::channel() == aacode_contracts::ServerChannel::Dev
                        && !self.connection.local_server_reused
                        && self.connection.local_server_pid.is_some()
                        && crate::local_server::owned_server_exited()
                    {
                        self.connection.recovery_in_progress = true;
                        self.connection.status = "本机 server 已退出，正在重启…".to_owned();
                        return Task::perform(
                            crate::local_server::restart_owned_server(),
                            |result| {
                                AppMessage::Connection(Message::LocalServerRecovered(result))
                            },
                        );
                    }
                    // 退避与重连是 manager 的活，这里只显示进度，不弹 toast（避免刷屏）。
                    self.connection.status = format!("{reason}（第 {attempt} 次重试）");
                    Task::none()
                }
                server_client::Event::Failed(reason) => {
                    self.connection.server = None;
                    self.connection.my_client_id = None;
                    // manager 已停止，订阅也一并撤掉。
                    self.connection.active = None;
                    self.connection.status = format!("连接失败: {reason}");
                    self.show_error_toast(format!("连接失败: {reason}"))
                }
                server_client::Event::Warning(message) => {
                    eprintln!("[desktop] {message}");
                    Task::none()
                }
            },
        }
    }

    /// 服务端帧入口：应答与推送都落到同一套 `HostMessage` 处理，
    /// 推送另外按线程修订号去重 / 检测缺口。
    fn handle_host_frame(&mut self, frame: aacode_contracts::HostFrame) -> Task<AppMessage> {
        use aacode_contracts::{EventScope, HostFrame, HostMessage, ResponseResult};
        let (scope, message) = match frame {
            HostFrame::Event { scope, event } => (Some(scope), event),
            HostFrame::Response { result, .. } => match result {
                ResponseResult::Ok { message } => (None, message),
                // 修改类请求的应答：结果靠事件广播体现，这里无事可做。
                ResponseResult::Ack => return Task::none(),
                // 请求失败只影响发起方，按普通错误提示处理。
                ResponseResult::Error { message } => (None, HostMessage::Error { message }),
            },
        };
        if let Some(EventScope::Thread { thread_id, sequence }) = scope
            && !self.accept_thread_event(&thread_id, sequence)
        {
            return Task::none();
        }
        self.handle_host_message(message)
    }

    /// 线程事件按修订号应用：重复/更旧的丢弃，出现缺口就重开线程拿快照。
    ///
    /// 还没收到过快照的线程不拦截：带状态的请求（权限 / elicitation）比条目更重要，
    /// 丢掉就再也没人重发；条目随后会被快照整体覆盖。
    fn accept_thread_event(&mut self, thread_id: &str, sequence: u64) -> bool {
        let Some(last) = self.connection.thread_sequences.get(thread_id).copied() else {
            return true;
        };
        if sequence <= last {
            return false;
        }
        if sequence == last + 1 {
            self.connection
                .thread_sequences
                .insert(thread_id.to_owned(), sequence);
            return true;
        }
        // 缺口：这条事件之前的内容都会丢，重开线程（快照 + 后续序号）自愈。
        self.connection.thread_sequences.remove(thread_id);
        if let Some(server) = self.connection.server.as_ref() {
            let _ = server
                .outgoing
                .send(aacode_contracts::ClientMessage::ThreadOpen {
                    thread_id: thread_id.to_owned(),
                });
        }
        false
    }

    /// 把 server 推送翻译成 GUI 状态与侧边栏内容。
    fn handle_host_message(&mut self, message: aacode_contracts::HostMessage) -> Task<AppMessage> {
        use aacode_contracts::HostMessage;
        match message {
            HostMessage::ThreadListed { threads } => {
                self.sessions.server_sessions = threads;
                self.rebuild_thread_groups();
                if self.sessions.current.is_none() {
                    self.sessions.current = self
                        .sessions
                        .server_sessions
                        .iter()
                        .find(|session| !session.archived)
                        .map(|session| session.thread_id.clone());
                }
                self.connection.status = format!("会话 {} 个", self.sessions.server_sessions.len());
                // 打开当前会话：向 server 要一份条目快照（重连后本地可能是空的）。
                if let (Some(id), Some(server)) =
                    (self.sessions.current.clone(), self.connection.server.as_ref())
                {
                    let _ = server
                        .outgoing
                        .send(aacode_contracts::ClientMessage::ThreadOpen { thread_id: id });
                }
            }
            HostMessage::ThreadEntries {
                thread_id,
                entries,
                sequence,
            } => {
                // 快照是权威内容（server 持有的条目）：先清空再重放，
                // 重连 / 切换会话后不会重复堆叠。修订号从快照重新对齐。
                self.connection
                    .thread_sequences
                    .insert(thread_id.clone(), sequence);
                let id = thread_id.clone();
                let panel = self
                    .sessions
                    .panels
                    .entry(id.clone())
                    .or_insert_with(|| acp_ui::AgentPanel::new(&id));
                panel.clear_chat();
                for entry in &entries {
                    if matches!(
                        entry,
                        acp_types::ThreadEntry::State(_) | acp_types::ThreadEntry::Usage(_)
                    ) {
                        continue;
                    }
                    panel.push_entry(events::chat_entry(entry));
                }
            }
            HostMessage::Agents { agents, revision } => {
                // 后台探测完成会再推一版：旧版本直接丢，别把界面刷回去。
                if revision < self.sessions.agents_revision {
                    return Task::none();
                }
                self.sessions.agents_revision = revision;
                // 用户当前选择的 agent 还在就保留；只有它消失了才回退。
                let keep_selection = self
                    .sessions
                    .selected_agent
                    .as_deref()
                    .is_some_and(|name| agents.iter().any(|agent| agent.name == name));
                if !keep_selection {
                    // 优先选能启动的：配置里可能有 registry 没解析成功的条目。
                    self.sessions.selected_agent = agents
                        .iter()
                        .find(|agent| agent.status == acp_types::AgentStatus::Ready)
                        .or_else(|| agents.first())
                        .map(|agent| agent.name.clone());
                }
                let ready_agents: Vec<String> = agents
                    .iter()
                    .filter(|agent| agent.status == acp_types::AgentStatus::Ready)
                    .map(|agent| agent.name.clone())
                    .collect();
                self.sessions.agents = agents;
                // 拉一次能力/模型列表：server 侧有缓存，重复请求代价低。
                if let Some(session) = self.connection.server.as_ref() {
                    for agent in ready_agents {
                        let _ = session
                            .outgoing
                            .send(aacode_contracts::ClientMessage::Capabilities { agent });
                    }
                }
                self.connection.status = if self.sessions.agents.is_empty() {
                    "server 已连接，但没有 ACP agent：请添加或在 settings.jsonc 的 agent_provider_instances 配置"
                        .to_owned()
                } else {
                    format!(
                        "当前 agent: {}",
                        self.sessions.selected_agent.as_deref().unwrap_or("无")
                    )
                };
            }
            HostMessage::CapabilitiesResult { agent, capabilities } => {
                // 模型列表来自 agent 的 configOptions（capability probe）；
                // thought_levels 来自每个模型专属的 thought_level 选项。
                let reasoning = |model_id: &str| -> Vec<String> {
                    capabilities
                        .model_options
                        .get(model_id)
                        .and_then(|options| {
                            options.iter().find(|option| option.category == "thought_level")
                        })
                        .and_then(|option| match &option.kind {
                            acp_types::ConfigOptionKind::Select { options, .. } => Some(
                                options
                                    .iter()
                                    .map(|value| value.name.clone())
                                    .collect::<Vec<_>>(),
                            ),
                            _ => None,
                        })
                        .unwrap_or_default()
                };
                let models: Vec<acp_ui::UiModel> = capabilities
                    .models
                    .into_iter()
                    .map(|model| acp_ui::UiModel {
                        thought_levels: reasoning(&model.value),
                        value: model.value,
                        name: model.name,
                        current: model.current,
                    })
                    .collect();
                // 已打开的面板立即更新模型菜单。
                for panel in self.sessions.panels.values_mut() {
                    panel.set_models(models.clone());
                }
                self.sessions.fallback_panel.set_models(models.clone());
                self.sessions.agent_models.insert(agent, models);
            }
            HostMessage::ThreadConfigOptions {
                thread_id,
                options,
            } => {
                // agent 切模型/档位后会回传完整 options，更新面板显示。
                let thought_level = options
                    .iter()
                    .find(|option| option.category == "thought_level")
                    .and_then(|option| match &option.kind {
                        acp_types::ConfigOptionKind::Select { current_value, .. } => {
                            current_value.clone()
                        }
                        _ => None,
                    });
                let model_id = options
                    .iter()
                    .find(|option| option.category == "model")
                    .and_then(|option| match &option.kind {
                        acp_types::ConfigOptionKind::Select { current_value, .. } => {
                            current_value.clone()
                        }
                        _ => None,
                    });
                // Fast Mode：ACP category=speed 的 boolean option（true = 更快）。
                let fast_mode = options
                    .iter()
                    .find(|option| option.category == "speed")
                    .and_then(|option| match &option.kind {
                        acp_types::ConfigOptionKind::Boolean { current_value } => {
                            Some(*current_value)
                        }
                        _ => None,
                    });
                if let Some(panel) = self.sessions.panels.get_mut(&thread_id) {
                    panel.set_thought_level(thought_level);
                    if let Some(id) = model_id {
                        panel.set_current_model(&id);
                    }
                    panel.set_fast_mode(fast_mode);
                }
                self.sessions.config_options.insert(thread_id, options);
            }
            HostMessage::ProjectAdded {
                project,
                origin,
                sequence,
            } => {
                if self
                    .projects
                    .sequence
                    .is_some_and(|known| known >= sequence)
                {
                    return Task::none();
                }
                self.projects.sequence = Some(sequence);
                if origin.is_some() && origin == self.connection.my_client_id {
                    self.projects.current = Some(project.id.clone());
                }
                self.upsert_project(project);
                self.rebuild_thread_groups();
            }
            HostMessage::WorktreeCreated { project, sequence } => {
                // 只发给发起方：切到新 worktree 并在当前 agent 下起一条新会话
                // （Zed `create_worktree_workspace` 也是打开新 workspace 后新建线程）。
                self.projects.sequence = Some(sequence);
                let project_id = project.id.clone();
                let path = std::path::PathBuf::from(&project.path);
                self.upsert_project(project);
                self.projects.current = Some(project_id.clone());
                self.projects.path = Some(path.clone());
                self.rebuild_thread_groups();
                self.connection.status = format!("已创建 worktree {project_id}");
                return Task::batch([
                    self.start_new_thread(project_id),
                    // 右栏项目面板跟着切到新 worktree。
                    Task::perform(
                        async move {
                            tokio::task::spawn_blocking(move || {
                                crate::right_sidebar::load_entries(&path)
                            })
                            .await
                            .unwrap_or_default()
                        },
                        |entries| {
                            AppMessage::Projects(crate::projects::Message::EntriesLoaded(entries))
                        },
                    ),
                ]);
            }
            HostMessage::Entry { thread_id, entry } => {
                // 状态更新不塞进聊天区，而是驱动侧边栏的状态/计时。
                if let acp_types::ThreadEntry::State(state) = &entry {
                    use acp_types::ThreadState;
                    let status = match state {
                        ThreadState::Running => Some(ThreadStatus::Working),
                        ThreadState::RequiresAction => Some(ThreadStatus::Input),
                        ThreadState::Idle { .. } => Some(ThreadStatus::Waiting),
                        ThreadState::Other(_) => None,
                    };
                    if let Some(status) = status {
                        self.set_thread_status(thread_id.clone(), status);
                    }
                } else if let acp_types::ThreadEntry::Usage(usage) = &entry {
                    // 用量更新驱动右组环形/百分比，不塞进聊天区。
                    if let Some(panel) = self.sessions.panels.get_mut(&thread_id) {
                        panel.set_usage(acp_ui::UiUsage {
                            used: usage.used,
                            size: usage.size,
                            cost: usage.cost.as_ref().map(|cost| (cost.amount, cost.currency.clone())),
                        });
                    }
                } else {
                    if matches!(entry, acp_types::ThreadEntry::UserText(_)) {
                        self.set_thread_status(thread_id.clone(), ThreadStatus::Working);
                    }
                    // 条目落到该线程自己的面板：别的线程在跑时不能写进当前会话。
                    // 没有面板 = 这个会话没打开过，直接丢弃——打开时 `ThreadOpen`
                    // 快照会补齐整段内容（对齐 t3code：没有该线程的状态就不建，
                    // 重新订阅时用快照 + sequence 追平）。
                    if let Some(panel) = self.sessions.panels.get_mut(&thread_id) {
                        panel.push_entry(events::chat_entry(&entry));
                    }
                }
            }
            HostMessage::Projects {
                projects,
                recent,
                sequence,
            } => {
                if self
                    .projects
                    .sequence
                    .is_some_and(|known| known >= sequence)
                {
                    return Task::none(); // 已有更新的状态，忽略旧快照
                }
                self.projects.sequence = Some(sequence);
                // 快照要合并，不能直接替换：ProjectAdded 可能先于/晚于快照到达，
                // 直接替换会把刚追加的项目覆盖掉（Zed 的 Add Project 是追加语义）。
                for project in projects {
                    self.upsert_project(project);
                }
                self.projects.recent = recent;
                self.rebuild_thread_groups();
                self.connection.status = format!(
                    "项目 {} 个（最近 {}）",
                    self.projects.list.len(),
                    self.projects.recent.len()
                );
            }
            HostMessage::ProjectRemoved {
                project_id,
                origin: _,
                sequence,
            } => {
                if self
                    .projects
                    .sequence
                    .is_some_and(|known| known >= sequence)
                {
                    return Task::none();
                }
                self.projects.sequence = Some(sequence);
                self.projects
                    .list
                    .retain(|project| project.id != project_id);
                if self.projects.current.as_deref() == Some(project_id.as_str()) {
                    self.projects.current = None;
                }
                self.rebuild_thread_groups();
            }
            HostMessage::AgentSessions { sessions } => {
                self.connection.status = format!("agent 会话 {} 个", sessions.len());
            }
            HostMessage::ThreadCreated { thread_id, .. } => {
                self.set_thread_status(thread_id.clone(), ThreadStatus::Ready);
                self.connection.status = format!("已创建会话 {thread_id}");
            }
            HostMessage::ThreadEnded { thread_id, reason } => {
                self.sessions.pending.remove(&thread_id);
                let failed = reason
                    .as_deref()
                    .is_some_and(|reason| reason.to_ascii_lowercase().contains("error"));
                self.set_thread_status(
                    thread_id.clone(),
                    if failed {
                        ThreadStatus::Failed
                    } else {
                        ThreadStatus::Ready
                    },
                );
                self.connection.status = format!("会话 {thread_id} 已结束");
            }
            HostMessage::TurnEnd { thread_id, .. } => {
                self.sessions.pending.remove(&thread_id);
                self.set_thread_status(thread_id, ThreadStatus::Waiting);
            }
            HostMessage::Error { message } => {
                let text = format!("错误: {message}");
                self.connection.status = text.clone();
                if let Some(id) = self.sessions.current.clone() {
                    self.set_thread_status(id, ThreadStatus::Failed);
                }
                return self.show_error_toast(text);
            }
            HostMessage::PermissionRequest { thread_id, prompt } => {
                // 不再自动批准：保留请求等用户决策，侧边栏显示 Approval。
                self.sessions
                    .pending
                    .insert(thread_id.clone(), PendingRequest::Approval(prompt));
                self.set_thread_status(thread_id, ThreadStatus::Approval);
            }
            HostMessage::ElicitationRequest { thread_id, prompt } => {
                // 同理，表单/URL 请求保留到用户处理，侧边栏显示 Input。
                self.sessions
                    .pending
                    .insert(thread_id.clone(), PendingRequest::Input(prompt));
                self.set_thread_status(thread_id, ThreadStatus::Input);
            }
            HostMessage::SubagentUpdate {
                parent_thread_id,
                child_thread_id,
                title,
                ..
            } => {
                // 子 agent 的提示进父线程的面板，同样按线程路由。
                if let Some(panel) = self.sessions.panels.get_mut(&parent_thread_id) {
                    panel.push_entry(acp_ui::ChatEntry::System(format!(
                        "[subagent {child_thread_id}] {}",
                        title.unwrap_or_default()
                    )));
                }
            }
            _ => {}
        }
        Task::none()
    }
}
