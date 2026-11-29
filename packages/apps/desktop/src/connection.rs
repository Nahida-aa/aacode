//! 连接状态：本机/远端 server、握手、重连与 `HostMessage` 分发。
//!
//! 命令通道由 [`crate::server_client`] 的 subscription 建立后回传；这里只保存
//! 句柄并把 server 事件翻译成项目/会话状态。UI 不直接碰 socket。

use iced::Task;

use crate::app::{App, Message as AppMessage};
use crate::events;
use crate::server_client;

/// 已连接 server 的句柄。命令通道由 subscription 建立后回传。
#[derive(Debug)]
pub struct ServerSession {
    pub outgoing: tokio::sync::mpsc::UnboundedSender<aacode_protocol::ClientMessage>,
}

/// 应用状态：连接与 server 句柄。
pub struct Connection {
    pub remote_host: String,
    pub remote_code: String,
    /// 当前订阅的 server（host, 凭据）；Some 时启用 WS subscription。
    pub active: Option<(String, String)>,
    /// 当前连接的 host（自动连接时也要记住，供上报项目用）。
    pub connected_host: String,
    /// 同机引导文件里的 server_id；连接后校验，防止连错端口上的其它服务。
    pub expected_server_id: Option<String>,
    pub server: Option<ServerSession>,
    /// server 分配给本次连接的 id（判断广播是不是自己发起的）。
    pub my_client_id: Option<String>,
    pub status: String,
    pub catalog: aacode_remote_client::ConnectionCatalog,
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
    LocalServerStarted(Result<aacode_protocol::LocalBootstrap, String>),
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
                self.connection.active = Some((host.clone(), code.clone()));
                self.connection.connected_host = host.clone();
                // 手动连接走配对码/目录令牌，不能再拿同机引导的 server_id 校验远端。
                self.connection.expected_server_id = None;
                self.connection.status = format!("连接 {host}…");
                self.active_panel_mut().clear_chat();
                Task::none()
            }
            Message::LocalServerStarted(result) => match result {
                Ok(bootstrap) => {
                    self.connection.expected_server_id = Some(bootstrap.server_id);
                    self.connection.connected_host = bootstrap.host.clone();
                    eprintln!("[desktop] 本机 server 已启动: {}", bootstrap.host);
                    self.connection.active = Some((bootstrap.host, bootstrap.token));
                    self.connection.status = "本机 server 已启动，正在连接…".to_owned();
                    Task::none()
                }
                Err(error) => {
                    eprintln!("[desktop] 本机 server 启动失败: {error}");
                    self.connection.status = format!("本机 server 未启动: {error}");
                    self.show_error_toast(format!("本机 server 未启动: {error}"))
                }
            },
            Message::Event(event) => match event {
                server_client::Event::Connected {
                    descriptor,
                    client_id,
                    access_token,
                    outgoing,
                } => {
                    self.connection.my_client_id = Some(client_id);
                    self.connection.status =
                        format!("已连接 {} ({})", descriptor.label, descriptor.server_id);
                    eprintln!(
                        "[desktop] 已连接 server {} ({})",
                        descriptor.label, descriptor.server_id
                    );
                    if let Err(error) = self.connection.catalog.remember(
                        &descriptor,
                        &self.connection.connected_host,
                        Some(access_token),
                    ) {
                        eprintln!("记录连接失败: {error}");
                    }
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
                            .send(aacode_protocol::ClientMessage::ProjectAdd {
                                path: project.path.clone(),
                                title: Some(project.title.clone()),
                            });
                    }
                    for message in [
                        aacode_protocol::ClientMessage::AgentList,
                        aacode_protocol::ClientMessage::ProjectList {
                            after_sequence: self.projects.sequence,
                        },
                        aacode_protocol::ClientMessage::SessionList,
                    ] {
                        let _ = session.outgoing.send(message);
                    }
                    self.connection.server = Some(session);
                    Task::none()
                }
                server_client::Event::Host(message) => self.handle_host_message(message),
                server_client::Event::Disconnected { message, retryable } => {
                    self.connection.server = None;
                    // 可重试时保留 subscription，退避循环还在跑；致命错误才停掉。
                    if !retryable {
                        self.connection.active = None;
                        self.connection.expected_server_id = None;
                    }
                    let status = if retryable {
                        format!("{message} 后台重试中…")
                    } else {
                        format!("连接失败: {message}")
                    };
                    self.connection.status = status.clone();
                    if retryable {
                        Task::none() // 重试中不弹 toast，避免刷屏
                    } else {
                        self.show_error_toast(status)
                    }
                }
            },
        }
    }

    /// 把 server 推送翻译成 GUI 状态与侧边栏内容。
    fn handle_host_message(&mut self, message: aacode_protocol::HostMessage) -> Task<AppMessage> {
        use aacode_protocol::HostMessage;
        match message {
            HostMessage::SessionListed { sessions } => {
                self.sessions.server_sessions = sessions;
                self.rebuild_thread_groups();
                if self.sessions.current.is_none() {
                    self.sessions.current = self
                        .sessions
                        .server_sessions
                        .iter()
                        .find(|session| !session.archived)
                        .map(|session| session.session_id.clone());
                }
                self.connection.status = format!("会话 {} 个", self.sessions.server_sessions.len());
            }
            HostMessage::Agents { agents } => {
                self.sessions.agents = agents;
                self.sessions.selected_agent =
                    self.sessions.agents.first().map(|agent| agent.name.clone());
                self.connection.status = if self.sessions.agents.is_empty() {
                    "server 已连接，但没有 ACP agent：请添加或用 agents.json 配置".to_owned()
                } else {
                    format!(
                        "当前 agent: {}",
                        self.sessions.selected_agent.as_deref().unwrap_or("无")
                    )
                };
            }
            HostMessage::AgentAdded { agent } => {
                if !self
                    .sessions
                    .agents
                    .iter()
                    .any(|item| item.name == agent.name)
                {
                    self.sessions.agents.push(agent.clone());
                }
                if self.sessions.selected_agent.is_none() {
                    self.sessions.selected_agent = Some(agent.name.clone());
                }
                self.connection.status = format!("已添加 agent: {}", agent.name);
            }
            HostMessage::SessionConfigOptions {
                session_id,
                options,
            } => {
                self.sessions.config_options.insert(session_id, options);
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
            HostMessage::Entry { entry, .. } => {
                self.active_panel_mut()
                    .push_line(events::render_entry(&entry));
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
            HostMessage::SessionCreated { session_id, .. } => {
                self.connection.status = format!("已创建会话 {session_id}");
            }
            HostMessage::SessionEnded { session_id, .. } => {
                self.connection.status = format!("会话 {session_id} 已结束");
            }
            HostMessage::Error { message } => {
                let text = format!("错误: {message}");
                self.connection.status = text.clone();
                return self.show_error_toast(text);
            }
            HostMessage::PermissionRequest { session_id, prompt } => {
                let option_id = prompt
                    .options
                    .iter()
                    .find(|option| option.kind.starts_with("Allow"))
                    .map(|option| option.id.clone());
                if let Some(session) = &self.connection.server {
                    let _ =
                        session
                            .outgoing
                            .send(aacode_protocol::ClientMessage::PermissionDecision {
                                session_id,
                                decision: events::aacode_client_decision(option_id),
                            });
                }
            }
            HostMessage::ElicitationRequest { session_id, .. } => {
                if let Some(session) = &self.connection.server {
                    let _ = session.outgoing.send(
                        aacode_protocol::ClientMessage::ElicitationDecision {
                            session_id,
                            decision: acp_client::ElicitationDecision::Decline,
                        },
                    );
                }
            }
            HostMessage::SubagentUpdate {
                child_session_id,
                title,
                ..
            } => {
                self.active_panel_mut().push_line(format!(
                    "[subagent {child_session_id}] {}",
                    title.unwrap_or_default()
                ));
            }
            _ => {}
        }
        Task::none()
    }
}
