//! agent 设备上已有会话的元信息（ACP `session/list` 的投影）。
//!
//! 这里只有 DTO 与 schema 适配；真正连 agent 拉列表在
//! `acp_runtime::list_agent_sessions`。会话内容始终归 agent 所有。

use agent_client_protocol::v1::schema as acp_v1;
use agent_client_protocol::v2::schema as acp_v2;

/// agent 上一个可连接的会话元信息。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiscoveredSession {
    pub id: String,
    /// 会话工作目录（Zed 把它作为 work_dirs 第一项）。
    pub cwd: String,
    pub additional_directories: Vec<String>,
    pub title: Option<String>,
    pub updated_at: Option<String>,
}

impl From<acp_v2::SessionInfo> for DiscoveredSession {
    fn from(info: acp_v2::SessionInfo) -> Self {
        Self {
            id: info.session_id.to_string(),
            cwd: info.cwd.into_inner().to_string_lossy().into_owned(),
            additional_directories: info.additional_directories.into_iter()
                .map(|path| path.into_inner().to_string_lossy().into_owned())
                .collect(),
            title: info.title,
            updated_at: info.updated_at,
        }
    }
}

impl From<acp_v1::SessionInfo> for DiscoveredSession {
    fn from(info: acp_v1::SessionInfo) -> Self {
        Self {
            id: info.session_id.to_string(),
            cwd: info.cwd.to_string_lossy().into_owned(),
            additional_directories: info.additional_directories.into_iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
            title: info.title.map(|title| title.to_string()),
            updated_at: info.updated_at,
        }
    }
}
