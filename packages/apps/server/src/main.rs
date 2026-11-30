//! aacode-server：远程最小版的独立 server 进程。
//!
//! 内部跑多个 acp_runtime 会话；对外 WebSocket + 配对码。
//! 最小版：LAN/Tailscale 直连、不做公网/后台服务。

mod agents;
mod capability_cache;
mod environment;
mod model_catalog;
mod lock;
mod project_registry;
mod protocol;
mod session_registry;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use acp_runtime::SessionInput;
use acp_types::ConfigOptionChoice;
use aacode_worktree::{create_linked_worktree, repository_summary};
use agents::{AgentRegistry, AgentsSnapshot};
use capability_cache::CapabilityCache;
use environment::{ServerDescriptor, descriptor, load_or_create_access_token, write_local_bootstrap};
use model_catalog::ModelCatalog;
use axum::{
    Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message as WsMessage, WebSocket},
    },
    response::Response,
    routing::get,
};
use futures::{SinkExt, StreamExt};
use project_registry::ProjectRegistry;
use protocol::{ClientMessage, HostMessage, Project};
use rand::Rng;
use session_registry::SessionRegistry;
use tokio::net::TcpListener;
use tokio::sync::broadcast;

// 避开 t3code 的 3773，aacode 用自己的默认端口。
const DEFAULT_PORT: u16 = 19999;

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("server 错误: {error}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let mut port = DEFAULT_PORT;
    for arg in std::env::args().skip(1) {
        if arg == "--lan" {
            continue;
        }
        if let Some(value) = arg.strip_prefix("--port=") {
            port = value.parse().map_err(|_| format!("非法端口 {value}"))?;
            continue;
        }
        // agent 配置只来自 settings.jsonc 的 agent_provider_instances（客户端用
        // AgentProviderInstancesSet 改），不再有 --agents。
        return Err(format!("未知参数 {arg}"));
    }
    // 同一 home 只允许一个 server：先拿锁，再读配置/绑定端口。
    // 锁跟着进程走（flock），崩溃也不会留下陈旧锁。
    let home = aacode_config::home();
    let _lock = lock::ServerLock::acquire(&home)?;

    // 配置读不到也照常启动：空列表是合法状态，客户端可随时下发配置。
    // 只读本地（含 registry 缓存），不在这里联网等索引。
    let agents = AgentRegistry::load()?;

    let code = generate_code();
    let listener = TcpListener::bind(format!("0.0.0.0:{port}"))
        .await
        .map_err(|error| format!("监听 0.0.0.0:{port} 失败: {error}"))?;

    let descriptor = descriptor()?;
    let access_token = load_or_create_access_token()?;
    let projects = Arc::new(ProjectRegistry::load()?);
    eprintln!("aacode-server 已启动");
    eprintln!("server_id: {}", descriptor.server_id);
    eprintln!("配对码: {code}");
    eprintln!("监听: 0.0.0.0:{port}");
    let configured = agents.list();
    if configured.is_empty() {
        eprintln!(
            "没有 ACP agent：server 正常启动，可在客户端用 AgentProviderInstancesSet 配置"
        );
    }
    for agent in configured {
        match agent.status_detail {
            None => eprintln!("agent: {} -> {} {:?}", agent.name, agent.command, agent.args),
            Some(detail) => eprintln!("agent: {} 不可用：{detail}", agent.name),
        }
    }

    // 写完引导文件，同机 GUI 才知道真实 host 和身份，不会去猜默认端口。
    // 用实际绑定的端口（--port=0 时也能写对）。
    let actual_port = listener.local_addr()
        .map_err(|error| format!("读取监听地址失败: {error}"))?
        .port();
    write_local_bootstrap(
        &descriptor.server_id,
        &format!("127.0.0.1:{actual_port}"),
        &access_token,
    )?;
    // 运行态文件：给「同 home 已有 server」的报错和排查提供 pid/端口/版本。
    write_server_runtime(&home, &descriptor, actual_port)?;

    let (broadcast_tx, _) = broadcast::channel::<HostMessage>(256);
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    let state = Arc::new(ServerState {
        code,
        access_token,
        descriptor,
        projects,
        registry: Arc::new(SessionRegistry::new(broadcast_tx.clone())),
        agents: Arc::new(agents),
        capabilities: Arc::new(CapabilityCache::load(Some({
            let tx = broadcast_tx.clone();
            Arc::new(move |agent: &str, capabilities: &acp_types::AgentCapabilitiesSummary| {
                let _ = tx.send(HostMessage::CapabilitiesResult {
                    agent: agent.to_owned(),
                    capabilities: capabilities.clone(),
                });
            }) as Arc<dyn Fn(&str, &acp_types::AgentCapabilitiesSummary) + Send + Sync>
        })).map_err(|error| format!("加载能力缓存失败: {error}"))?),
        models: Arc::new(ModelCatalog::load().map_err(|error| format!("加载模型目录失败: {error}"))?),
        broadcast_tx,
        cwd,
    });

    // axum 统一承载 HTTP + WebSocket：后续 REST 端点、静态资源、健康检查都挂在
    // 同一台 server 上，不再手搓 TcpStream/WebSocket 升级。

    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/environment", get(environment_handler))
        .route("/ws", get(ws_upgrade))
        .with_state(state);

    axum::serve(listener, app)
        .await
        .map_err(|error| format!("server 运行失败: {error}"))
}

