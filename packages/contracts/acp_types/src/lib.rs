//! ACP 领域类型：纯数据与纯投影，不认识进程、stdio、tokio runtime。
//!
//! 协议层（`aacode_contracts`）只依赖这一层；需要 spawn agent、跑 session 循环、
//! 探测能力的部分在 `acp_runtime`。

pub mod agent_info;
pub mod compat;
pub mod config_options;
pub mod discovery;
pub mod elicitation;
pub mod entries;
pub mod model;
pub mod permission;
pub mod probe;
pub mod thread;

// ACP schema 的对外门面：运行时与 server 需要直接命名这些类型，
// 但不该各自直接依赖 agent-client-protocol。
pub use agent_client_protocol_schema::MaybeUndefined;
pub use agent_client_protocol_schema::v1::InitializeResponse as V1InitializeResponse;
pub use agent_client_protocol_schema::v1::NewSessionResponse as NewSessionResponseV1;
pub use agent_client_protocol_schema::v2::AvailableCommand as V2AvailableCommand;
pub use agent_client_protocol_schema::v2::AgentCapabilities as V2AgentCapabilities;
pub use agent_client_protocol_schema::v2::ElicitationContentValue;
pub use agent_client_protocol_schema::v2::SessionConfigValueId as SessionConfigValueIdV2;
pub use agent_client_protocol_schema::v2::Implementation as V2Implementation;
pub use agent_client_protocol_schema::v2::InitializeResponse as V2InitializeResponse;
pub use agent_client_protocol_schema::v2::NewSessionResponse as NewSessionResponseV2;
pub use agent_client_protocol_schema::v2::SessionId as V2SessionId;
/// `_meta` 的协议原生类型；v1/v2 同型（`serde_json::Map<String, serde_json::Value>`）。
pub use agent_client_protocol_schema::v2::Meta;
pub use agent_client_protocol_schema::v2::ProvidersCapabilities as V2ProvidersCapabilities;
pub use agent_client_protocol_schema::v2::SessionUpdate as V2Update;
/// ACP 协议版本（v1/v2 共用同一 schema 原生类型）。
pub use agent_client_protocol_schema::ProtocolVersion;
pub use agent_client_protocol_schema::v2::UpdateSessionNotification as V2SessionNotification;

pub use agent_info::{
    AgentProvider, AgentProviderInstanceSettings, AgentSource, AgentStatus, DiscoveredAgentSession,
    DistributionPreference, ResolvedAgent,
};
pub use config_options::{
    ConfigOption, ConfigOptionChoice, ConfigOptionKind, ConfigOptionValue,
    ConfigOptionValueChoice, from_v2 as config_options_from_v2, from_v1 as config_options_from_v1,
};
pub use discovery::DiscoveredSession;
pub use elicitation::{
    ElicitationDecision, ElicitationMode, ElicitationPrompt, Field as ElicitationField,
    FieldKind as ElicitationFieldKind,
};
pub use entries::{AcpThread, ThreadEntry, ThreadState, ToolStatus, UsageCost, UsageInfo};
pub use model::{AgentModelInfo, ModelSelect, ModelSelection};
pub use permission::{PermissionDecision, PermissionOptionInfo, PermissionPrompt};
pub use probe::{
    AcpAgentCapabilitiesView, AcpInitializeResponse, AcpProbeResult, AcpSessionCapabilitiesView,
    NewSessionResponse,
};
pub use thread::{
    ActivityRunStatus, ImportSelection, ImportedThread, ParentThread, PendingRequestSummary,
    ThreadRelation, ThreadShell, ThreadStatus,
};
