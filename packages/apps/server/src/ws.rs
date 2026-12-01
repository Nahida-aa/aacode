//! WebSocket 连接：升级、认证、请求分发、按订阅推送（协议 v3）。
//!
//! 一条连接的生命周期都在 [`handle_client`] 里：认证前只放行 `Auth`，
//! 认证成功后把发送端交给 [`Hub`] 登记；之后每条请求都回一帧
//! [`HostFrame::Response`]（按 `request_id` 归属），推送走 [`HostFrame::Event`]。
//!
//! 线程事件只发给 `ThreadOpen` 订阅过该线程的连接；shell 事件（线程列表 / 项目 /
//! agent / 客户端）发给所有已认证连接。发送队列有界，慢连接直接被摘除，
//! 由客户端重连 + 快照自愈，不再静默丢消息。

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use acp_runtime::SessionInput;
use acp_types::ConfigOptionChoice;
use aacode_contracts::{
    ClientFrame, ClientMessage, HostFrame, HostMessage, Project, ResponseResult,
};
use aacode_worktree::{create_linked_worktree, repository_summary};
use axum::{
    extract::{
        ConnectInfo, State, WebSocketUpgrade,
        ws::{Message as WsMessage, WebSocket},
    },
    response::Response,
};
use futures::{SinkExt, StreamExt};
use tokio::sync::{broadcast, mpsc};

use crate::auth::AuthAttempt;
use aacode_rpc::Hub;
use crate::state::{ServerState, broadcast_agents, spawn_agent_refresh};

pub(crate) async fn ws_upgrade(
    ws: WebSocketUpgrade,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(state): State<Arc<ServerState>>,
) -> Response {
    ws.on_upgrade(move |socket| handle_client(socket, state, peer))
}

/// 未认证连接的自有发送端：登记进 hub 之前靠它回认证结果 / 未认证错误。
type LocalSender = mpsc::Sender<HostFrame>;