/// 写 `{home}/server.json`：pid / 端口 / 版本 / 通道。
/// 只是诊断信息（锁才是权威），所以失败不致命。
fn write_server_runtime(
    home: &Path,
    descriptor: &ServerDescriptor,
    port: u16,
) -> Result<(), String> {
    let runtime = serde_json::json!({
        "pid": std::process::id(),
        "port": port,
        "version": descriptor.version,
        "channel": descriptor.channel,
        "server_id": descriptor.server_id,
    });
    let text = serde_json::to_string_pretty(&runtime)
        .map_err(|error| format!("序列化运行态失败: {error}"))?;
    std::fs::write(home.join("server.json"), text)
        .map_err(|error| format!("写入运行态文件失败: {error}"))
}

/// 未认证的 server 描述：客户端配对前就能识别身份与协议版本。
async fn environment_handler(State(state): State<Arc<ServerState>>) -> axum::Json<ServerDescriptor> {
    axum::Json(state.descriptor.clone())
}

async fn ws_upgrade(ws: WebSocketUpgrade, State(state): State<Arc<ServerState>>) -> Response {
    ws.on_upgrade(move |socket| async move {
        if let Err(error) = handle_client(socket, state).await {
            eprintln!("客户端处理错误: {error}");
        }
    })
}

struct ServerState {
    code: String,
    access_token: String,
    descriptor: ServerDescriptor,
    projects: Arc<ProjectRegistry>,
    registry: Arc<SessionRegistry>,
    agents: Arc<AgentRegistry>,
    /// 能力探测缓存：避免每次 Capabilities 都 spawn agent。
    capabilities: Arc<CapabilityCache>,
    /// 模型目录：bundle manifest（离线基线）+ 远端刷新。
    models: Arc<ModelCatalog>,
    broadcast_tx: broadcast::Sender<HostMessage>,
    cwd: std::path::PathBuf,
}

/// 广播一版 agent 列表；内容没变（`None`）就不发。
fn broadcast_agents(state: &ServerState, changed: Option<AgentsSnapshot>) {
    if let Some(snapshot) = changed {
        let _ = state.broadcast_tx.send(HostMessage::Agents {
            agents: snapshot.agents,
            revision: snapshot.revision,
        });
    }
}

/// 后台刷新 agents：PATH 探测 + registry 索引，有变化时广播新一版。
///
/// 不阻塞当前请求：客户端先拿到旧快照，刷新完成后再收到 revision 更大的列表。
fn spawn_agent_refresh(state: &Arc<ServerState>) {
    let agents = Arc::clone(&state.agents);
    let broadcast_tx = state.broadcast_tx.clone();
    tokio::spawn(async move {
        if let Some(snapshot) = agents.refresh().await {
            let _ = broadcast_tx.send(HostMessage::Agents {
                agents: snapshot.agents,
                revision: snapshot.revision,
            });
        }
    });
}

