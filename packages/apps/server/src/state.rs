//! 进程内共享状态：认证、项目 / 会话登记、agent 列表、能力缓存与广播通道。
//!
//! 只在启动时构造一次（见 [`crate::bootstrap`]），之后按 `Arc` 分发给 HTTP 与
//! WebSocket 处理；这里不持有运行逻辑，避免再次变成"什么都干"的入口文件。

use std::path::PathBuf;
use std::sync::Arc;

use aacode_contracts::HostMessage;
use axum::body::Bytes;
use tokio::sync::broadcast;

use crate::agents::{AgentRegistry, AgentsSnapshot};
use crate::auth::Auth;
use crate::capability_cache::CapabilityCache;
use crate::environment::ServerDescriptor;
use crate::project_registry::ProjectRegistry;
use crate::session_registry::SessionRegistry;

pub(crate) struct ServerState {
    /// 认证状态：策略、配对码、客户端登记表（凭据按客户端发放，R4）。
    pub(crate) auth: Arc<Auth>,
    pub(crate) descriptor: ServerDescriptor,
    pub(crate) projects: Arc<ProjectRegistry>,
    pub(crate) registry: Arc<SessionRegistry>,
    pub(crate) agents: Arc<AgentRegistry>,
    /// 能力探测缓存：避免每次 Capabilities 都 spawn agent。
    pub(crate) capabilities: Arc<CapabilityCache>,
    pub(crate) broadcast_tx: broadcast::Sender<HostMessage>,
    pub(crate) cwd: PathBuf,
    /// 发给 Web 客户端的中文字体（见 [`crate::http::find_system_font`]）。
    pub(crate) web_font: Option<Bytes>,
}

/// 广播一版 agent 列表；内容没变（`None`）就不发。
pub(crate) fn broadcast_agents(state: &ServerState, changed: Option<AgentsSnapshot>) {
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
pub(crate) fn spawn_agent_refresh(state: &Arc<ServerState>) {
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
