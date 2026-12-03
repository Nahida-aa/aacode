//! 项目状态：项目列表、最近项目、当前项目、本地目录与文件树加载。
//!
//! 对应 Zed 的 project / recent projects 部分。左栏的「项目 → 会话」分组也
//! 在这里重建（会话数据来自 [`crate::threads::Threads`]）。

use iced::widget::Widget;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use iced::Task;
use workspace::SidebarSide;

use crate::app::{App, Message as AppMessage};
use crate::right_sidebar::{Entry, load_entries};
use crate::sidebar::{ProjectGroupInfo, ThreadMetadataView};

/// 应用状态：项目相关。
#[derive(Debug, Default)]
pub struct Projects {
    pub list: Vec<aacode_contracts::Project>,
    /// `ProjectList` 的全部登记项目（含已移出侧边栏的）：Add Project 的
    /// 「Recently Opened」= 它减去 [`Self::list`] 里当前打开的那些。
    pub recent: Vec<aacode_contracts::Project>,
    pub current: Option<String>,
    /// 刚发起 `ProjectAdd` 的路径。v4 的应答只有 `Ack`（没有 origin），
    /// 所以用自己发起的路径认领壳流里随后的 `project.updated`。
    pub adding: Option<String>,
    /// 当前打开项目目录（只在内存里，暂不持久化）。
    pub path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub enum Message {
    /// 弹原生目录选择框（Zed `Open Local Folders`）。
    OpenLocalFolder,
    /// 目录选择结果（取消为 None）。
    FolderPicked(Option<PathBuf>),
    /// 异步读完项目目录的文件树（带上读取时的路径，落盘慢于切换时据此丢弃旧结果）。
    EntriesLoaded { path: PathBuf, entries: Vec<Entry> },
    /// 选中/折叠一个项目分组。
    ActivateProject(String),
}

/// 草稿在侧边栏的标题：取文本第一行、折叠空白、截断（对齐 Zed
/// `draft_prompt_store::truncate_draft_label`）。空内容显示 "New Thread"。
fn draft_label(raw: &str) -> String {
    const MAX_CHARS: usize = 80;
    let first = raw.lines().next().unwrap_or("");
    let collapsed: String = first.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return "New Thread".to_owned();
    }
    let truncated: String = collapsed.chars().take(MAX_CHARS).collect();
    if collapsed.chars().count() > MAX_CHARS {
        format!("{truncated}…")
    } else {
        truncated
    }
}

impl App {
    /// 拉一次登记过的全部项目（picker 用；项目表归 server 管）。
    pub(crate) fn refresh_project_picker(&mut self) {
        if self.connection.server.is_none() {
            return;
        }
        self.send_method(aacode_contracts::ClientMethod::ProjectList);
    }
}

