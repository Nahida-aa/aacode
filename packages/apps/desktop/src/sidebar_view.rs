//! 侧边栏视图数据的纯派生函数。
//!
//! 对齐 t3code：侧边栏分组/行数据在渲染时从真相源现算，不物化成组件字段、
//! 不在多处 update 手动同步。iced 的 `view(&self)` 是纯函数，正好适合这种
//! 渲染时派生。真源：`projects.list` / `sessions.server_sessions` /
//! `retained_new_threads` / `panels[id].draft` / `connection.*`。

use std::time::{Duration, SystemTime};

use crate::sidebar::{ProjectGroupInfo, ThreadShellView};
use crate::App;

/// 从真相源派生侧边栏行数据（纯函数，view 时调用）。
pub fn derive_groups(app: &App) -> Vec<ProjectGroupInfo> {
        let groups: Vec<ProjectGroupInfo> = app
            .projects
            .list
            .iter()
            .map(|project| {
                let mut threads: Vec<ThreadShellView> = app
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
                        ThreadShellView {
                            environment_id: app
                                .connection
                                .environment_id
                                .clone()
                                .unwrap_or_default(),
                            metadata: session.clone(),
                            draft_text: app
                                .sessions
                                .panels
                                .get(session.thread_id.as_str())
                                .map(|panel| panel.draft_text()),
                            since,
                            server_label: app.connection.server_label.clone(),
                            server_machine: app.connection.server_machine.clone(),
                        }
                    })
                    .collect();

                threads.extend(
                    app.sessions
                        .retained_new_threads
                        .iter()
                        .filter(|(_, (_, project_id))| project_id == &project.id)
                        .map(|(id, (panel, _))| {
                            let text =
                                if app.sessions.active_new_thread.as_deref() == Some(id.as_str()) {
                                    app.sessions.fallback_panel.draft_text()
                                } else {
                                    panel.draft_text()
                                };
                            ThreadShellView {
                                environment_id: app
                                    .connection
                                    .environment_id
                                    .clone()
                                    .unwrap_or_default(),
                                metadata: acp_types::ThreadShell {
                                    thread_id: id.clone(),
                                    project_id: project.id.clone(),
                                    session_id: None,
                                    agent_id: app
                                        .sessions
                                        .selected_agent
                                        .clone()
                                        .unwrap_or_default(),
                                    model_selection: None,
                                    cwd: project.path.clone(),
                                    title: None,
                                    updated_at: None,
                                    status: acp_types::ThreadStatus::Ready,
                                    status_started_at: None,
            activity_run_status: None,
                                    pending_request: None,
                                    archived: false,
                                    parent: None,
                                },
                                draft_text: Some(text),
                                since: SystemTime::now(),
                                server_label: app.connection.server_label.clone(),
                                server_machine: app.connection.server_machine.clone(),
                            }
                        }),
                );

                ProjectGroupInfo {
                    id: project.id.clone(),
                    title: project.title.clone(),
                    favicon_data: project.favicon_data.clone(),
                    threads,
                    active: app.projects.current.as_deref() == Some(project.id.as_str()),
                }
            })
            .collect();

        groups
}
