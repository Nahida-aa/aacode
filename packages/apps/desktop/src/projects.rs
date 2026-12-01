//! 项目状态：项目列表、最近项目、当前项目、本地目录与文件树加载。
//!
//! 对应 Zed 的 project / recent projects 部分。左栏的「项目 → 会话」分组也
//! 在这里重建（会话数据来自 [`crate::threads::Threads`]）。

use std::path::{Path, PathBuf};

use iced::Task;
use workspace::SidebarSide;

use crate::app::{App, Message as AppMessage};
use crate::right_sidebar::{Entry, load_entries};
use crate::sidebar::{ProjectGroupInfo, ThreadInfo};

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
                self.projects.path = Some(path.clone());
                // 本地目录也要登记到 server 的项目表，左栏才能按项目分组。
                // 成功应答是 `Ack`，项目进列表走壳流的 `project.updated`。
                if let Some(session) = &self.connection.server {
                    self.projects.adding = Some(path.to_string_lossy().into_owned());
                    let _ = session
                        .outgoing
                        .send(aacode_contracts::ClientMethod::ProjectAdd(
                            aacode_contracts::ProjectAddRequest {
                                path: path.to_string_lossy().into_owned(),
                                title: None,
                            },
                        ));
                } else {
                    // 还没连 server：先在本地登记，左栏立刻有分组；连上后会被 server 项目覆盖。
                    let id = format!("local:{}", path.to_string_lossy());
                    let title = path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "project".into());
                    self.projects.list.push(aacode_contracts::Project {
                        id: id.clone(),
                        path: path.to_string_lossy().into_owned(),
                        title,
                        created_at: "0".into(),
                        repository: None,
                        // 本地占位只用于「还没连 server」的临时分组。
                        opened: true,
                    });
                    self.projects.current = Some(id);
                    self.rebuild_thread_groups();
                    self.connection.status = "本地项目已登记；连接 server 后可新建会话".to_owned();
                }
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
            }            Message::ActivateProject(id) => {
                self.projects.current = Some(id.clone());
                if let Some(left) = self.workspace.left_mut() {
                    left.toggle_project(id);
                }
                let title = self
                    .projects
                    .list
                    .iter()
                    .find(|project| Some(project.id.as_str()) == self.projects.current.as_deref())
                    .map(|project| project.title.as_str())
                    .unwrap_or("?");
                self.connection.status = format!("当前项目: {title}");
                Task::none()
            }
        }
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
                let threads = self
                    .sessions
                    .server_sessions
                    .iter()
                    .filter(|session| session.project_id.as_deref() == Some(project.id.as_str()))
                    .map(|session| {
                        let id = session.thread_id.as_str();
                        let mut info = ThreadInfo::new(
                            session.thread_id.clone(),
                            // 标题还没定的 Thread 显示 New Thread，不暴露内部 id。
                            session
                                .title
                                .clone()
                                .unwrap_or_else(|| "New Thread".to_owned()),
                        );
                        info.agent = session.agent.clone();
                        info.connection = session.agent_connection;
                        info.server_label = self.connection.server_label.clone();
                        info.server_machine = self.connection.server_machine.clone();
                        // 待处理的 ACP 请求优先于普通状态（对齐 t3code 的派生顺序）。
                        info.status = match self.sessions.pending.get(id) {
                            Some(crate::threads::PendingRequest::Approval(_)) => {
                                crate::thread_status::ThreadStatus::Approval
                            }
                            Some(crate::threads::PendingRequest::Input(_)) => {
                                crate::thread_status::ThreadStatus::Input
                            }
                            None => self
                                .sessions
                                .statuses
                                .get(id)
                                .copied()
                                .unwrap_or(crate::thread_status::ThreadStatus::Ready),
                        };
                        if let Some(since) = self.sessions.since.get(id) {
                            info.since = *since;
                        }
                        info
                    })
                    .collect();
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
    use super::*;

    #[test]
    fn folder_picked_sets_project_path() {
        let (mut app, _) = App::boot();
        assert!(app.projects.path.is_none());
        let _ = app.update(AppMessage::Projects(Message::FolderPicked(Some(
            PathBuf::from("/tmp/proj"),
        ))));
        assert_eq!(
            app.projects.path.as_deref(),
            Some(std::path::Path::new("/tmp/proj"))
        );
        // 取消选择不覆盖已有项目。
        let _ = app.update(AppMessage::Projects(Message::FolderPicked(None)));
        assert_eq!(
            app.projects.path.as_deref(),
            Some(std::path::Path::new("/tmp/proj"))
        );
    }

    #[test]
    fn project_panel_button_switches_content_without_server() {
        // 没有 server 时本地项目也登记到左栏，右栏切到项目面板。
        let (mut app, _) = App::boot();
        let _ = app.update(AppMessage::Projects(Message::FolderPicked(Some(
            PathBuf::from("/tmp/proj"),
        ))));
        assert!(
            app.projects
                .list
                .iter()
                .any(|project| project.path == "/tmp/proj")
        );
        assert!(app.workspace.is_open(SidebarSide::Right));
    }
}
