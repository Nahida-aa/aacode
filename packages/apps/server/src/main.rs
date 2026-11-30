//! aacode-server：远程最小版的独立 server 进程。
//!
//! 内部跑多个 acp_runtime 会话；对外 WebSocket + 配对码。
//! 最小版：LAN/Tailscale 直连、不做公网/后台服务。

mod agents;
mod auth;
mod capability_cache;
mod environment;
mod lock;
mod project_registry;
mod protocol;
mod session_registry;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use acp_runtime::SessionInput;
use acp_types::ConfigOptionChoice;
use aacode_worktree::{create_linked_worktree, repository_summary};
use agents::{AgentRegistry, AgentsSnapshot};
use auth::{Auth, AuthAttempt};
use capability_cache::CapabilityCache;
use environment::{ServerDescriptor, descriptor, load_or_create_local_token, write_local_bootstrap};
use axum::{
    Router,
    body::Bytes,
    extract::{
        ConnectInfo, State, WebSocketUpgrade,
        ws::{Message as WsMessage, WebSocket},
    },
    response::{IntoResponse, Response},
    routing::get,
};
use futures::{SinkExt, StreamExt};
use project_registry::ProjectRegistry;
use protocol::{ClientMessage, HostMessage, Project};
use session_registry::SessionRegistry;
use tokio::net::TcpListener;
use tokio::sync::broadcast;
use tower_http::services::ServeDir;

// 避开 t3code 的 3773，aacode 用自己的默认端口。
const DEFAULT_PORT: u16 = 19999;

const USAGE: &str = "\
用法: aacode-server up [选项]

起一个本机 server（ACP agent 在本机跑，客户端通过 WebSocket 接入）。
启动后打印 server_id、监听地址、认证策略与一次性配对码。

选项:
  --port=<N>       监听端口，默认 19999（0 = 随机空闲端口）
  --local          只监听 loopback：同机客户端免配对，其它设备连不进来
  --bind=<ADDR>    绑定具体地址，默认 0.0.0.0（LAN / tailnet 可达）
  --web-dir=<DIR>  托管 Web 客户端的构建产物（默认找 packages/apps/web/dist，
                   可用环境变量 AACODE_WEB_DIST 覆盖）
";

/// 启动参数。
struct UpOptions {
    port: u16,
    bind: String,
    web_dir: Option<PathBuf>,
}

/// 解析 `up [--port=…] [--local | --bind=…] [--web-dir=…]`。
fn parse_args(args: &[String]) -> Result<UpOptions, String> {
    if args.first().map(String::as_str) != Some("up") {
        return Err(match args.first() {
            Some(other) => format!("未知子命令 `{other}`\n\n{USAGE}"),
            None => USAGE.to_owned(),
        });
    }
    let mut port = DEFAULT_PORT;
    let mut bind: Option<String> = None;
    let mut web_dir: Option<PathBuf> = None;
    let mut local = false;
    for arg in &args[1..] {
        if let Some(value) = arg.strip_prefix("--port=") {
            port = value.parse().map_err(|_| format!("非法端口 {value}"))?;
            continue;
        }
        if arg == "--local" {
            local = true;
            continue;
        }
        if let Some(value) = arg.strip_prefix("--bind=") {
            bind = Some(value.to_owned());
            continue;
        }
        if let Some(value) = arg.strip_prefix("--web-dir=") {
            web_dir = Some(PathBuf::from(value));
            continue;
        }
        return Err(format!("未知参数 `{arg}`\n\n{USAGE}"));
    }
    let bind = match (local, bind) {
        // 两个都写就说不清听谁的：直接拒绝，别猜。
        (true, Some(bind)) => {
            return Err(format!("--local 与 --bind={bind} 只能选一个\n\n{USAGE}"));
        }
        (true, None) => "127.0.0.1".to_owned(),
        (false, Some(bind)) => bind,
        (false, None) => "0.0.0.0".to_owned(),
    };
    Ok(UpOptions {
        port,
        bind,
        web_dir,
    })
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        print!("{USAGE}");
        return;
    }
    let options = match parse_args(&args) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    };
    if let Err(error) = run(options).await {
        eprintln!("server 错误: {error}");
        std::process::exit(1);
    }
}

