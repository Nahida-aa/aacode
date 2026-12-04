//! ACP agent 运行时：spawn 外部 agent、协议握手、会话循环、能力/会话探测。
//!
//! 领域类型（DTO、thread 投影、提示结构）在 `acp_types`；这一层只放需要
//! 子进程与 tokio runtime 的部分，协议层不依赖它。

pub mod connection;
#[cfg(test)]
mod connection_wire_tests;
pub mod discovery;
pub mod elicitation;
pub mod model;
pub mod permission;
pub mod probe;
pub mod session;
pub mod session_loop;
pub mod session_v1;
pub mod set_title;
pub mod spawn;

pub use connection::{
    AcpV1Handle, AcpV2Handle, AgentConnectionEntry, AgentConnectionStore, AgentHandle,
    ConnectionHandle, ConnectionRequest, Input as SessionInput, PromptMode, Protocol, Session,
    SessionHandle, SessionRequest, SessionUpdate,
};
pub use discovery::list_agent_sessions;
pub use elicitation::{ElicitationChannels, ElicitationClient, elicitation_channels};
pub use model::{
    AcpModelSelectionError, find_model_config_option, model_selection_choices, pending_choices,
    validate_model_selection,
};
pub use permission::{PermissionChannels, PermissionClient, permission_channels};
pub use probe::probe_capabilities;
pub use session::{PromptOutcome, SessionError, run_prompt, run_prompt_auto, spawn_prompt_command};
pub use session_loop::{SessionCallbacks, run_session};
pub use set_title::set_session_title;
pub use spawn::{AcpAgentSpec, SpawnedAgent};
