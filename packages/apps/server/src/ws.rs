//! WebSocket 连接：升级、认证、方法分发、按流订阅推送（协议 v4）。
//!
//! 一条连接的生命周期都在 [`handle_client`] 里：认证前只放行 `Auth`，认证成功后把
//! 发送端交给 [`Hub`] 登记；之后一元方法回 [`ServerFrame::Response`]（按 `request_id`
//! 归属），订阅方法回 [`ServerFrame::Stream`]（`request_id` 就是流 id）。
//!
//! 订阅是两段式的：`hub.subscribe` 先进缓冲（此时实时事件积压），再准备历史
//! （快照或按游标重放）并 `hub.flush` 一次放进队列——客户端看到的顺序永远是
//! 「快照 → 重放 → 实时」。发送队列有界，慢连接直接被摘除，由客户端重连 +
//! 新订阅的快照自愈，不再静默丢消息。

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use acp_runtime::SessionInput;
use aacode_contracts::{
    AgentAddRequest, AgentCapabilities, AgentListSessionsRequest, AgentProviderInstancesSetRequest,
    AuthRequest, CancelRequest, CapabilitiesRequest, ClientMethod, ClientRequest,
    ClientRevokeRequest, ConfigOptionSetRequest, ElicitationDecideRequest,
    FavoriteModelsSetRequest, NewThreadAndPromptRequest, SettingsGetRequest, SettingsSetRequest,
    PermissionDecideRequest, Project, ProjectAddRequest, ProjectBrowseRequest, ProjectEntries,
    ProjectRemoveRequest, ProjectUpdateRequest, PromptRequest, ResourceKind, ResponseError,
    ResponseResult, ResponseValue, ServerConfigItem, ServerFrame, ShellEvent, ShellSnapshot,
    ShellStreamItem, StreamItem, SubscribeShellRequest, SubscribeThreadRequest, ThreadCloseRequest,
    ThreadCreated,
    ThreadForkRequest, ThreadImportRequest, ThreadLocation, ThreadContinueRequest, ThreadNewRequest,
    ThreadSetTitleRequest,
    ThreadSnapshot, ThreadStreamItem, ThreadTitleChanged, UnsubscribeRequest, WorktreeCreateRequest,
    WorktreeCreated,
};
use aacode_rpc::{Hub, StreamScope, can_resume_shell, can_resume_thread};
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
use crate::state::{
    ServerState, publish_agents, publish_project, publish_settings, publish_shell,
    publish_thread_shell, server_config_snapshot, spawn_agent_refresh,
};

pub(crate) async fn ws_upgrade(
    ws: WebSocketUpgrade,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(state): State<Arc<ServerState>>,
) -> Response {
    ws.on_upgrade(move |socket| handle_client(socket, state, peer))
}

/// 未认证连接的自有发送端：登记进 hub 之前靠它回认证结果 / 未认证错误。
type LocalSender = mpsc::Sender<ServerFrame>;

