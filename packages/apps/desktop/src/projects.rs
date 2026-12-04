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
use crate::sidebar::{ProjectGroupInfo, ThreadShellView};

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
pub(crate) fn draft_label(raw: &str) -> String {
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
            Message::ActivateProject(_) => Task::none(), // 侧边栏不再按项目分组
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
        if let Some(agent) = self.sessions.selected_agent.clone() {
            let default = self
                .projection
                .server_config()
                .settings()
                .default_models
                .iter()
                .find(|default| default.agent_id == agent);
            if let Some(default) = default {
                self.sessions.fallback_panel.set_pending_selection(
                    Some(default.agent_id.clone()),
                    Some(default.model.clone()),
                );
            }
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
        }
        self.projects.current = Some(project_id.clone());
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

}

#[cfg(test)]
mod tests {
    use super::Message;
    use crate::app::{App, Message as AppMessage};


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
