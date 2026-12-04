//! 诊断模块的类型（对齐 t3code diagnosis.ts 的公开类型）。

use aacode_contracts::{ConnectionHop, FailureCause};

use crate::supervisor::SupervisorConnectionState;

/// 某一跳的诊断结果（对齐 t3code `ConnectionHopResult`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionHopResult {
    Ok,
    Failed,
    Unchecked,
}

/// 一跳的诊断行（对齐 t3code `ConnectionDiagnosisHop`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionDiagnosisHop {
    pub hop: ConnectionHop,
    pub label: String,
    pub result: ConnectionHopResult,
}

/// 用户可读的诊断（对齐 t3code `ConnectionDiagnosis`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionDiagnosis {
    pub headline: String,
    pub hops: Vec<ConnectionDiagnosisHop>,
    pub steps: Vec<String>,
    pub facts: Vec<(String, String)>,
    /// aacode 无排障文档站，恒 None（不编造 URL）。
    pub more_info_url: Option<String>,
}

/// relay 健康检查快照（对齐 t3code `relayStatus`）。
/// aacode 暂无 relay 实现，恒 None；保留结构以便 relay 落地时补值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayStatus {
    pub status_offline: bool,
    pub offline_reason: Option<String>,
    pub endpoint_failure: Option<FailureCause>,
    pub endpoint_status: Option<u16>,
}

/// 诊断输入（对齐 t3code `ConnectionDiagnosisInput`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosisInput<'a> {
    pub host_label: String,
    pub state: &'a SupervisorConnectionState,
    pub via: aacode_contracts::ConnectionVia,
    pub relay_status: Option<RelayStatus>,
    pub client_version: Option<String>,
    pub server_version: Option<String>,
}

/// 定位结果（对齐 t3code `Located`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Located {
    pub hop: ConnectionHop,
    pub cause: Option<Cause>,
    /// failure 没点名 hop：位于其前的 hop 都未被探测。
    pub guessed: bool,
}

/// 诊断用的 cause 全集（对齐 t3code `Located.cause` 的类型）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    Offline,
    Outdated,
    SessionPending,
    Released,
    TunnelDown,
    OriginUnreachable,
    Dns,
    Tls,
    Refused,
    Timeout,
    InvalidResponse,
    Unknown,
    ClockSkew,
    NotLinked,
    RelayError,
    TunnelPending,
    TunnelNotEnabled,
    ApprovalPending,
}

impl From<FailureCause> for Cause {
    fn from(cause: FailureCause) -> Self {
        match cause {
            FailureCause::TunnelDown => Self::TunnelDown,
            FailureCause::OriginUnreachable => Self::OriginUnreachable,
            FailureCause::Dns => Self::Dns,
            FailureCause::Tls => Self::Tls,
            FailureCause::Refused => Self::Refused,
            FailureCause::Timeout => Self::Timeout,
            FailureCause::InvalidResponse => Self::InvalidResponse,
            FailureCause::Unknown => Self::Unknown,
            FailureCause::ClockSkew => Self::ClockSkew,
            FailureCause::NotLinked => Self::NotLinked,
            FailureCause::RelayError => Self::RelayError,
            FailureCause::TunnelPending => Self::TunnelPending,
            FailureCause::TunnelNotEnabled => Self::TunnelNotEnabled,
            FailureCause::ApprovalPending => Self::ApprovalPending,
        }
    }
}

impl Cause {
    /// 与 t3code 对照用的稳定标识（facts 的 Cause 行显示）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::Outdated => "outdated",
            Self::SessionPending => "session_pending",
            Self::Released => "released",
            Self::TunnelDown => "tunnel_down",
            Self::OriginUnreachable => "origin_unreachable",
            Self::Dns => "dns",
            Self::Tls => "tls",
            Self::Refused => "refused",
            Self::Timeout => "timeout",
            Self::InvalidResponse => "invalid_response",
            Self::Unknown => "unknown",
            Self::ClockSkew => "clock_skew",
            Self::NotLinked => "not_linked",
            Self::RelayError => "relay_error",
            Self::TunnelPending => "tunnel_pending",
            Self::TunnelNotEnabled => "tunnel_not_enabled",
            Self::ApprovalPending => "approval_pending",
        }
    }
}