async fn run(options: UpOptions) -> Result<(), String> {
    let UpOptions {
        port,
        bind,
        web_dir,
    } = options;
    // 同一 home 只允许一个 server：先拿锁，再读配置/绑定端口。
    // 锁跟着进程走（flock），崩溃也不会留下陈旧锁。
    let home = aacode_config::home();
    let _lock = lock::ServerLock::acquire(&home)?;

    // 配置读不到也照常启动：空列表是合法状态，客户端可随时下发配置。
    // 只读本地（含 registry 缓存），不在这里联网等索引。
    let agents = AgentRegistry::load()?;

    let listener = TcpListener::bind(format!("{bind}:{port}"))
        .await
        .map_err(|error| format!("监听 {bind}:{port} 失败: {error}"))?;
    let local_addr = listener
        .local_addr()
        .map_err(|error| format!("读取监听地址失败: {error}"))?;

    // 认证强度只由「实际监听地址 + 谁拉起的」决定（ADR 0006）。
    let policy = auth::policy::for_listener(local_addr, auth::policy::managed_by_desktop());
    let descriptor = descriptor(policy)?;
    let local_token = load_or_create_local_token()?;
    let (clients, warning) = auth::registry::ClientRegistry::load(home.join("clients.json"));
    if let Some(warning) = warning {
        eprintln!("warning: {warning}");
    }
    let auth = Arc::new(Auth::new(policy, local_token.clone(), clients));
    let projects = Arc::new(ProjectRegistry::load()?);
    eprintln!("aacode-server 已启动");
    eprintln!("server_id: {}", descriptor.server_id);
    eprintln!("监听: {local_addr}（认证策略: {}）", policy.label());
    eprintln!(
        "配对码: {}（一次性，10 分钟内有效；用掉或过期后自动更换）",
        auth.pairing_code()
    );
    // 接入方式：本机走引导文件；对外给一条能直接抄的命令。
    eprintln!("接入:");
    eprintln!(
        "  本机: 自动（{}）",
        home.join("local_server.json").display()
    );
    let reachable = if local_addr.ip().is_unspecified() {
        outbound_address()
    } else {
        Some(local_addr.ip())
    };
    match reachable {
        Some(ip) if policy.pairing_required() => eprintln!(
            "  其它设备: aacode-cli remote --host {ip}:{} --code {}",
            local_addr.port(),
            auth.pairing_code()
        ),
        _ => eprintln!("  其它设备: 未开启（只监听 loopback，改用 --bind=<ADDR> 重启）"),
    }
    // Web 客户端：同一台 server 托管页面，浏览器拿到的是带配对码的 fragment 链接。
    let web_dir = web_dir.or_else(default_web_dir);
    match (&web_dir, reachable) {
        (Some(_), Some(ip)) if policy.pairing_required() => eprintln!(
            "  浏览器: http://{}#token={}",
            host_port(ip, local_addr.port()),
            auth.pairing_code()
        ),
        (Some(_), _) => eprintln!(
            "  浏览器（本机，免配对）: http://127.0.0.1:{}",
            local_addr.port()
        ),
        (None, _) => eprintln!(
            "  浏览器: 未构建 Web 客户端（cd packages/apps/web && trunk build --release）"
        ),
    }    let configured = agents.list();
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
    // 用实际绑定的端口（--port=0 时也能写对）；绑 0.0.0.0 时本机走 127.0.0.1。
    let bootstrap_host = if local_addr.ip().is_unspecified() {
        format!("127.0.0.1:{}", local_addr.port())
    } else {
        local_addr.to_string()
    };
    write_local_bootstrap(&descriptor.server_id, &bootstrap_host, &local_token)?;
    // 运行态文件：给「同 home 已有 server」的报错和排查提供 pid/端口/版本。
    write_server_runtime(&home, &descriptor, local_addr.port())?;

    let (broadcast_tx, _) = broadcast::channel::<HostMessage>(256);
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    // Web 客户端在 wasm 里没有系统字体：把宿主机的某个中文字体原样发给它，
    // 否则页面上的中文全是方块。找不到就照常启动（只是缺字）。
    let web_font = find_system_font();
    if let Some((path, font)) = &web_font {
        eprintln!("web 字体: {path}（{} KB）", font.len() / 1024);
    } else if web_dir.is_some() {
        eprintln!("web 字体: 未找到支持中文的系统字体，Web 端中文会缺字");
    }
    let state = Arc::new(ServerState {
        auth,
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
        broadcast_tx,
        cwd,
        web_font: web_font.map(|(_, font)| font),
    });

    // axum 统一承载 HTTP + WebSocket：后续 REST 端点、静态资源、健康检查都挂在
    // 同一台 server 上，不再手搓 TcpStream/WebSocket 升级。

    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/environment", get(environment_handler))
        .route("/font", get(font_handler))
        .route("/ws", get(ws_upgrade));

    // Web 客户端：页面与 API 同源，浏览器不需要猜 server 地址，也没有 CORS。
    let app = match &web_dir {
        Some(dir) => {
            eprintln!("web: 托管 {}", dir.display());
            app.fallback_service(ServeDir::new(dir))
        }
        None => app,
    };
    let app = app.with_state(state);

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .map_err(|error| format!("server 运行失败: {error}"))
}

/// 本机对外地址：UDP `connect` 只让内核选出口网卡，不会真的发包。
///
/// 用来告诉用户「另一台设备该连哪个地址」；选不出来就不猜（返回 None）。
fn outbound_address() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    // TEST-NET-1 只用于选路，不会真的发出去。
    socket.connect("192.0.2.1:80").ok()?;
    Some(socket.local_addr().ok()?.ip())
}

