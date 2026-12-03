//! 连接状态：本机/远端 server、握手、重连与服务端帧分发。
//!
//! 命令通道由 [`crate::server_client`] 的 subscription 建立后回传；这里只保存
//! 句柄，把服务端帧交给 `aacode_client_state` 的投影（游标 / 快照 / 重订阅都在那里），
//! 再按投影给出的结论更新 UI 状态。UI 不直接碰 socket。

use iced::widget::Widget;
use std::path::PathBuf;

use iced::Task;
use workspace::SidebarSide;

use aacode_client_state::{EnvironmentCacheStore, Outcome, StorageCacheStore, Subscription};
use aacode_contracts::{
    ClientKind, ClientMethod, Project, ResponseError, ResponseResult, ResponseValue, ServerFrame,
    ThreadEvent, ThreadSnapshot,
};
use aacode_connection::{
    ConnectRequest, ConnectionCatalog, ConnectionProfiles, ConnectionTarget, Credentials,
    local_client,
};
use aacode_storage::FileStorage;

use crate::app::{App, Message as AppMessage};
use crate::events;
use crate::server_client;
use crate::threads::{EnvironmentThreadSyncStatus, PendingRequest};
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
    pub outgoing: tokio::sync::mpsc::UnboundedSender<ClientMethod>,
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
    /// server 名（ServerDescriptor.label）。
    pub server_label: Option<String>,
    /// 设备类型（ServerDescriptor.machine），用来选侧边栏环境图标。
    pub server_machine: Option<String>,
    /// server 版本（ServerDescriptor.version），用于和桌面端自己的版本比对。
    pub server_version: Option<String>,
    /// server 发布通道：dev 构建之间版本串天然不同，不做版本不一致提示。
    pub server_channel: Option<aacode_contracts::ServerChannel>,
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
    /// 环境 id（`ServerDescriptor.server_id`）：环境缓存按它分环境。
    /// 连上前用自动连接的期望值，连上后以握手结果为准。
    pub environment_id: Option<String>,
    /// 环境缓存（壳 / server 配置）：启动先水合上屏，连上后按流写回。
    pub cache: StorageCacheStore<FileStorage>,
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
    /// 环境缓存写回的结果：缓存是优化，失败只记日志，不打扰用户。
    CacheSaved(Result<(), String>),
    /// 线程详情缓存水合结果（冷启动先显示缓存，再订阅纠正）。
    ThreadCacheLoaded {
        thread_id: String,
        snapshot: Option<aacode_contracts::ThreadSnapshot>,
    },
    /// ACP Registry agent 图标下载完成（None = 失败，回退通用 glyph）。
    AgentIconDownloaded {
        agent: String,
        path: Option<std::path::PathBuf>,
    },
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
                // 换一台 server：游标与 agent 版本号都不能沿用，缓存环境也以握手结果为准。
                self.projection.reset();
                self.connection.environment_id = None;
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
                            "[desktop] 本机 server 已就绪: {} pid={:?}",
                            bootstrap.host, bootstrap.pid
                        );
                        // active 变了（新端口/令牌）→ 订阅按新地址重建。
                        self.connection.active = Some(
                            desktop_target(ConnectionTarget::primary(bootstrap.host), bootstrap.token)
                                .expecting(bootstrap.server_id),
                        );
                        self.connection.status = "本机 server 已就绪，正在连接…".to_owned();
                        Task::none()
                    }
                    Err(error) => {
                        eprintln!("[desktop] 本机 server 重连失败: {error}");
                        self.connection.status = format!("本机 server 已退出，重连失败: {error}");
                        self.show_error_toast(
                            "本机 server 已退出且重连失败：请用 `just dev` 重新启动".to_owned(),
                        )
                    }
                }
            }
            Message::AgentIconDownloaded { agent, path } => {
                // 下载完成：按 agent 名给所有属于它的面板设外部 SVG；
                // 失败（path=None）时回退通用 IconName，不打扰用户。
                let fallback = crate::thread_status::agent_button_icon(&agent);
                for panel in self.sessions.panels.values_mut() {
                    if panel.agent_name().is_some_and(|name| name == agent) {
                        panel.set_agent_icon_svg(path.clone());
                        panel.set_agent_icon(Some(fallback));
                    }
                }
                if self.sessions.selected_agent.as_deref() == Some(agent.as_str()) {
                    self.sessions.fallback_panel.set_agent_icon_svg(path);
                    self.sessions
                        .fallback_panel
                        .set_agent_icon(Some(fallback));
                }
                // 模型选择器里各 agent 的品牌图标：刷新分组，让新下载的 SVG 立即显示。
                self.refresh_model_groups();
                Task::none()
            }
            Message::CacheSaved(result) => {
                if let Err(error) = result {
                    eprintln!("[desktop] 写入环境缓存失败: {error}");
                }
                Task::none()
            }
            Message::ThreadCacheLoaded {
                thread_id,
                snapshot,
            } => {
                if let Some(snapshot) = snapshot {
                    // 对齐 t3code：缓存水合时内容和状态一次构造好 —— 有缓存即 Cached，
                    // 不经过 Live；真正的 server 快照到达后才转 Live。
                    self.sessions
                        .thread_sync_statuses
                        .insert(thread_id.clone(), EnvironmentThreadSyncStatus::Cached);
                    // 缓存序号作订阅游标：live 从缓存位置续传增量（对齐 t3code）。
                    self.projection
                        .prime_thread_cursor(&thread_id, snapshot.snapshot_sequence);
                    self.apply_thread_content(&thread_id, snapshot);
                }
                Task::none()
            }
            Message::Event(event) => match event {
                server_client::Event::Connected {
                    descriptor,
                    outgoing,
                } => {
                    // 环境名/平台随握手拿到，线程列表第二行用（t3code 同款来源）。
                    self.connection.server_label = Some(descriptor.label.clone());
                    self.connection.server_machine = descriptor.machine.clone();
                    self.connection.server_version = Some(descriptor.version.clone());
                    self.connection.server_channel = Some(descriptor.channel);
                    // 版本不一致只在 stable 之间提示：dev 版本串带各自的编译时刻，永远不会相等。
                    // 兼容性不看版本号（那是 protocol_version 的活），这里只回答「谁更新」。
                    //
                    // 注意：版本戳来自各 crate 自己 build.rs 的执行时刻（见 `build-support/stamp.rs`），
                    // server 与桌面端是两个 crate，同一提交构建出来也不相等，所以 dev 下
                    // **不能**用它判断「server 是不是旧构建」。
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
                    self.connection.server = Some(ServerSession { outgoing });
                    // 握手结果是环境身份的唯一来源：缓存按它分环境（自动连接时与期望值相同）。
                    self.connection.environment_id = Some(descriptor.server_id.clone());
                    // 连接前登记在本地的项目补报到 server：壳快照才有它们。
                    for project in self
                        .projects
                        .list
                        .iter()
                        .filter(|item| item.id.starts_with("local:"))
                    {
                        self.send_method(ClientMethod::ProjectAdd(
                            aacode_contracts::ProjectAddRequest {
                                path: project.path.clone(),
                                title: Some(project.title.clone()),
                            },
                        ));
                    }
                    // 先订阅壳（项目 / 线程壳），再把当前会话续订上。
                    // 游标沿用本地的：server 能重放就只补增量，重放不了会回快照。
                    self.subscribe_shell();
                    // agent provider 列表是 server 配置，走独立流（对齐 t3code）：
                    // 首项一定是整份 `Snapshot`，它本身就是新基准——不需要重置版本号。
                    self.send_method(Subscription::ServerConfig.to_method());
                    if let Some(thread_id) = self.sessions.current.clone() {
                        self.subscribe_thread(thread_id);
                    }
                    Task::none()
                }
                server_client::Event::Frame(frame) => self.handle_server_frame(frame),
                server_client::Event::Reconnecting { attempt, reason } => {
                    self.connection.server = None;
                    // 游标留着：重连时正是靠它续传，server 追不上会用快照纠正。
                    // dev 的本机 server 归「最新启动的桌面端」：断线后先找接管者刚起的
                    // 新 server 连过去，等不到才自己拉起（`local_server::rejoin_local_server`）。
                    if !self.connection.recovery_in_progress
                        && crate::version::channel() == aacode_contracts::ServerChannel::Dev
                        && self.connection.local_server_pid.is_some()
                    {
                        self.connection.recovery_in_progress = true;
                        self.connection.status = "本机 server 已断开，正在重新连接…".to_owned();
                        return Task::perform(
                            crate::local_server::rejoin_local_server(),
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
                    // manager 已停止，订阅也一并撤掉。
                    self.connection.active = None;
                    self.connection.status = format!("连接失败: {reason}");
                    self.show_error_toast(format!("连接失败: {reason}"))
                }
                server_client::Event::Warning(message) => {
                    eprintln!("[desktop] {message}");
                    // Zed 的 warning 走右下角 Notification（需手动关闭），
                    // 不再只写日志；轻量反馈仍走底部 toast。
                    self.show_warning_notification(message)
                }
            },
        }
    }

    /// 发一条客户端方法。没连上时静默丢弃：调用点都在连接语境里
    /// （订阅只在 Ready 之后发，命令发不出去由状态栏体现）。
    pub(crate) fn send_method(&self, method: ClientMethod) {
        if let Some(server) = &self.connection.server {
            let _ = server.outgoing.send(method);
        }
    }

    /// 订阅壳：带本地游标续传，并要求 server 追平后补一条 `synchronized`。
    fn subscribe_shell(&self) {
        self.send_method(self.projection.shell_subscription().to_method());
    }

    /// 订阅一个线程：`after_sequence` 为本地游标；没有游标时 server 回快照。
    fn subscribe_thread(&mut self, thread_id: String) {
        self.sessions
            .thread_sync_statuses
            .insert(thread_id.clone(), EnvironmentThreadSyncStatus::Synchronizing);
        self.send_method(self.projection.thread_subscription(&thread_id).to_method());
    }

    /// 服务端帧入口：一元应答按类型落到状态，流项交给投影。
    fn handle_server_frame(&mut self, frame: ServerFrame) -> Task<AppMessage> {
        match frame {
            ServerFrame::Response { result, .. } => self.handle_response(result),
            ServerFrame::Stream { item, .. } => match self.projection.apply(item) {
                Some(outcome) => {
                    // 壳的每一处变化都写回缓存（内容去重在存储层）：下次启动看到的是这次的列表。
                    let persist = matches!(
                        outcome,
                        Outcome::ShellSnapshot
                            | Outcome::ShellProjectUpdated(_)
                            | Outcome::ShellProjectRemoved(_)
                            | Outcome::ShellThreadUpdated(_)
                            | Outcome::ShellThreadRemoved(_)
                            | Outcome::ShellSynchronized
                    );
                    let task = self.apply_outcome(outcome);
                    if persist {
                        Task::batch([task, self.persist_shell_cache()])
                    } else {
                        task
                    }
                }
                // 重复 / 越序 / 无变化：投影已经判断过，UI 什么都不用做。
                None => Task::none(),
            },
        }
    }

    /// 壳缓存写回。内容没变时存储层自己跳过（去重基准包含 load 回来的那份）。
    fn persist_shell_cache(&self) -> Task<AppMessage> {
        let Some(environment_id) = self.connection.environment_id.clone() else {
            return Task::none();
        };
        let cache = self.connection.cache.clone();
        let snapshot = self.projection.shell().snapshot();
        Task::perform(
            async move { cache.save_shell(&environment_id, &snapshot).await },
            |result| AppMessage::Connection(Message::CacheSaved(result)),
        )
    }

    /// server 配置缓存写回（agent provider 列表）。
    fn persist_server_config_cache(&self) -> Task<AppMessage> {
        let Some(environment_id) = self.connection.environment_id.clone() else {
            return Task::none();
        };
        let cache = self.connection.cache.clone();
        let config = self.projection.server_config().snapshot();
        Task::perform(
            async move { cache.save_server_config(&environment_id, &config).await },
            |result| AppMessage::Connection(Message::CacheSaved(result)),
        )
    }

    /// 投影的结论 → UI 状态。
    fn apply_outcome(&mut self, outcome: Outcome) -> Task<AppMessage> {
        match outcome {
            // 游标续不上或出现缺口：投影已经决定带上还是丢掉游标。
            Outcome::Subscribe(subscription) => {
                self.send_method(subscription.to_method());
                Task::none()
            }
            Outcome::ShellSnapshot => self.sync_shell_ui(),
            Outcome::ShellProjectUpdated(project) => {
                // 自己刚加的项目（Add Project 选目录 / 重新打开最近项目）：切过去。
                // 有会话就进最近一个，没有才停在草稿（t3code 的打开项目行为）。
                let opened = self.projects.adding.as_deref() == Some(project.path.as_str());
                if opened {
                    self.projects.adding = None;
                }
                let project_id = project.id.clone();
                self.upsert_project(project);
                self.rebuild_thread_groups();
                if opened {
                    return self.open_project(project_id);
                }
                Task::none()
            }
            Outcome::ShellProjectRemoved(project_id) => {
                self.remove_project(&project_id);
                Task::none()
            }
            Outcome::ShellThreadUpdated(thread) => {
                self.upsert_thread_shell(thread.clone());
                // 就地更新对应行，不重建整个列表——避免 item 闪烁。
                let updated = self
                    .workspace
                    .left_mut()
                    .is_some_and(|left| left.update_thread_meta(&thread.thread_id, &thread));
                if !updated {
                    // 新线程第一次出现：sidebar 还没有对应行，需要重建一次。
                    self.rebuild_thread_groups();
                }
                Task::none()
            }
            Outcome::ShellThreadRemoved(thread_id) => {
                self.remove_thread(&thread_id);
                Task::none()
            }
            // 追平标记：线程表已权威，但没有需要立刻做的事（订阅在选中 / 创建时发）。
            Outcome::ShellSynchronized => Task::none(),
            Outcome::ThreadSnapshot { thread_id, snapshot } => {
                self.apply_thread_snapshot(thread_id, snapshot);
                Task::none()
            }
            Outcome::ThreadEvent { thread_id, event } => self.apply_thread_event(thread_id, event),
            Outcome::ServerConfigChanged { agents, settings } => {
                let mut icon_task = Task::none();
                if agents {
                    self.apply_agents();
                    icon_task = self.agent_icon_download_task();
                }
                if settings {
                    self.apply_settings();
                }
                Task::batch([self.persist_server_config_cache(), icon_task])
            }
        }
    }

    fn handle_response(&mut self, result: ResponseResult) -> Task<AppMessage> {
        match result {
            ResponseResult::Ok { value } => self.handle_response_value(value),
            // 修改类请求的应答：状态变化走壳 / 线程流，这里无事可做。
            ResponseResult::Ack => Task::none(),
            // 请求失败只影响发起方。按 `kind` 分流：改名回滚 / 能力不支持只是提示
            // （标题与状态由壳流纠正），其它错误把失败落到当前线程上。
            ResponseResult::Error(error) => {
                // 跨 agent 的发送失败：丢掉待补发的文本，避免它被下一条新线程误领。
                self.sessions.pending_continue_text = None;
                // 导入浮层在等列表：清掉在飞标记，否则右栏会一直停在「Loading」。
                // 错误帧不带 agent 归属，只能整批放掉（下次切 tab 会重新请求）。
                if let Some(menu) = self.overlays.import_menu.as_mut() {
                    menu.pending.clear();
                }
                let text = error.message();
                self.connection.status = text.clone();
                match error {
                    ResponseError::TitleRolledBack { .. } | ResponseError::Unsupported { .. } => {
                        self.show_status_toast(aa_ui_iced::Toast::new(text))
                    }
                    _ => {
                        if let Some(id) = self.sessions.current.clone() {
                            self.set_thread_activity(&id, ThreadStatus::Failed);
                        }
                        self.show_error_toast(format!("错误: {text}"))
                    }
                }
            }
        }
    }

    fn handle_response_value(&mut self, value: ResponseValue) -> Task<AppMessage> {
        match value {
            // 新建 / 分叉只回给发起方：补上壳、切过去并订阅它。
            ResponseValue::ThreadCreated(created) => {
                let thread_id = created.thread_id;
                // 原子切换：真实线程已在 shell 流里（实时状态），
                // 这里移除草稿行并一次性重建——中间态草稿行仍在，不会"先消失再出现"。
                if self
                    .sessions
                    .server_sessions
                    .iter()
                    .all(|item| item.thread_id != thread_id)
                {
                    self.sessions.server_sessions.push(created.thread);
                }
                if let Some(draft_id) = self.sessions.pending_promoting_draft.take() {
                    self.sessions.retained_new_threads.remove(&draft_id);
                }
                self.rebuild_thread_groups();
                self.set_thread_activity(&thread_id, ThreadStatus::Ready);
                self.connection.status = format!("已创建会话 {thread_id}");
                let task = self.open_thread(thread_id.clone());
                // 跨 agent / 草稿发送时带过来的首条消息：切过去后补发 Prompt；
                // 交接上下文由 server 在该线程首次 prompt 时构建。
                if let Some(text) = self.sessions.pending_continue_text.take() {
                    self.active_panel_mut().push_user(text.clone());
                    if let Some(session) = &self.connection.server {
                        let _ = session.outgoing.send(ClientMethod::Prompt(
                            aacode_contracts::PromptRequest {
                                thread_id,
                                text,
                                steer: true,
                                model: None,
                            },
                        ));
                    }
                }
                task
            }
            // worktree 同样只回给发起方：切到新项目，再在当前 agent 下起一条新会话
            // （Zed `create_worktree_workspace` 也是打开新 workspace 后新建线程）。
            ResponseValue::WorktreeCreated(created) => self.open_created_worktree(created.project),
            ResponseValue::AgentSessions(sessions) => {
                // 导入浮层正在等列表：认领这一批到对应 agent 上，不打扰全局状态栏。
                if let Some(menu) = self.overlays.import_menu.as_mut() && !menu.pending.is_empty() {
                    // 整批必属同一个 agent（server 一次只查一个），所以用第一条认领；
                    // 空批没有 agent 信息，退回 pending 的队首。
                    let agent = sessions
                        .first()
                        .map(|session| session.agent.clone())
                        .unwrap_or_else(|| menu.pending[0].clone());
                    for session in sessions {
                        // 同一 agent 重复拉取时去重（列表里可能已经含已导入的会话）。
                        if !menu
                            .sessions
                            .iter()
                            .any(|held| held.session.id == session.session.id)
                        {
                            menu.sessions.push(session);
                        }
                    }
                    menu.pending.retain(|pending| pending != &agent);
                    if !menu.loaded.contains(&agent) {
                        menu.loaded.push(agent);
                    }
                    return Task::none();
                }
                self.connection.status = format!("agent 会话 {} 个", sessions.len());
                Task::none()
            }
            // 导入完成：线程与项目都由壳流下发，这里只回报结果。
            ResponseValue::Imported(imported) => {
                let text = if imported.is_empty() {
                    "没有可导入的会话".to_owned()
                } else {
                    format!("已导入 {} 个会话", imported.len())
                };
                self.connection.status = text.clone();
                self.show_status_toast(aa_ui_iced::Toast::new(text))
            }
            ResponseValue::Capabilities(capabilities) => {
                self.apply_agent_capabilities(capabilities.agent, capabilities.capabilities)
            }
            // 设置页 Sharing & Access 的列表（`ClientList` / `ClientRevoke` 的应答）：
            // 整份替换，撤销后 `revoked_at` 有值。
            ResponseValue::Clients(clients) => {
                self.settings.ui.clients = clients;
                Task::none()
            }
            // Add Project picker 的数据：全部登记项目，展示时减去当前打开的。
            ResponseValue::Projects(projects) => {
                self.projects.recent = projects;
                Task::none()
            }
            // 改名成功（只回发起方）：失败（回滚 / 不支持）走错误通道，见 `handle_response`。
            ResponseValue::ThreadTitleChanged(changed) => {
                if let Some(session) = self
                    .sessions
                    .server_sessions
                    .iter_mut()
                    .find(|session| session.thread_id == changed.thread_id)
                {
                    session.title = (!changed.title.is_empty()).then_some(changed.title);
                }
                self.rebuild_thread_groups();
                Task::none()
            }
            _ => Task::none(),
        }
    }

    /// 壳快照：项目与线程表整体替换（内容从投影读）。
    pub(crate) fn sync_shell_ui(&mut self) -> Task<AppMessage> {
        let projects: Vec<Project> = self.projection.shell().projects().to_vec();
        let sessions: Vec<acp_types::ThreadMeta> =
            self.projection.shell().threads().cloned().collect();
        let current_project_exists = self
            .projects
            .current
            .as_ref()
            .is_some_and(|id| projects.iter().any(|project| &project.id == id));
        let current_thread_exists = self
            .sessions
            .current
            .as_ref()
            .is_some_and(|id| sessions.iter().any(|thread| &thread.thread_id == id));
        let dropped_thread = self.sessions.current.clone().filter(|_| !current_thread_exists);
        let first_active = sessions
            .iter()
            .find(|thread| !thread.archived)
            .map(|thread| thread.thread_id.clone());

        self.projects.list = projects;
        self.sessions.server_sessions = sessions;
        // 快照是权威内容：本地还指着、server 上已经没有的项目 / 会话要一起清掉，
        // 否则会留下点不开的幽灵条目。
        if !current_project_exists {
            self.projects.current = None;
        }
        if let Some(thread_id) = dropped_thread {
            self.sessions.current = None;
            self.forget_thread(&thread_id);
        }
        // agent 列表不在这里：它来自 server 配置流（`SubscribeServerConfig`）。
        self.rebuild_thread_groups();
        self.connection.status = format!(
            "项目 {} 个 · 会话 {} 个",
            self.projects.list.len(),
            self.sessions.server_sessions.len()
        );
        // 还没有打开任何会话时自动打开第一条活跃会话（t3code 的默认选中）。
        if self.sessions.current.is_none()
            && let Some(thread_id) = first_active
        {
            return self.open_thread(thread_id);
        }
        Task::none()
    }

    /// 线程快照（来自 server 实时流）：内容 + Live 状态 + 落盘缓存。
    fn apply_thread_snapshot(&mut self, thread_id: String, snapshot: ThreadSnapshot) {
        self.sessions
            .thread_sync_statuses
            .insert(thread_id.clone(), EnvironmentThreadSyncStatus::Live);
        // 线程详情落盘（对齐 t3code 线程详情缓存）：下次冷启动先显示缓存。
        let cache = self.connection.cache.clone();
        let env = self.connection.environment_id.clone().unwrap_or_default();
        let save_id = thread_id.clone();
        let save_snapshot = snapshot.clone();
        let _ = Task::perform(
            async move { cache.save_thread(&env, &save_id, &save_snapshot).await },
            |result| AppMessage::Connection(Message::CacheSaved(result)),
        );
        self.apply_thread_content(&thread_id, snapshot);
    }

    /// 只把快照内容填进面板，不碰同步状态、不落盘（缓存水合与实时快照共用）。
    fn apply_thread_content(&mut self, thread_id: &str, snapshot: ThreadSnapshot) {
        let panel = self
            .sessions
            .panels
            .entry(thread_id.to_owned())
            .or_insert_with(|| acp_ui::ThreadPanel::new(thread_id));
        panel.clear_chat();
        for entry in snapshot.entries {
            // 状态 / 用量在快照里只是当前值，聊天区不显示（实时事件会驱动侧栏）。
            if matches!(
                entry,
                acp_types::ThreadEntry::State(_) | acp_types::ThreadEntry::Usage(_)
            ) {
                continue;
            }
            panel.push_entry(events::chat_entry(&entry));
        }
    }

    fn apply_thread_event(&mut self, thread_id: String, event: ThreadEvent) -> Task<AppMessage> {
        match event {
            ThreadEvent::Entries { entries } => {
                for entry in &entries {
                    self.apply_thread_entry(&thread_id, entry);
                }
            }
            // 不自动批准：请求留着等用户决策，侧边栏显示 Approval。
            ThreadEvent::PermissionRequested { prompt } => {
                self.sessions
                    .pending
                    .insert(thread_id.clone(), PendingRequest::Approval(prompt));
                self.set_thread_activity(&thread_id, ThreadStatus::Approval);
            }
            // 同理，表单/URL 请求保留到用户处理，侧边栏显示 Input。
            ThreadEvent::ElicitationRequested { prompt } => {
                self.sessions
                    .pending
                    .insert(thread_id.clone(), PendingRequest::Input(prompt));
                self.set_thread_activity(&thread_id, ThreadStatus::Input);
            }
            // agent 切模型/档位后会回传完整 options，更新面板显示。
            ThreadEvent::ConfigOptions { options } => self.apply_config_options(thread_id, options),
            // 子 agent 的提示进父线程的面板，同样按线程路由。
            ThreadEvent::SubagentUpdate {
                child_thread_id,
                title,
                ..
            } => {
                if let Some(panel) = self.sessions.panels.get_mut(&thread_id) {
                    panel.push_entry(acp_ui::ChatEntry::System(format!(
                        "[subagent {child_thread_id}] {}",
                        title.unwrap_or_default()
                    )));
                }
            }
            ThreadEvent::ThreadEnded { reason } => {
                self.sessions.pending.remove(&thread_id);
                let failed = reason
                    .as_deref()
                    .is_some_and(|reason| reason.to_ascii_lowercase().contains("error"));
                self.set_thread_activity(
                    &thread_id,
                    if failed {
                        ThreadStatus::Failed
                    } else {
                        ThreadStatus::Ready
                    },
                );
                self.connection.status = format!("会话 {thread_id} 已结束");
            }
        }
        Task::none()
    }

    /// 单条条目：状态 / 用量驱动侧栏，其余进该线程自己的面板。
    fn apply_thread_entry(&mut self, thread_id: &str, entry: &acp_types::ThreadEntry) {
        // 状态更新不塞进聊天区，而是驱动侧边栏的状态/计时。
        if let acp_types::ThreadEntry::State(state) = entry {
            use acp_types::ThreadState;
            // 回合结束由 `Idle` 表达（v4 没有独立的回合结束事件）：server 侧已经把
            // pending 交互结算完，本地不清会留下一直挂着的审批卡片。
            if matches!(state, ThreadState::Idle { .. }) {
                self.sessions.pending.remove(thread_id);
            }
            let status = match state {
                ThreadState::Running => Some(ThreadStatus::Working),
                ThreadState::RequiresAction => Some(ThreadStatus::Input),
                ThreadState::Idle { .. } => Some(ThreadStatus::Waiting),
                ThreadState::Other(_) => None,
            };
            if let Some(status) = status {
                self.set_thread_activity(&thread_id, status);
            }
            return;
        }
        // 用量更新驱动右组环形/百分比，不塞进聊天区。
        if let acp_types::ThreadEntry::Usage(usage) = entry {
            if let Some(panel) = self.sessions.panels.get_mut(thread_id) {
                panel.set_usage(acp_ui::UiUsage {
                    used: usage.used,
                    size: usage.size,
                    cost: usage.cost.as_ref().map(|cost| (cost.amount, cost.currency.clone())),
                });
            }
            return;
        }
        if matches!(entry, acp_types::ThreadEntry::UserText(_)) {
            self.set_thread_activity(&thread_id, ThreadStatus::Working);
        }
        // 条目落到该线程自己的面板：别的线程在跑时不能写进当前会话。
        // 没有面板 = 这个会话没订阅过，直接丢弃——订阅时的快照会补齐整段内容
        // （对齐 t3code：没有该线程的状态就不建，重新订阅时用快照 + 序号追平）。
        if let Some(panel) = self.sessions.panels.get_mut(thread_id) {
            panel.push_entry(events::chat_entry(entry));
        }
    }

    /// 设置里的收藏模型，转成选择器认识的 UI 结构。
    fn ui_favorites(&self) -> Vec<acp_ui::UiFavorite> {
        self.projection
            .server_config()
            .settings()
            .favorites
            .iter()
            .map(|favorite| acp_ui::UiFavorite {
                agent: favorite.agent.clone(),
                model: favorite.model.clone(),
            })
            .collect()
    }

    /// 设置变了（默认模型 / 收藏）：只重算模型选择器的标注与星标，不重新探测能力。
    pub(crate) fn apply_settings(&mut self) {
        let settings = self.projection.server_config().settings().clone();
        let favorites = self.ui_favorites();
        // 面板与线程一一对应；线程属于哪个 agent 从壳读。
        let thread_agents: std::collections::HashMap<String, String> = self
            .sessions
            .server_sessions
            .iter()
            .map(|thread| (thread.thread_id.clone(), thread.agent_id.clone()))
            .collect();
        for (thread_id, panel) in self.sessions.panels.iter_mut() {
            let default = thread_agents
                .get(thread_id)
                .and_then(|agent| settings.default_model(agent))
                .map(str::to_owned);
            panel.set_default_model(default);
            panel.set_favorites(favorites.clone());
        }
        let fallback = self
            .sessions
            .selected_agent
            .as_deref()
            .and_then(|agent| settings.default_model(agent))
            .map(str::to_owned);
        self.sessions.fallback_panel.set_default_model(fallback);
        self.sessions.fallback_panel.set_favorites(favorites);
    }

    /// agent provider 列表变了：内容从投影读（去重与整份覆盖都在投影里）。
    pub(crate) fn apply_agents(&mut self) {
        let agents = self.projection.server_config().agents().to_vec();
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
        for agent in ready_agents {
            self.send_method(ClientMethod::Capabilities(
                aacode_contracts::CapabilitiesRequest { agent },
            ));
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

    /// 给所有 registry agent 补下载品牌图标（已缓存跳过）；下载完成走
    /// [`Message::AgentIconDownloaded`]，设置页/线程按钮随即从本地 SVG 渲染。
    pub(crate) fn agent_icon_download_task(&self) -> Task<AppMessage> {
        let mut tasks = Vec::new();
        for agent in self.projection.server_config().agents() {
            if agent.source != acp_types::AgentSource::Registry || agent.agent_id.is_empty() {
                continue;
            }
            if crate::acp_registry_icon::cached_icon(&agent.agent_id).is_some() {
                continue;
            }
            let name = agent.name.clone();
            tasks.push(Task::perform(
                crate::acp_registry_icon::download_icon(agent.agent_id.clone()),
                move |path| {
                    AppMessage::Connection(Message::AgentIconDownloaded {
                        agent: name.clone(),
                        path,
                    })
                },
            ));
        }
        Task::batch(tasks)
    }

    /// 聚合所有 agent 的模型分组快照（含品牌图标字节），供模型选择器按 agent 分组展示。
    fn model_groups_snapshot(&self) -> Vec<acp_ui::UiModelGroup> {
        let agent_ids: std::collections::HashMap<String, String> = self
            .projection
            .server_config()
            .agents()
            .iter()
            .map(|descriptor| (descriptor.name.clone(), descriptor.agent_id.clone()))
            .collect();
        self.sessions
            .agent_models
            .iter()
            .map(|(name, models)| acp_ui::UiModelGroup {
                agent: name.clone(),
                icon: Some(crate::thread_status::agent_button_icon(name)),
                // 品牌 SVG：registry agent 已下载缓存时用真实图标，否则退回通用 glyph。
                icon_svg: agent_ids
                    .get(name)
                    .filter(|id| !id.is_empty())
                    .and_then(|id| crate::acp_registry_icon::cached_icon_bytes(id)),
                models: models.clone(),
            })
            .collect()
    }

    /// 图标下载完成后刷新所有面板的模型分组，让选择器里新到的品牌图标立即显示。
    fn refresh_model_groups(&mut self) {
        let groups = self.model_groups_snapshot();
        for panel in self.sessions.panels.values_mut() {
            panel.set_model_groups(groups.clone());
        }
        self.sessions.fallback_panel.set_model_groups(groups);
    }

    /// 能力探测结果：模型列表 + 每个模型专属的思考等级。
    fn apply_agent_capabilities(
        &mut self,
        agent: String,
        capabilities: acp_types::AcpProbeResult,
    ) -> Task<AppMessage> {
        // 模型列表来自 agent 的 configOptions（capability probe）；
        // thought_levels 来自每个模型专属的 thought_level 选项。
        // (候选显示名, 默认档位显示名)。Zed 用 LanguageModelEffortLevel::is_default
        // 在按钮上回退显示默认档；ACP 没有 is_default，用 capability probe 阶段
        // 的 `current_value`（agent 的初始选择）映射到 name 来等效。
        let reasoning = |model_id: &str| -> (Vec<String>, Option<String>) {
            let option = capabilities
                .model_options
                .get(model_id)
                .and_then(|options| {
                    options.iter().find(|option| option.category == "thought_level")
                });
            let Some(option) = option else {
                return (Vec::new(), None);
            };
            match &option.kind {
                acp_types::ConfigOptionKind::Select { current_value, options } => {
                    let default = current_value.as_ref().and_then(|value| {
                        options
                            .iter()
                            .find(|candidate| &candidate.value == value)
                            .map(|candidate| candidate.name.clone())
                    });
                    (
                        options.iter().map(|value| value.name.clone()).collect(),
                        default,
                    )
                }
                _ => (Vec::new(), None),
            }
        };
        // current 是 select 级属性（ModelSelect.current_value），逐项选中在 UI 层再判断。
        let current_value = capabilities.models.current_value;
        let models: Vec<acp_ui::UiModel> = capabilities
            .models
            .options
            .into_iter()
            .map(|model| {
                let (thought_levels, default_thought_level) = reasoning(&model.value);
                let current = current_value
                    .as_ref()
                    .is_some_and(|id| id.to_string() == model.value);
                acp_ui::UiModel {
                    thought_levels,
                    default_thought_level,
                    value: model.value,
                    name: model.name,
                    current,
                    description: model.description,
                    meta: model.meta,
                }
            })
            .collect();
        // 图标按面板所属 agent 设置：capability 探测是 per-agent 的，
        // 不能把当前 agent 的图标套到所有面板上。
        let thread_agents: std::collections::HashMap<String, String> = self
            .sessions
            .server_sessions
            .iter()
            .map(|thread| (thread.thread_id.clone(), thread.agent_id.clone()))
            .collect();
        self.sessions.agent_models.insert(agent.clone(), models.clone());
        // 聚合所有 agent 的模型分组（对齐 t3code groupByProvider），菜单里按 agent 分组展示。
        let model_groups = self.model_groups_snapshot();
        let favorites = self.ui_favorites();
        for (thread_id, panel) in self.sessions.panels.iter_mut() {
            // 每个面板只用它所属 agent 的模型/默认模型，不能把最近探测的 agent
            // 的模型套到别的面板上（否则图标是 A、显示名却是 B 的模型）。
            let owner = thread_agents.get(thread_id).cloned();
            let owner_models = owner
                .as_deref()
                .and_then(|owner| self.sessions.agent_models.get(owner))
                .cloned()
                .unwrap_or_else(|| models.clone());
            let owner_default = owner
                .as_deref()
                .and_then(|owner| {
                    self.projection
                        .server_config()
                        .settings()
                        .default_model(owner)
                })
                .map(str::to_owned);
            panel.set_models(owner_models);
            panel.set_default_model(owner_default);
            panel.set_model_groups(model_groups.clone());
            panel.set_favorites(favorites.clone());
            if let Some(owner) = owner {
                panel.set_agent_name(Some(owner.clone()));
                panel.set_agent_icon(Some(crate::thread_status::agent_button_icon(&owner)));
            }
        }
        // fallback_panel 用 selected_agent 的模型和默认，不能用刚探测的 agent 的。
        let selected_models = self
            .sessions
            .selected_agent
            .as_deref()
            .and_then(|agent| self.sessions.agent_models.get(agent))
            .cloned()
            .unwrap_or_else(|| models.clone());
        self.sessions.fallback_panel.set_models(selected_models);
        let selected_default = self
            .sessions
            .selected_agent
            .as_deref()
            .and_then(|agent| {
                self.projection
                    .server_config()
                    .settings()
                    .default_model(agent)
            })
            .map(str::to_owned);
        self.sessions.fallback_panel.set_default_model(selected_default);
        self.sessions.fallback_panel.set_model_groups(model_groups);
        self.sessions.fallback_panel.set_favorites(favorites);
        if let Some(owner) = self.sessions.selected_agent.as_deref() {
            self.sessions
                .fallback_panel
                .set_agent_name(Some(owner.to_owned()));
            self.sessions
                .fallback_panel
                .set_agent_icon(Some(crate::thread_status::agent_button_icon(owner)));
        }

        // ACP Registry 品牌图标：按 agent_id（registry agent）拼官方 CDN URL，
        // 已有缓存直接用，否则后台下载；失败时保留上面的通用 glyph fallback。
        let registry_id = self
            .projection
            .server_config()
            .agents()
            .iter()
            .find(|descriptor| descriptor.name == agent)
            .map(|descriptor| descriptor.agent_id.clone())
            .filter(|id| !id.is_empty());
        let Some(agent_id) = registry_id else {
            return Task::none();
        };
        if let Some(path) = crate::acp_registry_icon::cached_icon(&agent_id) {
            for panel in self.sessions.panels.values_mut() {
                if panel.agent_name().is_some_and(|name| name == agent) {
                    panel.set_agent_icon_svg(Some(path.clone()));
                }
            }
            if self.sessions.selected_agent.as_deref() == Some(agent.as_str()) {
                self.sessions.fallback_panel.set_agent_icon_svg(Some(path));
            }
            return Task::none();
        }
        Task::perform(
            crate::acp_registry_icon::download_icon(agent_id.clone()),
            move |path| {
                AppMessage::Connection(Message::AgentIconDownloaded {
                    agent: agent.clone(),
                    path,
                })
            },
        )
    }

    fn apply_config_options(&mut self, thread_id: String, options: Vec<acp_types::ConfigOption>) {
        let thought_level = options
            .iter()
            .find(|option| option.category == "thought_level")
            .and_then(|option| match &option.kind {
                acp_types::ConfigOptionKind::Select { current_value, .. } => current_value.clone(),
                _ => None,
            });
        let model_id = options
            .iter()
            .find(|option| option.category == "model")
            .and_then(|option| match &option.kind {
                acp_types::ConfigOptionKind::Select { current_value, .. } => current_value.clone(),
                _ => None,
            });
        // Mode：ACP category=mode 的 select option（Zed mode_selector）。
        let mode = options.iter().find(|option| option.category == "mode");
        let modes = mode
            .and_then(|option| match &option.kind {
                acp_types::ConfigOptionKind::Select { options, .. } => Some(options),
                _ => None,
            })
            .map(|options| {
                options
                    .iter()
                    .map(|value| (value.value.clone(), value.name.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let mode_current = mode.and_then(|option| match &option.kind {
            acp_types::ConfigOptionKind::Select { current_value, .. } => current_value.clone(),
            _ => None,
        });
        // Fast Mode：ACP category=speed 的 boolean option（true = 更快）。
        let fast_mode = options
            .iter()
            .find(|option| option.category == "speed")
            .and_then(|option| match &option.kind {
                acp_types::ConfigOptionKind::Boolean { current_value } => Some(*current_value),
                _ => None,
            });
        // 其余 category 的 option 不被 4 类专用控件消费，收进 overflow 菜单。
        let known = ["model", "thought_level", "mode", "speed"];
        let unknown_options: Vec<acp_ui::UiConfigOption> = options
            .iter()
            .filter(|option| !known.contains(&option.category.as_str()))
            .map(|option| {
                let (current_bool, current_value_name, select_values, kind) = match &option.kind {
                    acp_types::ConfigOptionKind::Boolean { current_value } => {
                        (Some(*current_value), None, Vec::new(), acp_ui::UiConfigOptionKind::Boolean)
                    }
                    acp_types::ConfigOptionKind::Select {
                        current_value,
                        options,
                    } => (
                        None,
                        current_value.clone(),
                        options
                            .iter()
                            .map(|value| acp_ui::UiConfigOptionValue {
                                value: value.value.clone(),
                                name: value.name.clone(),
                            })
                            .collect(),
                        acp_ui::UiConfigOptionKind::Select,
                    ),
                    acp_types::ConfigOptionKind::Other => {
                        (None, None, Vec::new(), acp_ui::UiConfigOptionKind::Other)
                    }
                };
                acp_ui::UiConfigOption {
                    config_id: option.config_id.clone(),
                    name: option.name.clone(),
                    description: option.description.clone(),
                    current_bool,
                    current_value_name,
                    select_values,
                    kind,
                }
            })
            .collect();
        if let Some(panel) = self.sessions.panels.get_mut(&thread_id) {
            panel.set_thought_level(thought_level);
            if let Some(id) = model_id {
                panel.set_current_model(&id);
            }
            panel.set_fast_mode(fast_mode);
            panel.set_modes(modes, mode_current);
            panel.set_unknown_options(unknown_options);
        }
        self.sessions.config_options.insert(thread_id, options);
    }

    /// worktree 建好（只发给发起方）：切到新项目并进入草稿，发送时才建会话。
    fn open_created_worktree(&mut self, project: Project) -> Task<AppMessage> {
        let project_id = project.id.clone();
        self.upsert_project(project);
        self.rebuild_thread_groups();
        let task = self.new_thread(project_id.clone());
        self.connection.status = format!("已创建 worktree {project_id}");
        task
    }

    /// 打开一个会话：切高亮、建面板（快照到达前先有归属），再订阅它的流。
    ///
    /// 面板（右栏项目树、当前项目）一起跟着线程所属项目走——Zed 里线程挂在
    /// workspace 上，切线程等于切 workspace，项目面板自然跟着变；我们只是把
    /// 「多个 workspace」压成了同一个窗口里的一组项目状态。
    pub(crate) fn open_thread(&mut self, thread_id: String) -> Task<AppMessage> {
        // 点侧边栏的草稿条目（`draft:<n>`）：把 park 的 panel 取回前台。
        if let Some(id) = thread_id.strip_prefix("draft:") {
            let n: u64 = id.parse().unwrap_or(0);
            // 先把当前正编辑的新线程 park 掉（如果有的话）。
            let _ = self.park_current_new_thread();
            if let Some((panel, project_id)) = self.sessions.retained_new_threads.get_mut(&thread_id) {
                // 用swap 把 park 的 panel 换到前台，retained 里留空 panel 占位：
                // 侧边栏条目始终在，内容随切走换回。
                std::mem::swap(&mut self.sessions.fallback_panel, panel);
                self.sessions.current = None;
                self.sessions.active_new_thread = Some(thread_id.clone());
                self.sessions.next_new_thread_id = n.max(self.sessions.next_new_thread_id);
                let project_id = project_id.clone();
                self.projects.current = Some(project_id.clone());
                self.rebuild_thread_groups();
                if let Some(left) = self.workspace.left_mut() {
                    left.activate(thread_id.clone());
                }
                return Task::none();
            }
        }
        // 切走当前有内容的新线程时 park 起来。
        let _ = self.park_current_new_thread();
        if let Some(left) = self.workspace.left_mut() {
            left.activate(thread_id.clone());
        }
        self.sessions.current = Some(thread_id.clone());
        let owner = self
            .sessions
            .server_sessions
            .iter()
            .find(|thread| thread.thread_id == thread_id)
            .map(|thread| thread.agent_id.clone());
        // 先准备模型数据（避免与 panels 的可变借用冲突）。
        let init_data = owner.as_deref().map(|owner| {
            let models = self
                .sessions
                .agent_models
                .get(owner)
                .cloned()
                .unwrap_or_default();
            let default = self
                .projection
                .server_config()
                .settings()
                .default_model(owner)
                .map(str::to_owned);
            (
                models,
                default,
                self.model_groups_snapshot(),
                self.ui_favorites(),
                owner.to_owned(),
            )
        });
        let panel = self
            .sessions
            .panels
            .entry(thread_id.clone())
            .or_insert_with(|| acp_ui::ThreadPanel::new(&thread_id));
        // 新线程 panel 从共享缓存填充模型菜单数据（t3code 从 atom 读，等价）。
        if panel.agent_name().is_none()
            && let Some((models, default, groups, favorites, owner)) = init_data
        {
            panel.set_models(models);
            panel.set_default_model(default);
            panel.set_model_groups(groups);
            panel.set_favorites(favorites);
            panel.set_agent_name(Some(owner.clone()));
            panel.set_agent_icon(Some(crate::thread_status::agent_button_icon(&owner)));
        }
        // 先试线程详情缓存（冷启动先显示缓存内容，再被 live 快照纠正）。
        let cache = self.connection.cache.clone();
        let env = self.connection.environment_id.clone().unwrap_or_default();
        let load_id = thread_id.clone();
        let loaded_id = thread_id.clone();
        let load_task = Task::perform(
            async move { cache.load_thread(&env, &load_id).await },
            move |result| AppMessage::Connection(Message::ThreadCacheLoaded {
                thread_id: loaded_id.clone(),
                snapshot: result.unwrap_or(None),
            }),
        );
        self.subscribe_thread(thread_id.clone());
        Task::batch([load_task, self.follow_thread_project(&thread_id)])
    }

    /// 把当前项目与右栏项目树切到线程所属项目。
    fn follow_thread_project(&mut self, thread_id: &str) -> Task<AppMessage> {
        let Some(thread) = self
            .sessions
            .server_sessions
            .iter()
            .find(|item| item.thread_id == thread_id)
        else {
            return Task::none();
        };
        let project_id = thread.project_id.clone();
        // 项目没登记（例如导入的会话所属项目已被删）就退回线程自己的 cwd。
        let path = self
            .projects
            .list
            .iter()
            .find(|project| project.id == project_id)
            .map(|project| PathBuf::from(&project.path))
            .unwrap_or_else(|| PathBuf::from(&thread.cwd));
        let same_project = self.projects.current.as_deref() == Some(project_id.as_str());
        let same_root = self
            .workspace
            .right_mut()
            .and_then(|right| right.root())
            .is_some_and(|root| root == path);
        self.projects.current = Some(project_id.clone());
        if same_project && same_root {
            return Task::none();
        }
        self.projects.path = Some(path.clone());
        // 面板开关归用户：这里只把内容换成新项目，不强行展开右栏。
        let load_path = path.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || crate::right_sidebar::load_entries(&load_path))
                    .await
                    .unwrap_or_default()
            },
            move |entries| {
                AppMessage::Projects(crate::projects::Message::EntriesLoaded { path, entries })
            },
        )
    }

    /// 线程壳 upsert：同 id 覆盖（标题 / 归档状态会变），新的追加。
    fn upsert_thread_shell(&mut self, thread: acp_types::ThreadMeta) {
        match self
            .sessions
            .server_sessions
            .iter_mut()
            .find(|item| item.thread_id == thread.thread_id)
        {
            Some(existing) => *existing = thread,
            None => self.sessions.server_sessions.push(thread),
        }
    }

    fn remove_project(&mut self, project_id: &str) {
        self.projects
            .list
            .retain(|project| project.id != project_id);
        if self.projects.current.as_deref() == Some(project_id) {
            self.projects.current = None;
        }
        self.rebuild_thread_groups();
    }

    /// `thread.removed`：从列表和条目缓存里去掉；当前会话被别处删掉就回到空白状态。
    fn remove_thread(&mut self, thread_id: &str) {
        self.sessions
            .server_sessions
            .retain(|thread| thread.thread_id != thread_id);
        if self.sessions.current.as_deref() == Some(thread_id) {
            self.sessions.current = None;
        }
        self.sessions
            .thread_sync_statuses
            .insert(thread_id.to_owned(), EnvironmentThreadSyncStatus::Deleted);
        let cache = self.connection.cache.clone();
        let env = self.connection.environment_id.clone().unwrap_or_default();
        let delete_id = thread_id.to_owned();
        let _ = Task::perform(
            async move { cache.delete_thread(&env, &delete_id).await },
            |result| AppMessage::Connection(Message::CacheSaved(result)),
        );
        self.forget_thread(thread_id);
        self.rebuild_thread_groups();
    }

    /// 丢掉一个会话的全部本地缓存（面板、待处理请求、状态、游标）。
    fn forget_thread(&mut self, thread_id: &str) {
        self.sessions.panels.remove(thread_id);
        self.sessions.pending.remove(thread_id);
        self.sessions.config_options.remove(thread_id);
        self.projection.forget_thread(thread_id);
    }
}
