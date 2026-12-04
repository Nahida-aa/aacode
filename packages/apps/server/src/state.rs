//! 进程内共享状态：认证、项目 / 线程登记、agent 列表、能力缓存、事件日志与连接表。
//!
//! 只在启动时构造一次（见 [`crate::bootstrap`]），之后按 `Arc` 分发给 HTTP 与
//! WebSocket 处理；这里不持有运行逻辑，避免再次变成"什么都干"的入口文件。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use acp_types::AgentProvider;
use aacode_contracts::{
    Project, ServerConfig, ServerConfigItem, ServerSettings, ShellEvent, ShellStreamItem,
    ThreadLocation, ThreadShell,
};
use aacode_rpc::{EventLog, Hub};
use aacode_worktree::repository_summary;
use axum::body::Bytes;

use crate::agents::AgentRegistry;
use crate::auth::Auth;
use crate::capability_cache::AcpEnrichmentCache;
use crate::environment::ServerDescriptor;
use crate::project_registry::ProjectRegistry;
use crate::thread_store::ThreadStore;

pub(crate) struct ServerState {
    /// 认证状态：策略、配对码、客户端登记表（凭据按客户端发放，R4）。
    pub(crate) auth: Arc<Auth>,
    pub(crate) descriptor: ServerDescriptor,
    pub(crate) projects: Arc<ProjectRegistry>,
    pub(crate) threads: Arc<ThreadStore>,
    pub(crate) agents: Arc<AgentRegistry>,
    /// 能力探测缓存：避免每次 Capabilities 都 spawn agent。
    pub(crate) capabilities: Arc<AcpEnrichmentCache>,
    /// 连接与流的注册表：事件只发给订阅了对应作用域的连接。
    pub(crate) hub: Arc<Hub>,
    /// 应用事件日志：壳与线程两条游标命名空间，负责重放与续传。
    pub(crate) log: Arc<EventLog>,
    /// 用户设置里客户端需要看到的那一份。启动时读一次（见 [`crate::settings`]），
    /// 之后由写接口（目前是收藏）更新并广播 `SettingsUpdated`。
    pub(crate) settings: std::sync::RwLock<ServerSettings>,
    pub(crate) cwd: PathBuf,
    /// 发给 Web 客户端的中文字体（见 [`crate::http::find_system_font`]）。
    pub(crate) web_font: Option<Bytes>,
}

/// 发布一条壳事件：序号由日志分配，日志项与流项是同一份内容。
pub(crate) fn publish_shell(state: &ServerState, event: ShellEvent) {
    let sequence = state.log.append_shell(event.clone());
    state
        .hub
        .publish_shell(ShellStreamItem::from_event(sequence, event));
}

/// 项目变更：下发前补上仓库摘要（分支 / worktree 会变，不落盘），再按壳流发布。
pub(crate) async fn publish_project(state: &ServerState, project: Project) {
    let mut project = project;
    project.repository = repository_summary(Path::new(&project.path)).await;
    // 探测项目根目录的 favicon 并随 shell 下发字节（对齐 t3code：
    // 图标在环境所在机器上，SSH 下客户端读不到路径，必须 server 读后下发）。
    if project.favicon_data.is_none() {
        project.favicon_data = detect_project_favicon_data(Path::new(&project.path));
    }
    publish_shell(state, ShellEvent::ProjectUpdated { project });
}

/// 常见 favicon 文件名，按优先级探测项目根目录并读成 base64。
fn detect_project_favicon_data(root: &Path) -> Option<String> {
    use base64::Engine as _;
    const CANDIDATES: &[&str] = &[
        "favicon.png",
        "favicon.svg",
        "favicon.ico",
        ".t3/favicon.png",
        ".t3/favicon.svg",
    ];
    let path = CANDIDATES
        .iter()
        .map(|name| root.join(name))
        .find(|path| path.is_file())?;
    let bytes = std::fs::read(path).ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// 线程壳变更（新建 / 导入 / 元信息改动）。
pub(crate) fn publish_thread_shell(state: &ServerState, thread: ThreadShell) {
    publish_shell(
        state,
        ShellEvent::ThreadUpdated {
            location: ThreadLocation::of(&thread),
            thread,
        },
    );
}

/// 推一版 agent provider 列表（server 配置流）；内容没变（`None`）就不发。
pub(crate) fn publish_agents(state: &ServerState, changed: Option<Vec<AgentProvider>>) {
    if let Some(agents) = changed {
        state
            .hub
            .publish_server_config(ServerConfigItem::ProviderStatuses {
                providers: agents,
            });
    }
}

/// 订阅起点：整份配置。客户端收到它就是「基准已建立」。
pub(crate) fn server_config_snapshot(state: &ServerState) -> ServerConfigItem {
    ServerConfigItem::Snapshot {
        config: ServerConfig {
            environment: state.descriptor.environment.clone(),
            auth: state.descriptor.auth.clone(),
            cwd: state.cwd.to_string_lossy().into_owned(),
            hostname: crate::environment::hostname(),
            providers: state.agents.list(),
            settings: state.settings.read().expect("settings 锁").clone(),
        },
    }
}

/// 用户设置变了：整份广播（`SettingsUpdated`）。
pub(crate) fn publish_settings(state: &ServerState) {
    let settings = state.settings.read().expect("settings 锁").clone();
    state
        .hub
        .publish_server_config(ServerConfigItem::SettingsUpdated { settings });
}

/// 后台刷新 agents：PATH 探测 + registry 索引，有变化时推新一版。
///
/// 不阻塞当前请求：客户端先拿到当前列表，刷新完成后再收到整份覆盖的 statuses。
pub(crate) fn spawn_agent_refresh(state: &Arc<ServerState>) {
    let agents = Arc::clone(&state.agents);
    let hub = Arc::clone(&state.hub);
    tokio::spawn(async move {
        if let Some(agents) = agents.refresh().await {
            hub.publish_server_config(ServerConfigItem::ProviderStatuses {
                providers: agents,
            });
        }
    });
}
