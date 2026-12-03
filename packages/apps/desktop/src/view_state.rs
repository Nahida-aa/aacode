//! 只读视图模型：iced 下 t3code atom 的等价物。
//!
//! t3code 用 effect/reactivity 的 atom 从 server snapshot 派生视图数据，
//! 组件用 useAtomValue 读——单点真相源、无物化副本。
//! iced 的 `view(&self)` 是每帧纯函数，无依赖追踪、无失效传播，无法照搬 atom。
//! 这里的等价设计是：唯一真相源仍是 App 的 server 快照字段，
//! `App::derive_view_model()` 在 `update` 末尾统一派生一次 [`ViewState`]，
//! `view` 只读它、零派生。调用点从散落各处的 rebuild 收敛为这一处。

use std::time::{Duration, SystemTime};

use crate::sidebar::{ProjectGroupInfo, ThreadMetaView};
use crate::App;

/// 只读视图模型。由 [`App::derive_view_model`] 在每次 update 末尾重建。
#[derive(Debug, Clone)]
pub struct ViewState {
    /// 侧边栏「项目 → 线程」行数据。draft_text 在这里从 panel 单一读取。
    pub groups: Vec<ProjectGroupInfo>,
}

impl App {
    /// 唯一派生入口：从真相源重建视图模型。
    ///
    /// 真源：`projects.list` / `sessions.server_sessions` / `retained_new_threads`
    /// / `panels[id].draft` / `connection.*`。这里只读取，不写业务状态。
    pub fn derive_view_model(&mut self) -> ViewState {
        let groups: Vec<ProjectGroupInfo> = self
            .projects
            .list
            .iter()
            .map(|project| {
                let mut threads: Vec<ThreadMetaView> = self
                    .sessions
                    .server_sessions
                    .iter()
                    .filter(|session| session.project_id == project.id)
                    .map(|session| {
                        let since = session
                            .status_started_at
                            .as_deref()
                            .and_then(|started| started.parse::<u64>().ok())
                            .map(|secs| {
                                std::time::UNIX_EPOCH + Duration::from_secs(secs)
                            })
                            .unwrap_or_else(SystemTime::now);
                        ThreadMetaView {
                            environment_id: self
                                .connection
                                .environment_id
                                .clone()
                                .unwrap_or_default(),
                            metadata: session.clone(),
                            draft_text: self
                                .sessions
                                .panels
                                .get(session.thread_id.as_str())
                                .map(|panel| panel.draft_text()),
                            since,
                            server_label: self.connection.server_label.clone(),
                            server_machine: self.connection.server_machine.clone(),
                        }
                    })
                    .collect();

                threads.extend(
                    self.sessions
                        .retained_new_threads
                        .iter()
                        .filter(|(_, (_, project_id))| project_id == &project.id)
                        .map(|(id, (panel, _))| {
                            let text =
                                if self.sessions.active_new_thread.as_deref() == Some(id.as_str()) {
                                    self.sessions.fallback_panel.draft_text()
                                } else {
                                    panel.draft_text()
                                };
                            ThreadMetaView {
                                environment_id: self
                                    .connection
                                    .environment_id
                                    .clone()
                                    .unwrap_or_default(),
                                metadata: acp_types::ThreadMeta {
                                    thread_id: id.clone(),
                                    project_id: project.id.clone(),
                                    session_id: None,
                                    agent_id: self
                                        .sessions
                                        .selected_agent
                                        .clone()
                                        .unwrap_or_default(),
                                    cwd: project.path.clone(),
                                    title: None,
                                    updated_at: None,
                                    status: acp_types::ThreadStatus::Ready,
                                    status_started_at: None,
                                    pending_request: None,
                                    archived: false,
                                    agent_connection: acp_types::AgentConnectionStatus::Disconnected,
                                    parent: None,
                                },
                                draft_text: Some(text),
                                since: SystemTime::now(),
                                server_label: self.connection.server_label.clone(),
                                server_machine: self.connection.server_machine.clone(),
                            }
                        }),
                );

                ProjectGroupInfo {
                    id: project.id.clone(),
                    title: project.title.clone(),
                    favicon_data: project.favicon_data.clone(),
                    threads,
                    active: self.projects.current.as_deref() == Some(project.id.as_str()),
                }
            })
            .collect();

        // 集中同步所有面板的共享模型数据（唯一写入点）。
        self.sync_panel_catalog();
        // 写回 sidebar.groups：它是 view 只读的镜像，唯一写入点在这里。
        if let Some(left) = self.workspace.left_mut() {
            left.set_groups(groups.clone());
        }
        ViewState { groups }
    }
}
