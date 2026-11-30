//! ACP 客户端核心：连外部 agent，把 `session/update` 投影成 thread entries。
//!
//! 不依赖 iced、不依赖 LLM provider。aacode-cli 与桌面端共用这一层。

pub mod agent_info;
pub mod compat;
pub mod config_options;
pub mod discovery;
pub mod elicitation;
pub mod v2_content_value { pub use agent_client_protocol::v2::schema::ElicitationContentValue; }
/// 给 server 用：v2 session update 通知类型（subagent 路由）
pub use agent_client_protocol::v2::schema::UpdateSessionNotification as V2SessionNotification;
pub use agent_client_protocol::v2::schema::SessionUpdate as V2Update;
pub use agent_client_protocol::v2::schema::AgentCapabilities as V2AgentCapabilities;
pub use agent_client_protocol::schema::MaybeUndefined;
pub mod entries;
pub mod permission;
pub mod spawn;
pub mod session_v1;
pub mod session_loop;
pub mod session;

pub use agent_info::{
    AgentCapabilitiesSummary, AgentDescriptor, AgentProviderInstance, AgentSource, AgentStatus,
    DiscoveredAgentSession, DistributionPreference, ImportedSession, ImportSelection,
    SessionSummary, probe_capabilities,
};
pub use config_options::{
    ConfigOption, ConfigOptionChoice, ConfigOptionKind, ConfigOptionValue,
    ConfigOptionValueChoice, from_v2 as config_options_from_v2,
};
pub use discovery::{DiscoveredSession, list_agent_sessions};
pub use elicitation::{ElicitationChannels, ElicitationClient, ElicitationDecision, ElicitationMode, ElicitationPrompt, Field as ElicitationField, FieldKind as ElicitationFieldKind, elicitation_channels};
pub use entries::{ThreadEntry, ThreadProjection, ThreadState, ToolStatus};
pub use session_loop::{Input as SessionInput, run_session_auto, run_session_v1, run_session_v2};
pub use permission::{PermissionChannels, PermissionClient, PermissionDecision, PermissionOptionInfo, PermissionPrompt, permission_channels};
pub use spawn::{AcpAgentSpec, SpawnedAgent};
pub use session::{PromptOutcome, SessionError, run_prompt, run_prompt_auto, spawn_prompt_command};
