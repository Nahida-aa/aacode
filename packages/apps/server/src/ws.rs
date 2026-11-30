//! WebSocket 连接：升级、认证、客户端命令分发、服务端广播。
//!
//! 一条连接的生命周期都在 [`handle_client`] 里：认证前只放行 `Auth`，
//! 认证后按 `ClientMessage` 分发；服务端事件走同一条广播通道回到所有客户端。

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use acp_runtime::SessionInput;
use acp_types::ConfigOptionChoice;
use aacode_contracts::{ClientMessage, HostMessage, Project};
use aacode_worktree::{create_linked_worktree, repository_summary};
use axum::{
    extract::{
        ConnectInfo, State, WebSocketUpgrade,
        ws::{Message as WsMessage, WebSocket},
    },
    response::Response,
};
use futures::{SinkExt, StreamExt};
use tokio::sync::broadcast;

use crate::auth::AuthAttempt;
use crate::state::{ServerState, broadcast_agents, spawn_agent_refresh};

pub(crate) async fn ws_upgrade(
    ws: WebSocketUpgrade,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(state): State<Arc<ServerState>>,
) -> Response {
    ws.on_upgrade(move |socket| async move {
        if let Err(error) = handle_client(socket, state, peer).await {
            eprintln!("客户端处理错误: {error}");
        }
    })
}