async fn handle_client(
    websocket: WebSocket,
    state: Arc<ServerState>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut writer, mut reader) = websocket.split();
    // 每个连接的身份：广播里带 origin，客户端只把「自己发起的」新会话设为当前。
    let client_id = format!("c{:x}", rand::random::<u64>());
    let mut authenticated = false;
    /// 本次连接的默认 cwd：客户端同设备时给它自己的目录，否则 server 启动目录。
    let mut preferred_cwd = state.cwd.clone();
    let mut rx = state.broadcast_tx.subscribe();

    loop {
        tokio::select! {
            incoming = reader.next() => {
                let Some(Ok(WsMessage::Text(text))) = incoming else { break };
                let Some(message) = ClientMessage::from_json(&text) else { continue };
                match message {
                    ClientMessage::Auth { code, cwd } => {
                        // 每次启动的 6 位配对码，或跨重启稳定的长效令牌，都能认证。
                        let ok = code == state.code || code == state.access_token;
                        if ok {
                            preferred_cwd = cwd
                                .map(PathBuf::from)
                                .filter(|path| path.is_absolute() && path.is_dir())
                                .unwrap_or_else(|| state.cwd.clone());
                        }
                        writer.send(WsMessage::Text(
                            HostMessage::AuthResult {
                                ok,
                                reason: if ok { None } else { Some("配对码错误".into()) },
                                client_id: if ok { Some(client_id.clone()) } else { None },
                                default_cwd: preferred_cwd.to_string_lossy().into_owned(),
                                access_token: if ok { Some(state.access_token.clone()) } else { None },
                            }.to_json().into()
                        )).await?;
                        authenticated = ok;
                    }
                    message if !authenticated => {
                        let _ = writer.send(WsMessage::Text(
                            HostMessage::Error { message: "未认证".into() }.to_json().into()
                        )).await;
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
                        // 顺带刷新模型 manifest（5min TTL 门控；过期才拉 CDN）。
                        let _ = state.models.refresh_if_needed().await;
                        // 走缓存：命中（签名一致 + TTL 内）直接回，否则 probe 并写回。
                        let result = match state.agents.spec(&agent) {
                            Ok(spec) => state.capabilities.get(&agent, &spec).await,
                            Err(error) => Err(error),
                        };
                        match result {
                            Ok(mut capabilities) => {
                                // probe 没拿到模型时，用 bundle manifest 兜底（离线基线）。
                                if capabilities.models.is_empty() {
                                    capabilities.models = state.models.models_for(&agent);
                                }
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
                    ClientMessage::SessionFork { agent, parent_session_id } => {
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
                        let spec = match state.agents.spec(&agent) {
                            Ok(spec) => spec,
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                                continue;
                            }
                        };
                        // 客户端传的是我们内部 session id；ACP fork 要的是 agent 的 id。
                        let parent = match state.registry.summary(&parent_session_id).await {
                            Some(summary) => summary,
                            None => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error {
                                        message: format!("未知会话: {parent_session_id}"),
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
                                        message: format!("会话 {parent_session_id} 还没连上 agent，无法 fork"),
                                    }.to_json().into()
                                )).await?;
                                continue;
                            }
                        };
                        // fork 继承父会话的工作目录。
                        let id = state.registry.create_fork(
                            spec, &agent, parent_agent_id, parent.project_id.clone(),
                            PathBuf::from(&parent.cwd),
                        ).await;
                        let summary = state.registry.summary(&id).await;
                        let _ = state.broadcast_tx.send(HostMessage::SessionCreated {
                            session_id: id,
                            origin: Some(client_id.clone()),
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
                    ClientMessage::SessionImport { selections } => {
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
                            let spec = state.agents.spec(&item.agent)?;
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
                                    origin: Some(client_id.clone()),
                                    sequence,
                                });
                            }
                            let id = state.registry.import(
                                spec,
                                &item.agent,
                                item.session.id.clone(),
                                PathBuf::from(&item.session.cwd),
                                item.session.title.clone(),
                                item.session.updated_at.clone(),
                                &project.id,
                            ).await;
                            let summary = state.registry.summary(&id).await
                                .ok_or("缺失会话元信息")?;
                            let _ = state.broadcast_tx.send(HostMessage::SessionCreated {
                                session_id: id.clone(),
                                origin: Some(client_id.clone()),
                                summary: summary.clone(),
                            });
                            imported.push(acp_types::ImportedSession {
                                agent: item.agent,
                                agent_session_id: item.session.id,
                                session_id: id,
                                cwd: item.session.cwd,
                                title: item.session.title,
                            });
                        }
                        writer.send(WsMessage::Text(
                            HostMessage::SessionsImported { sessions: imported }.to_json().into()
                        )).await?;
                    }
                    ClientMessage::SessionList => {
                        let sessions = state.registry.list().await;
                        writer.send(WsMessage::Text(
                            HostMessage::SessionListed { sessions: sessions.clone() }.to_json().into()
                        )).await?;
                        // 新客户端连上/刷新时重放 config options（模型列表等）。
                        for summary in &sessions {
                            let options = state.registry.config_options(&summary.session_id).await;
                            if !options.is_empty() {
                                writer.send(WsMessage::Text(
                                    HostMessage::SessionConfigOptions {
                                        session_id: summary.session_id.clone(),
                                        options,
                                    }.to_json().into()
                                )).await?;
                            }
                        }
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
                            let sessions = state.registry.list().await;
                            let mut recent: Vec<(u64, String)> = Vec::new();
                            for session in sessions {
                                if let (Some(id), Ok(activity)) = (
                                    session.project_id.clone(),
                                    session.session_id.trim_start_matches('s').parse::<u64>(),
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
                                    origin: Some(client_id.clone()),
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
                                    origin: Some(client_id.clone()),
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
                                    origin: Some(client_id.clone()),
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
                                    origin: Some(client_id.clone()),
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
                    ClientMessage::SessionNew { agent, project_id, model } => {
                        let spec = match state.agents.spec(&agent) {
                            Ok(spec) => spec,
                            Err(error) => {
                                writer.send(WsMessage::Text(
                                    HostMessage::Error { message: error }.to_json().into()
                                )).await?;
                                continue;
                            }
                        };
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
                        let id = state.registry.create(spec, &agent, &project.id, cwd, model).await;
                        let summary = state.registry.summary(&id).await;
                        let _ = state.broadcast_tx.send(HostMessage::SessionCreated {
                            session_id: id,
                            origin: Some(client_id.clone()),
                            summary: summary.ok_or("缺失会话元信息")?,
                        });
                    }
                    ClientMessage::Prompt { session_id, text, steer } => {
                        if let Some(handle) = state.registry.handle(&session_id).await {
                            let input = if steer {
                                SessionInput::steer(text)
                            } else {
                                SessionInput::follow_up(text)
                            };
                            let _ = handle.input_tx.send(input);
                        }
                    }
                    ClientMessage::SessionClose { session_id } => {
                        // drop handle（关闭 input_tx/decision_tx）→ session loop 退出 →
                        // terminal settlement 在 session task 里完成。
                        state.registry.remove(&session_id).await;
                    }
                    ClientMessage::ConfigOptionSelect { session_id, config_id, value } => {
                        if let Some(handle) = state.registry.handle(&session_id).await {
                            let _ = handle.config_tx.send(ConfigOptionChoice { config_id, value });
                        }
                    }
                    ClientMessage::Cancel { session_id } => {
                        if let Some(handle) = state.registry.handle(&session_id).await {
                            let _ = handle.cancel_tx.send(());
                        }
                    }
                    ClientMessage::PermissionDecision { session_id, decision } => {
                        if let Some(handle) = state.registry.handle(&session_id).await {
                            let _ = handle.permission_tx.send(decision);
                        }
                    }
                    ClientMessage::ElicitationDecision { session_id, decision } => {
                        if let Some(handle) = state.registry.handle(&session_id).await {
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

fn generate_code() -> String {
    let mut rng = rand::rng();
    (0..6)
        .map(|_| rng.random_range(b'0'..=b'9') as char)
        .collect()
}

/// 探测项目所在仓库并补上摘要（下发前调用；不在 git 仓库内则为 None）。
async fn with_repository(project: Project) -> Project {
    let mut project = project;
    project.repository = repository_summary(Path::new(&project.path)).await;
    project
}