async fn handle_client(websocket: WebSocket, state: Arc<ServerState>, peer: SocketAddr) {
    let (mut writer, mut reader) = websocket.split();
    // 认证后的客户端身份（撤销断连认它）；None = 还没认证。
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
                let Some(ClientRequest { request_id, method }) = ClientRequest::from_json(&text)
                    else { continue };
                match method {
                    // 一条连接只认证一次：重复认证不会刷新凭据，也不该再消耗配对码。
                    ClientMethod::Auth(_) if connection.is_some() => {
                        respond(&state, connection, &local, request_id, ResponseResult::Ack);
                    }
                    ClientMethod::Auth(AuthRequest {
                        credential,
                        client,
                        cwd,
                    }) => {
                        // 三条入口：本机引导凭据 → 已登记凭据 → 一次性配对码。
                        let AuthAttempt { outcome, renewed_code } =
                            state.auth.authenticate(&credential, &client, peer);
                        let (value, registered) = match outcome {
                            Ok(session) => {
                                preferred_cwd = cwd
                                    .map(PathBuf::from)
                                    .filter(|path| path.is_absolute() && path.is_dir())
                                    .unwrap_or_else(|| state.cwd.clone());
                                client_id = Some(session.client_id.clone());
                                (
                                    aacode_contracts::AuthResult {
                                        ok: true,
                                        reason: None,
                                        client_id: Some(session.client_id),
                                        client_token: Some(session.client_token),
                                        default_cwd: preferred_cwd.to_string_lossy().into_owned(),
                                    },
                                    true,
                                )
                            }
                            Err(reason) => (
                                aacode_contracts::AuthResult {
                                    ok: false,
                                    reason: Some(reason),
                                    client_id: None,
                                    client_token: None,
                                    default_cwd: preferred_cwd.to_string_lossy().into_owned(),
                                },
                                false,
                            ),
                        };
                        if registered {
                            // 认证成功才登记：未认证连接订阅不到任何流。
                            let id = state
                                .hub
                                .register(local.take().expect("认证前应持有本地发送端"));
                            connection = Some(id);
                            respond(
                                &state,
                                connection,
                                &local,
                                request_id,
                                ResponseResult::Ok {
                                    value: ResponseValue::Auth(value),
                                },
                            );
                        } else {
                            respond(
                                &state,
                                connection,
                                &local,
                                request_id,
                                ResponseResult::Ok {
                                    value: ResponseValue::Auth(value),
                                },
                            );
                        }
                        if let Some(code) = renewed_code {
                            // 配对码用掉/失效即换新：新码只出现在终端里。
                            eprintln!("新配对码: {code}（一次性，10 分钟内有效）");
                        }
                    }
                    _method if connection.is_none() => {
                        respond(
                            &state,
                            connection,
                            &local,
                            request_id,
                            ResponseResult::Error(ResponseError::Unauthenticated),
                        );
                    }
                    method => {
                        let id = connection.expect("已认证连接必须有 hub 登记号");
                        // `None` = 订阅分支自己发了流项（先缓冲，再 flush 历史）。
                        if let Some(result) = dispatch(&state, id, request_id, method).await {
                            let _ = state.hub.send(
                                id,
                                ServerFrame::Response {
                                    request_id,
                                    result,
                                },
                            );
                        }
                    }
                }
            }
            frame = rx.recv() => {
                let Some(frame) = frame else {
                    // hub 丢掉了这个连接（慢 / server 退出），写不出去了。
                    break;
                };
                // 写失败 = 对端已断开，按关闭处理（照常走下面的 unregister）。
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
    let frame = ServerFrame::Response {
        request_id,
        result,
    };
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

/// 分发一条已认证方法。返回 `None` 表示订阅分支自己发了流项。
async fn dispatch(
    state: &Arc<ServerState>,
    connection: u64,
    request_id: u64,
    method: ClientMethod,
) -> Option<ResponseResult> {
    use ResponseResult::{Ack, Error, Ok as OkResponse};

    // 分发边界上只分类能确定语义的两种；store 给的理由随 `Rejected` 带出去。
    let not_found = |resource: ResourceKind, id: String| {
        Some(Error(ResponseError::NotFound { resource, id }))
    };

    Some(match method {
        // Auth 在上面已经处理过；这里不可能出现。
        ClientMethod::Auth(_) => Ack,

        // —— 流 ——
        ClientMethod::SubscribeShell(SubscribeShellRequest {
            after_sequence,
            request_completion_marker,
        }) => {
            subscribe_shell(
                state,
                connection,
                request_id,
                after_sequence,
                request_completion_marker.unwrap_or(false),
            )
            .await;
            return None;
        }
        ClientMethod::SubscribeThread(SubscribeThreadRequest {
            thread_id,
            after_sequence,
            request_completion_marker,
        }) => {
            subscribe_thread(
                state,
                connection,
                request_id,
                &thread_id,
                after_sequence,
                request_completion_marker.unwrap_or(false),
            )
            .await;
            return None;
        }
        ClientMethod::SubscribeServerConfig => {
            // 对齐 t3code：订阅先发整份 `Snapshot` 作基准，之后每次变化再推一项对应事件。
            let item = server_config_snapshot(state);
            if state
                .hub
                .subscribe(connection, request_id, StreamScope::ServerConfig)
            {
                state
                    .hub
                    .flush(connection, request_id, 0, vec![StreamItem::ServerConfig(item)]);
            }
            return None;
        }
        ClientMethod::Unsubscribe(UnsubscribeRequest { stream }) => {
            state.hub.unsubscribe(connection, stream);
            Ack
        }

        ClientMethod::ClientList => OkResponse {
            value: ResponseValue::Clients(state.auth.clients()),
        },
        ClientMethod::ClientRevoke(ClientRevokeRequest { client_id: target }) => {
            // 撤销会通知该客户端的现有连接断开；其它客户端不受影响（R4）。
            match state.auth.revoke(&target) {
                Ok(clients) => OkResponse {
                    value: ResponseValue::Clients(clients),
                },
                Err(message) => Error(ResponseError::rejected(message)),
            }
        }
        ClientMethod::AgentList => {
            // 先回当前列表（可能是启动时探测的旧结果），再后台刷新；
            // 探测有变化时会沿 server 配置流推一份 `agent_provider_statuses`。
            // 应答只是拷贝：客户端不要用它覆盖投影（配置流才是权威来源）。
            let agents = state.agents.list();
            spawn_agent_refresh(state);
            OkResponse {
                value: ResponseValue::Agents(agents),
            }
        }
        ClientMethod::AgentAdd(AgentAddRequest {
            command,
            args,
            name,
        }) => {
            match state.agents.add_custom(command, args, name) {
                Ok(changed) => {
                    publish_agents(state, changed);
                    spawn_agent_refresh(state);
                    Ack
                }
                Err(message) => Error(ResponseError::rejected(message)),
            }
        }
        ClientMethod::AgentProviderInstancesSet(AgentProviderInstancesSetRequest { instances }) => {
            // 全量替换：校验 + 写回 settings.jsonc，然后整体广播。
            match state.agents.set(instances) {
                Ok(changed) => {
                    publish_agents(state, changed);
                    // registry 索引可能还没拉过：后台补齐后可能新增可启动条目。
                    spawn_agent_refresh(state);
                    Ack
                }
                Err(message) => Error(ResponseError::rejected(message)),
            }
        }
        ClientMethod::FavoriteModelsSet(FavoriteModelsSetRequest { favorites }) => {
            // 快捷方法：转发到通用 patch 的写回逻辑（校验 + 写盘 + 广播一致）。
            let patch = serde_json::json!({ "agent_favorite_models": favorites });
            match crate::settings::apply_patch(&patch) {
                Ok(()) => {
                    if let Ok(fresh) = crate::settings::load()
                        && let Ok(mut settings) = state.settings.write()
                    {
                        *settings = fresh;
                    }
                    publish_settings(state);
                    Ack
                }
                Err(message) => Error(ResponseError::rejected(message)),
            }
        }
        ClientMethod::SettingsGet(SettingsGetRequest { keys }) => {
            let settings = state.settings.read().expect("settings 锁被污染");
            let mut result = serde_json::Map::new();
            if keys.is_empty() {
                result.insert(
                    "agent_default_models".to_owned(),
                    serde_json::to_value(&settings.default_models).unwrap_or_default(),
                );
                result.insert(
                    "agent_favorite_models".to_owned(),
                    serde_json::to_value(&settings.favorites).unwrap_or_default(),
                );
            } else {
                for key in keys {
                    match key.as_str() {
                        "agent_default_models" => {
                            result.insert(key, serde_json::to_value(&settings.default_models).unwrap_or_default());
                        }
                        "agent_favorite_models" => {
                            result.insert(key, serde_json::to_value(&settings.favorites).unwrap_or_default());
                        }
                        _ => {} // 未知键不返回（client 键不归 server）
                    }
                }
            }
            OkResponse {
                value: ResponseValue::Settings(serde_json::Value::Object(result)),
            }
        }
        ClientMethod::SettingsSet(SettingsSetRequest { patch }) => {
            // 通用 server 设置 patch：只接受 server 权威键，写盘成功后整份广播。
            match crate::settings::apply_patch(&patch) {
                Ok(()) => {
                    if let Ok(fresh) = crate::settings::load()
                        && let Ok(mut settings) = state.settings.write()
                    {
                        *settings = fresh;
                    }
                    publish_settings(state);
                    Ack
                }
                Err(message) => Error(ResponseError::rejected(message)),
            }
        }
        ClientMethod::Capabilities(CapabilitiesRequest { agent }) => {
            // 走缓存：命中（签名一致 + TTL 内）直接回，否则 probe 并写回。
            // 模型列表只来自 agent 自己的 configOptions（严格 ACP），不用 manifest 兜底。
            let result = match state.agents.spec(&agent) {
                Ok(spec) => state.capabilities.get(&agent, &spec).await,
                Err(error) => Err(error),
            };
            match result {
                Ok(capabilities) => OkResponse {
                    value: ResponseValue::Capabilities(AgentCapabilities {
                        agent,
                        capabilities,
                    }),
                },
                Err(message) => Error(ResponseError::rejected(message)),
            }
        }
        ClientMethod::ThreadFork(ThreadForkRequest {
            agent,
            parent_thread_id,
        }) => {
            let capabilities = match state.agents.capabilities(&agent).await {
                Ok(capabilities) => capabilities,
                Err(message) => return Some(Error(ResponseError::rejected(message))),
            };
            if !capabilities.initialize_response.capabilities().session().fork() {
                return Some(Error(ResponseError::Unsupported {
                    detail: format!("agent {agent} 不支持 session/fork"),
                }));
            }
            // 客户端传的是我们内部 thread id；ACP fork 要的是 agent 的 id。
            let parent = match state.threads.summary(&parent_thread_id) {
                Some(summary) => summary,
                None => return not_found(ResourceKind::Thread, parent_thread_id.clone()),
            };
            if parent.session_id.is_none() {
                return Some(Error(ResponseError::Unsupported {
                    detail: format!("会话 {parent_thread_id} 还没连上 agent，无法 fork"),
                }));
            }
            let id = match state
                .threads
                .create_fork(&agent, &parent)
                .await
            {
                Ok(id) => id,
                Err(message) => return Some(Error(ResponseError::rejected(message))),
            };
            let thread = match state.threads.summary(&id) {
                Some(thread) => thread,
                None => {
                    return Some(Error(ResponseError::Internal {
                        detail: "缺失会话元信息".to_owned(),
                    }));
                }
            };
            publish_thread_shell(state, thread.clone());
            OkResponse {
                value: ResponseValue::ThreadCreated(ThreadCreated {
                    thread_id: id,
                    thread,
                }),
            }
        }
        ClientMethod::AgentListSessions(AgentListSessionsRequest { agents }) => match state
            .agents
            .list_sessions(&agents)
            .await
        {
            Ok(sessions) => OkResponse {
                value: ResponseValue::AgentSessions(sessions),
            },
            Err(message) => Error(ResponseError::rejected(message)),
        },
        ClientMethod::ThreadImport(ThreadImportRequest { selections }) => {
            let resolved = match state.agents.resolve_import(&selections).await {
                Ok(resolved) => resolved,
                Err(message) => return Some(Error(ResponseError::rejected(message))),
            };
            let mut imported = Vec::new();
            for item in resolved {
                let (project, changed) = match state.projects.ensure(&item.session.cwd) {
                    Ok(result) => result,
                    Err(message) => return Some(Error(ResponseError::rejected(message))),
                };
                if changed {
                    publish_project(state, project.clone()).await;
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
                let thread = match state.threads.summary(&id) {
                    Some(thread) => thread,
                    None => {
                    return Some(Error(ResponseError::Internal {
                        detail: "缺失会话元信息".to_owned(),
                    }));
                }
                };
                publish_thread_shell(state, thread);
                imported.push(acp_types::ImportedThread {
                    agent: item.agent,
                    agent_session_id: item.session.id,
                    thread_id: id,
                    cwd: item.session.cwd,
                    title: item.session.title,
                });
            }
            OkResponse {
                value: ResponseValue::Imported(imported),
            }
        }
        ClientMethod::ThreadList => OkResponse {
            value: ResponseValue::Threads(state.threads.list()),
        },
        ClientMethod::ProjectList => OkResponse {
            // picker 用：**全部**登记过的项目（含已移出侧边栏的），
            // 客户端自己减去当前打开的项目就是「Recently Opened」。
            value: ResponseValue::Projects(with_repositories(state.projects.list()).await),
        },
        ClientMethod::ProjectAdd(ProjectAddRequest { path, title }) => match state.projects.add(&path, title) {
            Ok(project) => {
                publish_project(state, project).await;
                Ack
            }
            Err(message) => Error(ResponseError::rejected(message)),
        },
        ClientMethod::ProjectUpdate(ProjectUpdateRequest { id, title }) => match state.projects.update(&id, title) {
            Ok(project) => {
                publish_project(state, project).await;
                Ack
            }
            Err(message) => Error(ResponseError::rejected(message)),
        },
        ClientMethod::WorktreeCreate(WorktreeCreateRequest {
            project_id,
            name,
            base_branch,
        }) => {
            let Some(source) = state.projects.get(&project_id) else {
                return not_found(ResourceKind::Project, project_id);
            };
            let worktree = match create_linked_worktree(&source.path, &name, &base_branch).await {
                Ok(path) => path,
                Err(message) => return Some(Error(ResponseError::rejected(message))),
            };
            let title = name.trim().to_owned();
            match state.projects.add(&worktree.to_string_lossy(), Some(title)) {
                Ok(project) => {
                    // 其它客户端靠壳流里的 project.updated 更新项目表；发起方拿应答
                    // 切过去并新建会话（应答只发给它，天然就是 origin）。
                    publish_project(state, project.clone()).await;
                    OkResponse {
                        value: ResponseValue::WorktreeCreated(WorktreeCreated { project }),
                    }
                }
                Err(message) => Error(ResponseError::rejected(message)),
            }
        }
        ClientMethod::ProjectRemove(ProjectRemoveRequest { id }) => match state.projects.close(&id) {
            Ok(()) => {
                publish_shell(state, ShellEvent::ProjectRemoved { project_id: id });
                Ack
            }
            Err(message) => Error(ResponseError::rejected(message)),
        },
        ClientMethod::ProjectBrowse(ProjectBrowseRequest { path }) => match state.projects.browse(&path) {
            Ok((entries, truncated)) => OkResponse {
                value: ResponseValue::ProjectEntries(ProjectEntries {
                    entries,
                    truncated,
                }),
            },
            Err(message) => Error(ResponseError::rejected(message)),
        },
        ClientMethod::ThreadNew(ThreadNewRequest {
            agent,
            project_id,
            model,
        }) => {
            // cwd 从项目取，客户端不给裸路径。
            let Some(project) = state.projects.get(&project_id) else {
                return not_found(ResourceKind::Project, project_id);
            };
            let cwd = PathBuf::from(&project.path);
            // 显式选择优先；没选就用设置里该 agent 的默认模型。它只是会话 model
            // 字段的初值，真正生效在 `session/new` 拿到 config options 之后。
            let model = {
                let default = state
                    .settings
                    .read()
                    .expect("settings 锁")
                    .default_model(&agent)
                    .map(str::to_owned);
                model.or(default)
            };
            let id = match state.threads.create(&agent, &project.id, cwd, model, None).await {
                Ok(id) => id,
                Err(message) => return Some(Error(ResponseError::rejected(message))),
            };
            let thread = match state.threads.summary(&id) {
                Some(thread) => thread,
                None => {
                    return Some(Error(ResponseError::Internal {
                        detail: "缺失会话元信息".to_owned(),
                    }));
                }
            };
            publish_thread_shell(state, thread.clone());
            OkResponse {
                value: ResponseValue::ThreadCreated(ThreadCreated {
                    thread_id: id,
                    thread,
                }),
            }
        }
        ClientMethod::NewThreadAndPrompt(NewThreadAndPromptRequest {
            agent,
            project_id,
            model,
            text,
        }) => {
            // new_and_prompt 是一个动作（对齐 t3code launchThread）：server 从首条 prompt
            // 派生标题，建线程并提交它。
            let Some(project) = state.projects.get(&project_id) else {
                return not_found(ResourceKind::Project, project_id);
            };
            let cwd = PathBuf::from(&project.path);
            let model = {
                let default = state
                    .settings
                    .read()
                    .expect("settings 锁")
                    .default_model(&agent)
                    .map(str::to_owned);
                model.or(default)
            };
            let title = crate::thread_store::title_seed_from_prompt(&text);
            let id = match state
                .threads
                .create(&agent, &project.id, cwd, model, title)
                .await
            {
                Ok(id) => id,
                Err(message) => return Some(Error(ResponseError::rejected(message))),
            };
            let thread = match state.threads.summary(&id) {
                Some(thread) => thread,
                None => return Some(Error(ResponseError::Internal {
                    detail: "缺失会话元信息".to_owned(),
                })),
            };
            publish_thread_shell(state, thread.clone());
            // 首条消息固定 steer；model 已随建线程应用，不再单独 set_config_option。
            if let Some(handle) = state.threads.handle(&id).await {
                let _ = handle.input_tx.send(SessionInput::steer(text));
            }
            OkResponse {
                value: ResponseValue::ThreadCreated(ThreadCreated {
                    thread_id: id,
                    thread,
                }),
            }
        }
        ClientMethod::ThreadContinue(ThreadContinueRequest {
            parent_thread_id,
            agent,
            model,
        }) => {
            // 跨 agent 不换原线程：新建一条线程，父线程的元数据 / 会话 / 条目都不动。
            if state.threads.summary(&parent_thread_id).is_none() {
                return not_found(ResourceKind::Thread, parent_thread_id);
            }
            // 模型语义与 ThreadNew 一致：显式选择优先，否则用该 agent 的默认模型。
            let model = {
                let default = state
                    .settings
                    .read()
                    .expect("settings 锁")
                    .default_model(&agent)
                    .map(str::to_owned);
                model.or(default)
            };
            let id = match state
                .threads
                .create_continued(&parent_thread_id, &agent, model)
                .await
            {
                Ok(id) => id,
                Err(message) => return Some(Error(ResponseError::rejected(message))),
            };
            let thread = match state.threads.summary(&id) {
                Some(thread) => thread,
                None => {
                    return Some(Error(ResponseError::Internal {
                        detail: "缺失会话元信息".to_owned(),
                    }));
                }
            };
            publish_thread_shell(state, thread.clone());
            OkResponse {
                value: ResponseValue::ThreadCreated(ThreadCreated {
                    thread_id: id,
                    thread,
                }),
            }
        }
        ClientMethod::Prompt(PromptRequest {
            thread_id,
            text,
            steer,
            model,
        }) => {
            // t3code：首条 prompt 的标题由 server 从消息文本派生（seedsUntitledThread）。
            state.threads.title_from_first_prompt(&thread_id, &text);
            if let Some(handle) = state.threads.handle(&thread_id).await {
                // 跨 agent 接手的新线程：第一次 prompt 前现读父线程历史、拼上交接
                // 上下文（消费即清）。原线程不被触碰。
                let text = match state.threads.take_pending_context(&thread_id).await {
                    Some(context) => crate::handoff::compose_prompt(&context, &text),
                    None => text,
                };
                let mut input = if steer {
                    SessionInput::steer(text)
                } else {
                    SessionInput::follow_up(text)
                };
                // 同 agent 的草稿模型随这条 prompt 提交：会话循环会先应用再发 prompt。
                if let Some(value) = model {
                    input = input.with_model(acp_types::ConfigOptionChoice {
                        config_id: "model".to_owned(),
                        value: acp_types::ConfigOptionValueChoice::Id { value },
                    });
                }
                let _ = handle.input_tx.send(input);
            }
            Ack
        }
        ClientMethod::ThreadSetTitle(ThreadSetTitleRequest { thread_id, title }) => {
            match state.threads.set_title(&thread_id, title).await {
                // 0009：能力检测、乐观写入与回填/回滚都在 store 里完成；
                // 只有 agent 接受改名才算成功，回滚 / 不支持走错误通道。
                Ok(title) => OkResponse {
                    value: ResponseValue::ThreadTitleChanged(ThreadTitleChanged {
                        thread_id,
                        title,
                    }),
                },
                Err(error) => Error(error),
            }
        }
        ClientMethod::ThreadClose(ThreadCloseRequest { thread_id }) => {
            // 先取元信息：删除后列表里就没有它了，壳流要用它标 location。
            let summary = state.threads.summary(&thread_id);
            // drop handle（关闭 input_tx/decision_tx）→ session loop 退出 →
            // terminal settlement 在 session task 里完成。
            state.threads.remove(&thread_id).await;
            if let Some(thread) = summary {
                publish_shell(
                    state,
                    ShellEvent::ThreadRemoved {
                        location: ThreadLocation::of(&thread),
                        thread_id,
                    },
                );
            }
            Ack
        }
        ClientMethod::ConfigOptionSet(ConfigOptionSetRequest { thread_id, choice }) => {
            if let Some(handle) = state.threads.handle(&thread_id).await {
                let _ = handle.config_tx.send(choice);
            }
            Ack
        }
        ClientMethod::Cancel(CancelRequest { thread_id }) => {
            if let Some(handle) = state.threads.handle(&thread_id).await {
                let _ = handle.cancel_tx.send(());
            }
            Ack
        }
        ClientMethod::PermissionDecide(PermissionDecideRequest {
            thread_id,
            decision,
        }) => {
            if let Some(handle) = state.threads.handle(&thread_id).await {
                let _ = handle.permission_tx.send(decision);
            }
            state.threads.clear_pending(&thread_id);
            Ack
        }
        ClientMethod::ElicitationDecide(ElicitationDecideRequest {
            thread_id,
            decision,
        }) => {
            if let Some(handle) = state.threads.handle(&thread_id).await {
                let _ = handle.elicitation_tx.send(decision);
            }
            state.threads.clear_pending(&thread_id);
            Ack
        }
    })
}

/// 壳快照：项目（含仓库摘要）、活跃/归档线程、agent 列表。
///
/// 先读序号再读状态：中间追加的事件只可能让快照「更新一点」，绝不会缺席
/// （我们的壳事件都是幂等的 upsert/remove，重复应用无害）。
async fn shell_snapshot(state: &Arc<ServerState>) -> ShellSnapshot {
    let snapshot_sequence = state.log.latest_shell_sequence();
    // 只下发侧边栏里打开的项目；移除过（`opened = false`）的留给 `ProjectList` 的
    // 「Recently Opened」列表，不进壳流。
    let projects = with_repositories(state.projects.open_projects()).await;
    let (threads, archived_threads) = split_threads(state.threads.list());
    ShellSnapshot {
        snapshot_sequence,
        projects,
        threads,
        archived_threads,
    }
}

async fn with_repositories(mut projects: Vec<Project>) -> Vec<Project> {
    for project in projects.iter_mut() {
        project.repository = repository_summary(Path::new(&project.path)).await;
    }
    projects
}

fn split_threads(
    threads: Vec<aacode_contracts::ThreadShell>,
) -> (Vec<aacode_contracts::ThreadShell>, Vec<aacode_contracts::ThreadShell>) {
    let mut active = Vec::new();
    let mut archived = Vec::new();
    for thread in threads {
        if thread.archived {
            archived.push(thread);
        } else {
            active.push(thread);
        }
    }
    (active, archived)
}

/// 订阅壳：先进缓冲 → 快照或按游标重放 → 一次 flush。
async fn subscribe_shell(
    state: &Arc<ServerState>,
    connection: u64,
    stream: u64,
    after: Option<u64>,
    request_completion_marker: bool,
) {
    if !state.hub.subscribe(connection, stream, StreamScope::Shell) {
        return;
    }
    let (mut history, through) = match after {
        None => {
            let snapshot = shell_snapshot(state).await;
            let sequence = snapshot.snapshot_sequence;
            (
                vec![StreamItem::Shell(ShellStreamItem::Snapshot { snapshot })],
                sequence,
            )
        }
        Some(after) => {
            let replay = state.log.read_shell_after(after);
            if !can_resume_shell(&replay, after) {
                // 重放不了（缺口 / 已裁剪 / 游标超前）：让客户端重发一次不带游标的订阅。
                state.hub.flush(
                    connection,
                    stream,
                    0,
                    vec![StreamItem::Shell(ShellStreamItem::SnapshotRequired)],
                );
                return;
            }
            (
                replay
                    .items
                    .into_iter()
                    .map(|(sequence, event)| {
                        StreamItem::Shell(ShellStreamItem::from_event(sequence, event))
                    })
                    .collect(),
                replay.head,
            )
        }
    };
    if request_completion_marker {
        history.push(StreamItem::Shell(ShellStreamItem::Synchronized));
    }
    state.hub.flush(connection, stream, through, history);
}

/// 订阅线程：同壳，快照来自线程实体；订阅完再连 agent。
///
/// agent 重放的历史随后以 `event` 到达，序号都大于快照序号，客户端按序追平即可。
async fn subscribe_thread(
    state: &Arc<ServerState>,
    connection: u64,
    stream: u64,
    thread_id: &str,
    after: Option<u64>,
    request_completion_marker: bool,
) {
    if !state
        .hub
        .subscribe(connection, stream, StreamScope::Thread(thread_id.to_owned()))
    {
        return;
    }
    let (mut history, through) = match after {
        None => {
            let (entries, sequence) = state.threads.snapshot(thread_id);
            (
                vec![StreamItem::Thread {
                    thread_id: thread_id.to_owned(),
                    item: ThreadStreamItem::Snapshot {
                        snapshot: ThreadSnapshot {
                            snapshot_sequence: sequence,
                            entries,
                        },
                    },
                }],
                sequence,
            )
        }
        Some(after) => {
            let replay = state.log.read_thread_after(thread_id, after);
            if !can_resume_thread(&replay, after) {
                state.hub.flush(
                    connection,
                    stream,
                    0,
                    vec![StreamItem::Thread {
                        thread_id: thread_id.to_owned(),
                        item: ThreadStreamItem::SnapshotRequired,
                    }],
                );
                return;
            }
            (
                replay
                    .items
                    .into_iter()
                    .map(|(sequence, event)| StreamItem::Thread {
                        thread_id: thread_id.to_owned(),
                        item: ThreadStreamItem::Event { sequence, event },
                    })
                    .collect(),
                replay.head,
            )
        }
    };
    if request_completion_marker {
        history.push(StreamItem::Thread {
            thread_id: thread_id.to_owned(),
            item: ThreadStreamItem::Synchronized,
        });
    }
    state.hub.flush(connection, stream, through, history);

    let _ = state.threads.handle(thread_id).await;
    state.threads.replay_config_options(thread_id);
}