async fn handle_client(
    websocket: WebSocket,
    state: Arc<ServerState>,
    peer: SocketAddr,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut writer, mut reader) = websocket.split();
    // 认证后的客户端身份（广播的 origin、撤销断连都认它）；None = 还没认证。
    let mut client_id: Option<String> = None;
    // 本次连接的默认 cwd：客户端同设备时给它自己的目录，否则 server 启动目录。
    let mut preferred_cwd = state.cwd.clone();
    let mut rx = state.broadcast_tx.subscribe();
    let mut revocations = state.auth.revocations();

    loop {
        tokio::select! {
            // 被撤销的客户端即使连接还在也要断开（R4）。
            revoked = revocations.recv() => match revoked {
                Ok(revoked) => {
                    if client_id.as_deref() == Some(revoked.as_str()) {
                        break;
                    }
                }
                // 漏收的撤销消息：直接查登记表，别让被撤销的连接留在原地。
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if client_id.as_deref().is_some_and(|id| state.auth.is_revoked(id)) {
                        break;
                    }
                }
                // 发送端关闭 = server 正在退出。
                Err(broadcast::error::RecvError::Closed) => break,
            },
            incoming = reader.next() => {
                let Some(Ok(WsMessage::Text(text))) = incoming else { break };
                let Some(message) = ClientMessage::from_json(&text) else { continue };
                match message {
                    // 一条连接只认证一次：重复认证不会刷新凭据，也不该再消耗配对码。
                    ClientMessage::Auth { .. } if client_id.is_some() => {}
                    ClientMessage::Auth { credential, client, cwd } => {
                        // 三条入口：本机引导凭据 → 已登记凭据 → 一次性配对码。
                        let AuthAttempt { outcome, renewed_code } =
                            state.auth.authenticate(&credential, &client, peer);
                        let result = match outcome {
                            Ok(session) => {
                                preferred_cwd = cwd
                                    .map(PathBuf::from)
                                    .filter(|path| path.is_absolute() && path.is_dir())
                                    .unwrap_or_else(|| state.cwd.clone());
                                client_id = Some(session.client_id.clone());
                                HostMessage::AuthResult {
                                    ok: true,
                                    reason: None,
                                    client_id: Some(session.client_id),
                                    client_token: Some(session.client_token),
                                    default_cwd: preferred_cwd.to_string_lossy().into_owned(),
                                }
                            }
                            Err(reason) => HostMessage::AuthResult {
                                ok: false,
                                reason: Some(reason),
                                client_id: None,
                                client_token: None,
                                default_cwd: preferred_cwd.to_string_lossy().into_owned(),
                            },
                        };
                        writer.send(WsMessage::Text(result.to_json().into())).await?;
                        if let Some(code) = renewed_code {
                            // 配对码用掉/失效即换新：新码只出现在终端里。
                            eprintln!("新配对码: {code}（一次性，10 分钟内有效）");
                        }
                    }
                    _message if client_id.is_none() => {
                        let _ = writer.send(WsMessage::Text(
                            HostMessage::Error { message: "未认证".into() }.to_json().into()
                        )).await;
                    }
                    ClientMessage::ClientList => {
                        writer.send(WsMessage::Text(
                            HostMessage::ClientsListed { clients: state.auth.clients() }
                                .to_json().into()
                        )).await?;
                    }
                    ClientMessage::ClientRevoke { client_id: target } => {
                        // 撤销会通知该客户端的现有连接断开；其它客户端不受影响（R4）。
                        match state.auth.revoke(&target) {
                            Ok(clients) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::ClientsListed { clients }.to_json().into()
                                )).await?;
                            }
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                            }
                        }
                    }
                    ClientMessage::AgentList => {
                        // 先回当前快照（可能是启动时探测的旧结果），再后台刷新；
                        // 探测有变化时会广播一个 revision 更大的列表。
                        let snapshot = state.agents.snapshot();
                        writer.send(WsMessage::Text(
                            HostMessage::Agents {
                                agents: snapshot.agents,
                                revision: snapshot.revision,
                            }.to_json().into()
                        )).await?;
                        spawn_agent_refresh(&state);
                    }
                    ClientMessage::AgentAdd { command, args, name } => {
                        match state.agents.add_local(command, args, name) {
                            Ok(changed) => {
                                broadcast_agents(&state, changed);
                                spawn_agent_refresh(&state);
                            }
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                            }
                        }
                    }
                    ClientMessage::AgentProviderInstancesSet { instances } => {
                        // 全量替换：校验 + 写回 settings.jsonc，然后整体广播。
                        match state.agents.set(instances) {
                            Ok(changed) => {
                                broadcast_agents(&state, changed);
                                // registry 索引可能还没拉过：后台补齐后可能新增可启动条目。
                                spawn_agent_refresh(&state);
                            }
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                            }
                        }
                    }
                    ClientMessage::Capabilities { agent } => {
                        // 走缓存：命中（签名一致 + TTL 内）直接回，否则 probe 并写回。
                        // 模型列表只来自 agent 自己的 configOptions（严格 ACP），不用 manifest 兜底。
                        let result = match state.agents.spec(&agent) {
                            Ok(spec) => state.capabilities.get(&agent, &spec).await,
                            Err(error) => Err(error),
                        };
                        match result {
                            Ok(capabilities) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::CapabilitiesResult { agent, capabilities }
                                        .to_json().into()
                                )).await?;
                            }
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                            }
                        }
                    }
                    ClientMessage::ThreadFork { agent, parent_thread_id } => {
                        let capabilities = match state.agents.capabilities(&agent).await {
                            Ok(capabilities) => capabilities,
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                                continue;
                            }
                        };
                        if !capabilities.fork {
                            writer.send(WsMessage::Text(
                                HostMessage::Error {
                                    message: format!("agent {agent} 不支持 session/fork"),
                                }.to_json().into()
                            )).await?;
                            continue;
                        }
                        // 客户端传的是我们内部 thread id；ACP fork 要的是 agent 的 id。
                        let parent = match state.threads.summary(&parent_thread_id).await {
                            Some(summary) => summary,
                            None => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error {
                                        message: format!("未知会话: {parent_thread_id}"),
                                    }.to_json().into()
                                )).await?;
                                continue;
                            }
                        };
                        let parent_agent_id = match parent.agent_session_id.clone() {
                            Some(id) => id,
                            None => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error {
                                        message: format!("会话 {parent_thread_id} 还没连上 agent，无法 fork"),
                                    }.to_json().into()
                                )).await?;
                                continue;
                            }
                        };
                        // fork 继承父会话的工作目录。
                        let id = match state.threads.create_fork(
                            &agent, parent_agent_id, parent.project_id.clone(),
                            PathBuf::from(&parent.cwd),
                        ).await {
                            Ok(id) => id,
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                                continue;
                            }
                        };
                        let summary = state.threads.summary(&id).await;
                        let _ = state.broadcast_tx.send(HostMessage::ThreadCreated {
                            thread_id: id,
                            origin: client_id.clone(),
                            summary: summary.ok_or("缺失会话元信息")?,
                        });
                    }
                    ClientMessage::AgentListSessions { agents } => {
                        match state.agents.list_sessions(&agents).await {
                            Ok(sessions) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::AgentSessions { sessions }.to_json().into()
                                )).await?;
                            }
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                            }
                        }
                    }
                    ClientMessage::ThreadImport { selections } => {
                        let resolved = match state.agents.resolve_import(&selections).await {
                            Ok(resolved) => resolved,
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                                continue;
                            }
                        };
                        let mut imported = Vec::new();
                        for item in resolved {
                            let (project, created, sequence) = match state.projects.ensure(&item.session.cwd) {
                                Ok(result) => result,
                                Err(error) => {
                                    writer.send(WsMessage::Text(
                                        HostMessage::Error { message: error }.to_json().into()
                                    )).await?;
                                    continue;
                                }
                            };
                            if created {
                                let _ = state.broadcast_tx.send(HostMessage::ProjectAdded {
                                    project: with_repository(project.clone()).await,
                                    origin: client_id.clone(),
                                    sequence,
                                });
                            }
                            let id = state.threads.import(
                                &item.agent,
                                item.session.id.clone(),
                                PathBuf::from(&item.session.cwd),
                                item.session.title.clone(),
                                item.session.updated_at.clone(),
                                &project.id,
                            ).await;
                            let summary = state.threads.summary(&id).await
                                .ok_or("缺失会话元信息")?;
                            let _ = state.broadcast_tx.send(HostMessage::ThreadCreated {
                                thread_id: id.clone(),
                                origin: client_id.clone(),
                                summary: summary.clone(),
                            });
                            imported.push(acp_types::ImportedThread {
                                agent: item.agent,
                                agent_session_id: item.session.id,
                                thread_id: id,
                                cwd: item.session.cwd,
                                title: item.session.title,
                            });
                        }
                        writer.send(WsMessage::Text(
                            HostMessage::ThreadsImported { threads: imported }.to_json().into()
                        )).await?;
                    }
                    ClientMessage::ThreadList => {
                        let sessions = state.threads.list().await;
                        writer.send(WsMessage::Text(
                            HostMessage::ThreadListed { threads: sessions.clone() }.to_json().into()
                        )).await?;
                        // 新客户端连上/刷新时重放 config options（模型列表等）。
                        for summary in &sessions {
                            let options = state.threads.config_options(&summary.thread_id).await;
                            if !options.is_empty() {
                                writer.send(WsMessage::Text(
                                    HostMessage::ThreadConfigOptions {
                                        thread_id: summary.thread_id.clone(),
                                        options,
                                    }.to_json().into()
                                )).await?;
                            }
                        }
                    }
                    ClientMessage::ThreadOpen { thread_id } => {
                        // 没连 agent 的线程先连（agent 重放的历史随后走 `Entry` 广播），
                        // 再把当前快照回给请求方：客户端先清空再按序应用，不重复。
                        let _ = state.threads.handle(&thread_id).await;
                        let entries = state.threads.snapshot(&thread_id);
                        writer.send(WsMessage::Text(
                            HostMessage::ThreadEntries { thread_id, entries }
                                .to_json().into()
                        )).await?;
                    }
                    ClientMessage::ProjectList { after_sequence } => {
                        let sequence = state.projects.sequence();
                        // 客户端已有同等或更新的版本 → 不发快照，靠增量续传。
                        if !after_sequence.is_some_and(|known| known >= sequence) {
                            // 仓库摘要每次下发前重算（分支/worktree 会变，不落盘）。
                            let mut projects = state.projects.list();
                            for project in projects.iter_mut() {
                                project.repository =
                                    repository_summary(Path::new(&project.path)).await;
                            }
                            let sessions = state.threads.list().await;
                            let mut recent: Vec<(u64, String)> = Vec::new();
                            for session in sessions {
                                if let (Some(id), Ok(activity)) = (
                                    session.project_id.clone(),
                                    session.thread_id.trim_start_matches('s').parse::<u64>(),
                                ) {
                                    recent.push((activity, id));
                                }
                            }
                            recent.sort_by(|a, b| b.0.cmp(&a.0));
                            let mut seen = std::collections::HashSet::new();
                            let recent: Vec<String> = recent.into_iter()
                                .filter_map(|(_, id)| seen.insert(id.clone()).then_some(id))
                                .collect();
                            writer.send(WsMessage::Text(
                                HostMessage::Projects { projects, recent, sequence }
                                    .to_json().into()
                            )).await?;
                        }
                    }
                    ClientMessage::ProjectAdd { path, title } => {
                        match state.projects.add(&path, title) {
                            Ok((project, sequence)) => {
                                let _ = state.broadcast_tx.send(HostMessage::ProjectAdded {
                                    project: with_repository(project).await,
                                    origin: client_id.clone(),
                                    sequence,
                                });
                            }
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                            }
                        }
                    }
                    ClientMessage::ProjectUpdate { id, title } => {
                        match state.projects.update(&id, title) {
                            Ok((project, sequence)) => {
                                let _ = state.broadcast_tx.send(HostMessage::ProjectAdded {
                                    project: with_repository(project).await,
                                    origin: client_id.clone(),
                                    sequence,
                                });
                            }
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                            }
                        }
                    }
                    ClientMessage::WorktreeCreate { project_id, name, base_branch } => {
                        let Some(source) = state.projects.get(&project_id) else {
                            writer.send(WsMessage::Text(
                                HostMessage::Error { message: format!("未知项目: {project_id}") }
                                    .to_json().into()
                            )).await?;
                            continue;
                        };
                        let worktree = match create_linked_worktree(&source.path, &name, &base_branch).await {
                            Ok(path) => path,
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                                continue;
                            }
                        };
                        let title = name.trim().to_owned();
                        match state.projects.add(&worktree.to_string_lossy(), Some(title)) {
                            Ok((project, sequence)) => {
                                let project = with_repository(project).await;
                                // 其他客户端靠 ProjectAdded 更新项目表；发起方另收
                                // WorktreeCreated 切过去并新建会话（同连接顺序确定）。
                                let _ = state.broadcast_tx.send(HostMessage::ProjectAdded {
                                    project: project.clone(),
                                    origin: client_id.clone(),
                                    sequence,
                                });
                                writer.send(WsMessage::Text(
                                    HostMessage::WorktreeCreated { project, sequence }
                                        .to_json().into()
                                )).await?;
                            }
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                            }
                        }
                    }
                    ClientMessage::ProjectRemove { id } => {
                        match state.projects.remove(&id) {
                            Ok(sequence) => {
                                let _ = state.broadcast_tx.send(HostMessage::ProjectRemoved {
                                    project_id: id,
                                    origin: client_id.clone(),
                                    sequence,
                                });
                            }
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                            }
                        }
                    }
                    ClientMessage::ProjectBrowse { path } => {
                        match state.projects.browse(&path) {
                            Ok((entries, truncated)) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::ProjectEntries { entries, truncated }
                                        .to_json().into()
                                )).await?;
                            }
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                            }
                        }
                    }
                    ClientMessage::ThreadNew { agent, project_id, model } => {
                        // cwd 从项目取，客户端不给裸路径。
                        let project = match state.projects.get(&project_id) {
                            Some(project) => project,
                            None => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error {
                                        message: format!("未知项目: {project_id}"),
                                    }.to_json().into()
                                )).await?;
                                continue;
                            }
                        };
                        let cwd = PathBuf::from(&project.path);
                        let id = match state.threads.create(&agent, &project.id, cwd, model).await {
                            Ok(id) => id,
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                                continue;
                            }
                        };
                        let summary = state.threads.summary(&id).await;
                        let _ = state.broadcast_tx.send(HostMessage::ThreadCreated {
                            thread_id: id,
                            origin: client_id.clone(),
                            summary: summary.ok_or("缺失会话元信息")?,
                        });
                    }
                    ClientMessage::Prompt { thread_id, text, steer } => {
                        if let Some(handle) = state.threads.handle(&thread_id).await {
                            let input = if steer {
                                SessionInput::steer(text)
                            } else {
                                SessionInput::follow_up(text)
                            };
                            let _ = handle.input_tx.send(input);
                        }
                    }
                    ClientMessage::ThreadClose { thread_id } => {
                        // drop handle（关闭 input_tx/decision_tx）→ session loop 退出 →
                        // terminal settlement 在 session task 里完成。
                        state.threads.remove(&thread_id).await;
                    }
                    ClientMessage::ConfigOptionSelect { thread_id, config_id, value } => {
                        if let Some(handle) = state.threads.handle(&thread_id).await {
                            let _ = handle.config_tx.send(ConfigOptionChoice { config_id, value });
                        }
                    }
                    ClientMessage::Cancel { thread_id } => {
                        if let Some(handle) = state.threads.handle(&thread_id).await {
                            let _ = handle.cancel_tx.send(());
                        }
                    }
                    ClientMessage::PermissionDecision { thread_id, decision } => {
                        if let Some(handle) = state.threads.handle(&thread_id).await {
                            let _ = handle.permission_tx.send(decision);
                        }
                    }
                    ClientMessage::ElicitationDecision { thread_id, decision } => {
                        if let Some(handle) = state.threads.handle(&thread_id).await {
                            let _ = handle.elicitation_tx.send(decision);
                        }
                    }
                }
            }
            outgoing = rx.recv() => {
                if let Ok(message) = outgoing {
                    writer.send(WsMessage::Text(message.to_json().into())).await?;
                }
            }
        }
    }
    Ok(())
}

/// 探测项目所在仓库并补上摘要（下发前调用；不在 git 仓库内则为 None）。
async fn with_repository(project: Project) -> Project {
    let mut project = project;
    project.repository = repository_summary(Path::new(&project.path)).await;
    project
}