/// `ip:port`（IPv6 加方括号），给打印出来的 URL / 命令用。
fn host_port(ip: std::net::IpAddr, port: u16) -> String {
    match ip {
        std::net::IpAddr::V6(ip) => format!("[{ip}]:{port}"),
        ip => format!("{ip}:{port}"),
    }
}

/// Web 客户端的构建产物目录：`--web-dir` > `AACODE_WEB_DIST` > 源码树里的默认位置。
///
/// 没构建过（目录不存在）就返回 None：server 照常提供 API，只是不托管页面。
fn default_web_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("AACODE_WEB_DIST") {
        return Some(PathBuf::from(dir));
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../web/dist");
    dir.is_dir().then_some(dir)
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

async fn ws_upgrade(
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

struct ServerState {
    /// 认证状态：策略、配对码、客户端登记表（凭据按客户端发放，R4）。
    auth: Arc<Auth>,
    descriptor: ServerDescriptor,
    projects: Arc<ProjectRegistry>,
    registry: Arc<SessionRegistry>,
    agents: Arc<AgentRegistry>,
    /// 能力探测缓存：避免每次 Capabilities 都 spawn agent。
    capabilities: Arc<CapabilityCache>,
    broadcast_tx: broadcast::Sender<HostMessage>,
    cwd: std::path::PathBuf,
    /// 发给 Web 客户端的中文字体（见 [`find_system_font`]）。
    web_font: Option<Bytes>,
}

/// 找一个支持中文的系统字体，给浏览器端用（wasm 里没有系统字体，中文会渲染成方块）。
///
/// 用 fontconfig 的 `fc-match` 问宿主机；没有 fontconfig 或找不到就返回 None，
/// 页面照常可用，只是中文缺字。字体只在启动时读一次，随状态常驻。
fn find_system_font() -> Option<(String, Bytes)> {
    let output = std::process::Command::new("fc-match")
        .args(["-f", "%{file}", "sans-serif:lang=zh-cn"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    if path.is_empty() {
        return None;
    }
    let font = std::fs::read(&path).ok()?;
    Some((path, Bytes::from(font)))
}

/// 给 Web 客户端的中文字体：原样返回启动时选中的那份。
async fn font_handler(State(state): State<Arc<ServerState>>) -> Response {
    match &state.web_font {
        Some(font) => (
            [
                (axum::http::header::CONTENT_TYPE, "font/ttf"),
                (
                    axum::http::header::CACHE_CONTROL,
                    "public, max-age=86400",
                ),
            ],
            font.clone(),
        )
            .into_response(),
        None => axum::http::StatusCode::NOT_FOUND.into_response(),
    }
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
                                    origin: client_id.clone(),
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
                                origin: client_id.clone(),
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
                            origin: client_id.clone(),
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

/// 探测项目所在仓库并补上摘要（下发前调用；不在 git 仓库内则为 None）。
async fn with_repository(project: Project) -> Project {
    let mut project = project;
    project.repository = repository_summary(Path::new(&project.path)).await;
    project
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_PORT, parse_args};

    fn args(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn defaults_to_reachable_on_the_default_port() {
        let options = parse_args(&args("up")).unwrap();
        assert_eq!(options.port, DEFAULT_PORT);
        assert_eq!(options.bind, "0.0.0.0");
    }

    #[test]
    fn local_flag_binds_loopback() {
        let options = parse_args(&args("up --port=0 --local")).unwrap();
        assert_eq!(options.port, 0);
        assert_eq!(options.bind, "127.0.0.1");
    }

    #[test]
    fn bind_overrides_the_address() {
        let options = parse_args(&args("up --bind=192.168.1.10")).unwrap();
        assert_eq!(options.bind, "192.168.1.10");
    }

    /// 子命令是必须的：裸跑二进制不该悄悄起一个对外的 server。
    #[test]
    fn requires_the_up_subcommand() {
        assert!(parse_args(&[]).is_err());
        assert!(parse_args(&args("--port=19999")).is_err());
        assert!(parse_args(&args("serve")).is_err());
    }

    #[test]
    fn local_and_bind_conflict() {
        match parse_args(&args("up --local --bind=0.0.0.0")) {
            Ok(_) => panic!("--local 与 --bind 应冲突"),
            Err(error) => assert!(error.contains("只能选一个"), "{error}"),
        }
    }

    #[test]
    fn web_dir_is_optional_and_parsed() {
        assert!(parse_args(&args("up")).unwrap().web_dir.is_none());
        assert_eq!(
            parse_args(&args("up --web-dir=/tmp/aacode-web"))
                .unwrap()
                .web_dir,
            Some(std::path::PathBuf::from("/tmp/aacode-web"))
        );
    }
}