async fn handle_client(
    websocket: WebSocket,
    state: Arc<ServerState>,
    peer: SocketAddr,
) {
    let (mut writer, mut reader) = websocket.split();
    // 认证后的客户端身份（广播的 origin、撤销断连都认它）；None = 还没认证。
    let mut client_id: Option<String> = None;
    // 认证后由 hub 接管发送端；None 时用 local 自己发。
    let mut connection: Option<u64> = None;
    // 本次连接的默认 cwd：客户端同设备时给它自己的目录，否则 server 启动目录。
    let mut preferred_cwd = state.cwd.clone();
    // 发送队列：有界（见 `Hub::channel`），认证后所有权交给 hub。
    let (tx, mut rx) = Hub::channel();
    let mut local: Option<LocalSender> = Some(tx);
    let mut revocations = state.auth.revocations();

    loop {
        tokio::select! {
            // 被撤销的客户端即使连接还在也要断开（R4）。
            revoked = revocations.recv() => match revoked {
                Ok(revoked) => {
                    if client_id.as_deref() == Some(revoked.as_str()) {
                        // 先把已排队的应答写完（撤销请求自己的应答就在里面），再断开。
                        while let Ok(frame) = rx.try_recv() {
                            let _ = writer
                                .send(WsMessage::Text(frame.to_json().into()))
                                .await;
                        }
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
                let Some(ClientFrame { request_id, message }) = ClientFrame::from_json(&text)
                    else { continue };
                match message {
                    // 一条连接只认证一次：重复认证不会刷新凭据，也不该再消耗配对码。
                    ClientMessage::Auth { .. } if connection.is_some() => {
                        respond(&state, connection, &local, request_id, ResponseResult::Ack);
                    }
                    ClientMessage::Auth { credential, client, cwd } => {
                        // 三条入口：本机引导凭据 → 已登记凭据 → 一次性配对码。
                        let AuthAttempt { outcome, renewed_code } =
                            state.auth.authenticate(&credential, &client, peer);
                        match outcome {
                            Ok(session) => {
                                preferred_cwd = cwd
                                    .map(PathBuf::from)
                                    .filter(|path| path.is_absolute() && path.is_dir())
                                    .unwrap_or_else(|| state.cwd.clone());
                                client_id = Some(session.client_id.clone());
                                // 认证成功才登记：未认证连接收不到任何推送。
                                let id = state.hub.register(local.take().expect("认证前应持有本地发送端"));
                                connection = Some(id);
                                respond(&state, connection, &local, request_id, ResponseResult::Ok {
                                    message: HostMessage::AuthResult {
                                        ok: true,
                                        reason: None,
                                        client_id: Some(session.client_id),
                                        client_token: Some(session.client_token),
                                        default_cwd: preferred_cwd.to_string_lossy().into_owned(),
                                    },
                                });
                            }
                            Err(reason) => {
                                respond(&state, connection, &local, request_id, ResponseResult::Ok {
                                    message: HostMessage::AuthResult {
                                        ok: false,
                                        reason: Some(reason),
                                        client_id: None,
                                        client_token: None,
                                        default_cwd: preferred_cwd.to_string_lossy().into_owned(),
                                    },
                                });
                            }
                        }
                        if let Some(code) = renewed_code {
                            // 配对码用掉/失效即换新：新码只出现在终端里。
                            eprintln!("新配对码: {code}（一次性，10 分钟内有效）");
                        }
                    }
                    _message if connection.is_none() => {
                        respond(&state, connection, &local, request_id, ResponseResult::Error {
                            message: "未认证".into(),
                        });
                    }
                    message => {
                        let id = connection.expect("已认证连接必须有 hub 登记号");
                        // `None` = 分支已经自己发过应答（ThreadOpen 要「先快照后重放」的顺序）。
                        if let Some(result) =
                            dispatch(&state, id, client_id.as_deref(), request_id, message).await
                        {
                            let _ = state.hub.send(id, HostFrame::Response { request_id, result });
                        }
                    }
                }
            }
            frame = rx.recv() => {
                let Some(frame) = frame else {
                    // hub 丢掉了这个连接（慢 / server 退出），写不出去了。
                    break;
                };
                // 写失败 = 对端已断开，按关闭处理（照常走下面的退订）。
                if writer.send(WsMessage::Text(frame.to_json().into())).await.is_err() {
                    break;
                }
            }
        }
    }
    if let Some(id) = connection {
        state.hub.unregister(id);
    }
}

/// 回一帧应答：已登记走 hub（顺带发现连接已被摘除），未登记只能用本地发送端。
fn respond(
    state: &ServerState,
    connection: Option<u64>,
    local: &Option<LocalSender>,
    request_id: u64,
    result: ResponseResult,
) {
    let frame = HostFrame::Response { request_id, result };
    match connection {
        Some(id) => {
            let _ = state.hub.send(id, frame);
        }
        None => {
            if let Some(local) = local {
                let _ = local.try_send(frame);
            }
        }
    }
}

/// 分发一条已认证请求。返回 `None` 表示分支自己发了应答。
async fn dispatch(
    state: &Arc<ServerState>,
    connection: u64,
    client_id: Option<&str>,
    request_id: u64,
    message: ClientMessage,
) -> Option<ResponseResult> {
    use ResponseResult::{Ack, Error, Ok as OkResponse};

    let error = |message: String| Some(Error { message });

    Some(match message {
        // Auth 在上面已经处理过；这里不可能出现。
        ClientMessage::Auth { .. } => Ack,
        ClientMessage::ClientList => OkResponse {
            message: HostMessage::ClientsListed {
                clients: state.auth.clients(),
            },
        },
        ClientMessage::ClientRevoke { client_id: target } => {
            // 撤销会通知该客户端的现有连接断开；其它客户端不受影响（R4）。
            match state.auth.revoke(&target) {
                Ok(clients) => OkResponse {
                    message: HostMessage::ClientsListed { clients },
                },
                Err(message) => Error { message },
            }
        }
        ClientMessage::AgentList => {
            // 先回当前快照（可能是启动时探测的旧结果），再后台刷新；
            // 探测有变化时会广播一个 revision 更大的列表。
            let snapshot = state.agents.snapshot();
            spawn_agent_refresh(state);
            OkResponse {
                message: HostMessage::Agents {
                    agents: snapshot.agents,
                    revision: snapshot.revision,
                },
            }
        }
        ClientMessage::AgentAdd { command, args, name } => {
            match state.agents.add_local(command, args, name) {
                Ok(changed) => {
                    broadcast_agents(state, changed);
                    spawn_agent_refresh(state);
                    Ack
                }
                Err(message) => Error { message },
            }
        }
        ClientMessage::AgentProviderInstancesSet { instances } => {
            // 全量替换：校验 + 写回 settings.jsonc，然后整体广播。
            match state.agents.set(instances) {
                Ok(changed) => {
                    broadcast_agents(state, changed);
                    // registry 索引可能还没拉过：后台补齐后可能新增可启动条目。
                    spawn_agent_refresh(state);
                    Ack
                }
                Err(message) => Error { message },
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
                Ok(capabilities) => OkResponse {
                    message: HostMessage::CapabilitiesResult { agent, capabilities },
                },
                Err(message) => Error { message },
            }
        }
        ClientMessage::ThreadFork { agent, parent_thread_id } => {
            let capabilities = match state.agents.capabilities(&agent).await {
                Ok(capabilities) => capabilities,
                Err(message) => return Some(Error { message }),
            };
            if !capabilities.capabilities.fork {
                return Some(Error {
                    message: format!("agent {agent} 不支持 session/fork"),
                });
            }
            // 客户端传的是我们内部 thread id；ACP fork 要的是 agent 的 id。
            let parent = match state.threads.summary(&parent_thread_id).await {
                Some(summary) => summary,
                None => {
                    return Some(Error {
                        message: format!("未知会话: {parent_thread_id}"),
                    });
                }
            };
            let parent_agent_id = match parent.agent_session_id.clone() {
                Some(id) => id,
                None => {
                    return Some(Error {
                        message: format!("会话 {parent_thread_id} 还没连上 agent，无法 fork"),
                    });
                }
            };
            // fork 继承父会话的工作目录。
            let id = match state
                .threads
                .create_fork(&agent, parent_agent_id, parent.project_id.clone(), PathBuf::from(&parent.cwd))
                .await
            {
                Ok(id) => id,
                Err(message) => return Some(Error { message }),
            };
            let summary = match state.threads.summary(&id).await {
                Some(summary) => summary,
                None => return Some(Error { message: "缺失会话元信息".into() }),
            };
            state.hub.publish_shell(HostMessage::ThreadCreated {
                thread_id: id,
                origin: client_id.map(str::to_owned),
                summary,
            });
            Ack
        }
        ClientMessage::AgentListSessions { agents } => match state.agents.list_sessions(&agents).await {
            Ok(sessions) => OkResponse {
                message: HostMessage::AgentSessions { sessions },
            },
            Err(message) => Error { message },
        },
        ClientMessage::ThreadImport { selections } => {
            let resolved = match state.agents.resolve_import(&selections).await {
                Ok(resolved) => resolved,
                Err(message) => return Some(Error { message }),
            };
            let mut imported = Vec::new();
            for item in resolved {
                let (project, created, sequence) = match state.projects.ensure(&item.session.cwd) {
                    Ok(result) => result,
                    Err(message) => return Some(Error { message }),
                };
                if created {
                    state.hub.publish_shell(HostMessage::ProjectAdded {
                        project: with_repository(project.clone()).await,
                        origin: client_id.map(str::to_owned),
                        sequence,
                    });
                }
                let id = state
                    .threads
                    .import(
                        &item.agent,
                        item.session.id.clone(),
                        PathBuf::from(&item.session.cwd),
                        item.session.title.clone(),
                        item.session.updated_at.clone(),
                        &project.id,
                    )
                    .await;
                let summary = match state.threads.summary(&id).await {
                    Some(summary) => summary,
                    None => return Some(Error { message: "缺失会话元信息".into() }),
                };
                state.hub.publish_shell(HostMessage::ThreadCreated {
                    thread_id: id.clone(),
                    origin: client_id.map(str::to_owned),
                    summary,
                });
                imported.push(acp_types::ImportedThread {
                    agent: item.agent,
                    agent_session_id: item.session.id,
                    thread_id: id,
                    cwd: item.session.cwd,
                    title: item.session.title,
                });
            }
            OkResponse {
                message: HostMessage::ThreadsImported { threads: imported },
            }
        }
        ClientMessage::ThreadList => OkResponse {
            message: HostMessage::ThreadListed {
                threads: state.threads.list().await,
            },
        },
        ClientMessage::ThreadOpen { thread_id } => {
            // 顺序固定：先订阅（不漏后续事件）→ 取快照 → 回快照 → 再连 agent。
            // 连 agent 之后重放的条目序号都大于快照序号，客户端按序追平即可。
            state.hub.subscribe(connection, &thread_id);
            let (entries, sequence) = state.threads.snapshot(&thread_id);
            let _ = state.hub.send(connection, HostFrame::Response {
                request_id,
                result: OkResponse {
                    message: HostMessage::ThreadEntries {
                        thread_id: thread_id.clone(),
                        entries,
                        sequence,
                    },
                },
            });
            let _ = state.threads.handle(&thread_id).await;
            state.threads.replay_config_options(&thread_id);
            return None;
        }
        ClientMessage::ProjectList { after_sequence } => {
            let sequence = state.projects.sequence();
            // 客户端已有同等或更新的版本 → 不发快照，靠增量续传。
            if after_sequence.is_some_and(|known| known >= sequence) {
                Ack
            } else {
                // 仓库摘要每次下发前重算（分支/worktree 会变，不落盘）。
                let mut projects = state.projects.list();
                for project in projects.iter_mut() {
                    project.repository = repository_summary(Path::new(&project.path)).await;
                }
                let threads = state.threads.list().await;
                let mut recent: Vec<(u64, String)> = Vec::new();
                for thread in threads {
                    if let (Some(id), Ok(activity)) = (
                        thread.project_id.clone(),
                        thread.thread_id.trim_start_matches('s').parse::<u64>(),
                    ) {
                        recent.push((activity, id));
                    }
                }
                recent.sort_by(|a, b| b.0.cmp(&a.0));
                let mut seen = std::collections::HashSet::new();
                let recent: Vec<String> = recent
                    .into_iter()
                    .filter_map(|(_, id)| seen.insert(id.clone()).then_some(id))
                    .collect();
                OkResponse {
                    message: HostMessage::Projects {
                        projects,
                        recent,
                        sequence,
                    },
                }
            }
        }
        ClientMessage::ProjectAdd { path, title } => match state.projects.add(&path, title) {
            Ok((project, sequence)) => {
                state.hub.publish_shell(HostMessage::ProjectAdded {
                    project: with_repository(project).await,
                    origin: client_id.map(str::to_owned),
                    sequence,
                });
                Ack
            }
            Err(message) => Error { message },
        },
        ClientMessage::ProjectUpdate { id, title } => match state.projects.update(&id, title) {
            Ok((project, sequence)) => {
                state.hub.publish_shell(HostMessage::ProjectAdded {
                    project: with_repository(project).await,
                    origin: client_id.map(str::to_owned),
                    sequence,
                });
                Ack
            }
            Err(message) => Error { message },
        },
        ClientMessage::WorktreeCreate { project_id, name, base_branch } => {
            let Some(source) = state.projects.get(&project_id) else {
                return error(format!("未知项目: {project_id}"));
            };
            let worktree = match create_linked_worktree(&source.path, &name, &base_branch).await {
                Ok(path) => path,
                Err(message) => return Some(Error { message }),
            };
            let title = name.trim().to_owned();
            match state.projects.add(&worktree.to_string_lossy(), Some(title)) {
                Ok((project, sequence)) => {
                    let project = with_repository(project).await;
                    // 其他客户端靠 ProjectAdded 更新项目表；发起方另收
                    // WorktreeCreated 切过去并新建会话（同连接顺序确定）。
                    state.hub.publish_shell(HostMessage::ProjectAdded {
                        project: project.clone(),
                        origin: client_id.map(str::to_owned),
                        sequence,
                    });
                    OkResponse {
                        message: HostMessage::WorktreeCreated { project, sequence },
                    }
                }
                Err(message) => Error { message },
            }
        }
        ClientMessage::ProjectRemove { id } => match state.projects.remove(&id) {
            Ok(sequence) => {
                state.hub.publish_shell(HostMessage::ProjectRemoved {
                    project_id: id,
                    origin: client_id.map(str::to_owned),
                    sequence,
                });
                Ack
            }
            Err(message) => Error { message },
        },
        ClientMessage::ProjectBrowse { path } => match state.projects.browse(&path) {
            Ok((entries, truncated)) => OkResponse {
                message: HostMessage::ProjectEntries { entries, truncated },
            },
            Err(message) => Error { message },
        },
        ClientMessage::ThreadNew { agent, project_id, model } => {
            // cwd 从项目取，客户端不给裸路径。
            let Some(project) = state.projects.get(&project_id) else {
                return error(format!("未知项目: {project_id}"));
            };
            let cwd = PathBuf::from(&project.path);
            let id = match state.threads.create(&agent, &project.id, cwd, model).await {
                Ok(id) => id,
                Err(message) => return Some(Error { message }),
            };
            let summary = match state.threads.summary(&id).await {
                Some(summary) => summary,
                None => return Some(Error { message: "缺失会话元信息".into() }),
            };
            state.hub.publish_shell(HostMessage::ThreadCreated {
                thread_id: id,
                origin: client_id.map(str::to_owned),
                summary,
            });
            Ack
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
            Ack
        }
        ClientMessage::ThreadClose { thread_id } => {
            // drop handle（关闭 input_tx/decision_tx）→ session loop 退出 →
            // terminal settlement 在 session task 里完成。
            state.threads.remove(&thread_id).await;
            state.hub.unsubscribe(connection, &thread_id);
            Ack
        }
        ClientMessage::ConfigOptionSelect { thread_id, config_id, value } => {
            if let Some(handle) = state.threads.handle(&thread_id).await {
                let _ = handle.config_tx.send(ConfigOptionChoice { config_id, value });
            }
            Ack
        }
        ClientMessage::Cancel { thread_id } => {
            if let Some(handle) = state.threads.handle(&thread_id).await {
                let _ = handle.cancel_tx.send(());
            }
            Ack
        }
        ClientMessage::PermissionDecision { thread_id, decision } => {
            if let Some(handle) = state.threads.handle(&thread_id).await {
                let _ = handle.permission_tx.send(decision);
            }
            Ack
        }
        ClientMessage::ElicitationDecision { thread_id, decision } => {
            if let Some(handle) = state.threads.handle(&thread_id).await {
                let _ = handle.elicitation_tx.send(decision);
            }
            Ack
        }
    })
}

/// 探测项目所在仓库并补上摘要（下发前调用；不在 git 仓库内则为 None）。
async fn with_repository(project: Project) -> Project {
    let mut project = project;
    project.repository = repository_summary(Path::new(&project.path)).await;
    project
}