impl App {
    pub(crate) fn update_projects(&mut self, message: Message) -> Task<AppMessage> {
        match message {
            Message::OpenLocalFolder => {
                self.overlays.project_menu = None;
                // 项目表归 server 管（对齐 t3code：创建/登记项目要求 environment 已连接，
                // 否则只给一条错误提示）。本地 server 由桌面端托管，未连接只是启动/重启中
                // 的临时状态，别在本地造一个 server 不认识的半截项目。
                if self.connection.server.is_none() {
                    return self.show_error_toast("未连接 server，无法打开项目");
                }
                // Zed 点按钮只是弹系统目录框；真正写库要等项目加载成功后由
                // workspace 序列化触发（见 workspace.rs:1843 WorktreeAdded）。
                // 我们暂时只把选中的目录放进内存，不做持久化。
                Task::perform(
                    async {
                        rfd::AsyncFileDialog::new()
                            .set_title("Open Folder")
                            .pick_folder()
                            .await
                            .map(|handle| handle.path().to_path_buf())
                    },
                    |path| AppMessage::Projects(Message::FolderPicked(path)),
                )
            }
            Message::FolderPicked(path) => {
                // 取消选择（None）保持当前项目不变，与 Zed 一致。
                let Some(path) = path else {
                    return Task::none();
                };
                // 目录框是异步的：期间连接可能断开。项目仍然只能由 server 登记，
                // 不让本地列表出现「server 不认识」的项目。
                if self.connection.server.is_none() {
                    return self.show_error_toast("未连接 server，无法打开项目");
                }
                self.projects.path = Some(path.clone());
                // 本地目录也要登记到 server 的项目表，左栏才能按项目分组。
                // 成功应答是 `Ack`，项目进列表走壳流的 `project.updated`。
                self.projects.adding = Some(path.to_string_lossy().into_owned());
                self.send_method(aacode_contracts::ClientMethod::ProjectAdd(
                    aacode_contracts::ProjectAddRequest {
                        path: path.to_string_lossy().into_owned(),
                        title: None,
                    },
                ));
                // Zed `starts_open()`：有 worktree 就自动展开项目面板。
                if !self.workspace.is_open(SidebarSide::Right) {
                    self.workspace.toggle(SidebarSide::Right);
                }
                let load_path = path.clone();
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || load_entries(&load_path))
                            .await
                            .unwrap_or_default()
                    },
                    move |entries| {
                        AppMessage::Projects(Message::EntriesLoaded { path, entries })
                    },
                )
            }
            Message::EntriesLoaded { path, entries } => {
                // 切得快时上一个项目的读取可能后到：只认当前项目路径的结果，避免
                // 面板被旧内容盖回去（Zed 的面板跟着 workspace 走，不会串）。
                if self.projects.path.as_ref() != Some(&path) {
                    return Task::none();
                }
                if let Some(right) = self.workspace.right_mut() {
                    right.set_project(&path, entries);
                }
                Task::none()
            }
            Message::ActivateProject(id) => {
                // 只做展开/折叠：打开项目（切当前项目 / 进草稿）走 Add Project
                // 与项目头的 `+`，这里不改变草稿要建到哪个项目。
                if let Some(left) = self.workspace.left_mut() {
                    left.toggle_project(id);
                }
                Task::none()
            }
        }
    }

    /// 打开项目（t3code 式）：有会话就进最近一个，没有才停在草稿。
    pub(crate) fn open_project(&mut self, project_id: String) -> Task<AppMessage> {
        // 归档（导入的既有会话）不算「最近打开过」。
        let latest = self
            .sessions
            .server_sessions
            .iter()
            .filter(|thread| {
                thread.project_id == project_id && !thread.archived
            })
            .max_by(|left, right| left.updated_at.cmp(&right.updated_at))
            .map(|thread| thread.thread_id.clone());
        match latest {
            Some(thread_id) => {
                let task = self.open_thread(thread_id);
                // 项目高亮跟着切（open_thread 只改 `projects.current`）。
                self.rebuild_thread_groups();
                task
            }
            None => self.new_thread(project_id),
        }
    }

    /// 在指定项目下新建一个线程：零 RPC，发送首条消息时才 `ThreadNew`（见 `send_prompt_text`）。
    pub(crate) fn new_thread(&mut self, project_id: String) -> Task<AppMessage> {
        // 切走当前有内容的新线程时把它 park 起来（Zed retain_running_thread）。
        let _ = self.park_current_new_thread();
        self.sessions.current = None;
        self.sessions.pending_continue_text = None;
        self.sessions.fallback_panel.reset_draft();
        // 新草稿的 agent + model 来自同一个默认模型选择（对齐 t3code
        // ModelSelection）：设置里没有配置时保持 agent 上报的当前模型。
        if let Some(default) = self
            .projection
            .server_config()
            .settings()
            .default_models
            .first()
        {
            self.sessions.fallback_panel.set_pending_selection(
                Some(default.agent_id.clone()),
                Some(default.model.clone()),
            );
        }
        // 预置 park 条目：切走时把内容换回来，侧边栏条目始终在。
        self.sessions.next_new_thread_id += 1;
        let id = format!("draft:{}", self.sessions.next_new_thread_id);
        self.sessions
            .retained_new_threads
            .insert(id.clone(), (acp_ui::ThreadPanel::new(&id), project_id.clone()));
        // Zed active_thread_id：新建的线程就是当前 active，侧边栏高亮它。
        self.sessions.active_new_thread = Some(id.clone());
        if let Some(left) = self.workspace.left_mut() {
            left.activate(id);
            // 草稿属于这个项目：折叠着就看不见它了。
            left.expand(&project_id);
        }
        self.projects.current = Some(project_id.clone());
        self.rebuild_thread_groups();
        let path = self
            .projects
            .list
            .iter()
            .find(|project| project.id == project_id)
            .map(|project| PathBuf::from(&project.path));
        self.projects.path = path.clone();
        let title = self
            .projects
            .list
            .iter()
            .find(|project| project.id == project_id)
            .map(|project| project.title.as_str())
            .unwrap_or("?");
        self.connection.status = format!("当前项目: {title}");
        let Some(path) = path else {
            return Task::none();
        };
        // 右栏项目面板跟着切到刚打开的项目。
        let load_path = path.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || load_entries(&load_path))
                    .await
                    .unwrap_or_default()
            },
            move |entries| AppMessage::Projects(Message::EntriesLoaded { path, entries }),
        )
    }

    /// 追加/更新项目：同 id 或同路径的 local 占位被 server 项目替换。
    pub(crate) fn upsert_project(&mut self, project: aacode_contracts::Project) {
        self.projects.list.retain(|item| {
            item.id != project.id && !(item.id.starts_with("local:") && item.path == project.path)
        });
        self.projects.list.push(project);
    }

