//! ACP v2 的 `session/set_title`：请求 agent 改会话标题。
//!
//! SDK 没有为这个 unstable 方法提供专用 helper，但 v2 连接可以发送任意
//! `JsonRpcRequest`，因此这里直接发 `SetSessionTitleRequest` 并转发 agent
//! 规范化后的标题（客户端应显示响应里的 title，而不是发出去的那个）。

use agent_client_protocol::v2::ConnectionTo;
use agent_client_protocol::v2::schema::{SessionId, SetSessionTitleRequest};
use agent_client_protocol::{Agent, Error};

/// 请求 agent 把会话标题改成 `title`，返回 agent 实际存下的标题。
///
/// agent 可以规范化标题（去空白、截断等）；返回的是响应里的值。
/// 需要 agent 声明 `session.title` 能力，否则 agent 会拒绝请求。
pub async fn set_session_title(
    connection: &ConnectionTo<Agent>,
    session_id: impl Into<SessionId>,
    title: impl Into<String>,
) -> Result<String, Error> {
    let response = connection
        .send_request_to(
            Agent,
            SetSessionTitleRequest::new(session_id.into(), title.into()),
        )
        .block_task()
        .await?;
    Ok(response.title)
}