/// 按项目 server 元数据把会话分进对应项目，交给左栏渲染。
    pub(crate) fn rebuild_thread_groups(&mut self) {
        let groups: Vec<ProjectGroupInfo> = self
            .projects
            .list
            .iter()
            .map(|project| {
                let mut threads: Vec<crate::sidebar::ThreadMetadataView> = self
                    .sessions
                    .server_sessions
                    .iter()
                    .filter(|session| session.project_id == project.id)
                    .map(|session| {
                        let id = session.thread_id.as_str();
                        // 父线程也在当前列表里才有标题可显示。
                        let parent_label = session.parent.as_ref().and_then(|parent| {
                            self.sessions
                                .server_sessions
                                .iter()
                                .find(|candidate| candidate.thread_id == parent.thread_id)
                                .map(|candidate| {
                                    let title = candidate
                                        .title
                                        .clone()
                                        .unwrap_or_else(|| "New Thread".to_owned());
                                    match parent.relation {
                                        acp_types::ThreadRelation::Fork => {
                                            format!("fork of {title}")
                                        }
                                        acp_types::ThreadRelation::Handoff => {
                                            format!("handoff from {title}")
                                        }
                                    }
                                })
                        });
                        // 待处理的 ACP 请求优先于普通状态（对齐 t3code 的派生顺序）。
                        let status = match self.sessions.pending.get(id) {
                            Some(crate::threads::PendingRequest::Approval(_)) => {
                                crate::thread_status::ThreadStatus::Approval
                            }
                            Some(crate::threads::PendingRequest::Input(_)) => {
                                crate::thread_status::ThreadStatus::Input
                            }
                            None => crate::thread_status::ThreadStatus::from(session.status),
                        };
                        // 持续时间起点来自 server 下发的 status_started_at
                        // （对齐 t3code activityRunStartedAt），不用客户端本地记时。
                        let since = session
                            .status_started_at
                            .as_deref()
                            .and_then(|started| started.parse::<u64>().ok())
                            .map(|secs| std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
                            .unwrap_or_else(SystemTime::now);
                        ThreadMetadataView {
                            metadata: session.clone(),
                            id: session.thread_id.clone(),
                            display_title: session
                                .title
                                .clone()
                                .unwrap_or_else(|| "New Thread".to_owned()),
                            status,
                            since,
                            server_label: self.connection.server_label.clone(),
                            server_machine: self.connection.server_machine.clone(),
                            parent_label,
                        }
                    })
                    .collect();
                // 有内容的未发送新线程也显示在侧边栏（对齐 Zed retained draft）。
                threads.extend(
                    self.sessions
                        .retained_new_threads
                        .iter()
                        .filter(|(_, (_, project_id))| project_id == &project.id)
                        .map(|(id, (panel, _))| {
                            // 标题跟草稿内容实时同步（对齐 Zed
                            // draft_prompt_store::truncate_draft_label）。
                            let text = if self.sessions.active_new_thread.as_deref() == Some(id.as_str()) {
                                self.sessions.fallback_panel.draft_text()
                            } else {
                                panel.draft_text()
                            };
                            ThreadMetadataView {
                                metadata: acp_types::ThreadMetadata {
                                    thread_id: id.clone(),
                                    project_id: project.id.clone(),
                                    session_id: None,
                                    agent_id: self.sessions.selected_agent.clone().unwrap_or_default(),
                                    cwd: project.path.clone(),
                                    title: None,
                                    updated_at: None,
                                    status: acp_types::ThreadStatus::Ready,
                                    status_started_at: None,
                                    archived: false,
                                    agent_connection: acp_types::AgentConnectionStatus::Disconnected,
                                    parent: None,
                                },
                                id: id.clone(),
                                display_title: draft_label(&text),
                                status: crate::thread_status::ThreadStatus::Ready,
                                since: SystemTime::now(),
                                server_label: self.connection.server_label.clone(),
                                server_machine: self.connection.server_machine.clone(),
                                parent_label: None,
                            }
                        }),
                );
                ProjectGroupInfo {
                    id: project.id.clone(),
                    title: project.title.clone(),
                    threads,
                    active: self.projects.current.as_deref() == Some(project.id.as_str()),
                }
            })
            .collect(); // 空项目也要显示（Zed 的 "No threads yet"），不能只留当前项目
        if let Some(left) = self.workspace.left_mut() {
            left.set_groups(groups);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Message;
    use crate::app::{App, Message as AppMessage};

    /// 来源标记：fork / handoff 显示父线程标题，父线程不在列表里就不显示。
    #[test]
    fn sidebar_marks_thread_sources_from_parent() {
        let (mut app, _) = App::boot();
        app.projects.list = vec![aacode_contracts::Project {
            id: "p1".into(),
            path: "/tmp/p1".into(),
            title: "P1".into(),
            created_at: "0".into(),
            repository: None,
            opened: true,
        }];
        let thread = |id: &str, title: Option<&str>, parent: Option<acp_types::ParentThread>| {
            acp_types::ThreadMetadata {
                thread_id: id.into(),
                project_id: "p1".into(),
                session_id: None,
                agent_id: "fake".into(),
                cwd: "/tmp/p1".into(),
                title: title.map(str::to_owned),
                updated_at: None,
                archived: false,
                status: acp_types::ThreadStatus::default(),
            status_started_at: None,
            agent_connection: acp_types::AgentConnectionStatus::Disconnected,
                parent,
            }
        };
        app.sessions.server_sessions = vec![
            thread("s1", Some("父会话"), None),
            thread(
                "s2",
                Some("分支"),
                Some(acp_types::ParentThread {
                    thread_id: "s1".into(),
                    relation: acp_types::ThreadRelation::Fork,
                }),
            ),
            thread(
                "s3",
                Some("接手"),
                Some(acp_types::ParentThread {
                    thread_id: "s1".into(),
                    relation: acp_types::ThreadRelation::Handoff,
                }),
            ),
            thread(
                "s4",
                Some("孤儿"),
                Some(acp_types::ParentThread {
                    thread_id: "gone".into(),
                    relation: acp_types::ThreadRelation::Fork,
                }),
            ),
        ];
        app.rebuild_thread_groups();
        let threads = &app.workspace.left().expect("左栏存在").groups()[0].threads;
        let labels: Vec<Option<&str>> =
            threads.iter().map(|thread| thread.parent_label.as_deref()).collect();
        assert_eq!(
            labels,
            vec![None, Some("fork of 父会话"), Some("handoff from 父会话"), None],
            "父线程不在列表里时不显示来源标记"
        );
    }

    /// 未连接 server：不打开目录框、不在本地登记项目（项目表归 server 管）。
    /// 对齐 t3code：environment 未 connected 时不允许加项目。
    #[test]
    fn opening_folder_without_server_is_rejected() {
        let (mut app, _) = App::boot();
        let _ = app.update(AppMessage::Projects(Message::OpenLocalFolder));
        let notification = app.notifications.items.first().expect("应提示未连接");
        assert!(
            notification.message.contains("未连接 server"),
            "{}",
            notification.message,
        );

        // 目录框是异步的：期间连接断开也只能拒绝，不能造出 server 不认识的项目。
        let _ = app.update(AppMessage::Projects(Message::FolderPicked(Some(
            std::path::PathBuf::from("/tmp/proj"),
        ))));
        assert!(app.projects.list.is_empty());
        assert!(app.projects.path.is_none());
    }
}
