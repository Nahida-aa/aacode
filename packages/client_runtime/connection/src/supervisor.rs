//! 连接 supervisor 的完整状态（对齐 t3code `SupervisorConnectionState`）。
//!
//! `ConnectionState` 是给 UI 消费的**投影**（3 态：未连/同步中/就绪），
//! 这里保留完整事实（6 态 phase + 失败详情 + 重试信息），供 diagnosis 模块
//! 生成用户可读的诊断。无数据源的字段保留结构、恒为缺省值（与 t3code 同构）。

use aacode_contracts::ConnectFailure;

/// 网络状态（对齐 t3code `NetworkStatus`）。aacode 暂无平台网络监听，恒 Unknown。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetworkStatus {
    #[default]
    Unknown,
    Offline,
    Online,
}

/// supervisor 的 6 态阶段（对齐 t3code `SupervisorConnectionPhase`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SupervisorConnectionPhase {
    /// 可用但没在连（初始 / desired=false）。
    #[default]
    Available,
    /// 明确离线（网络离线 / 隧道释放）。
    Offline,
    /// 正在连接（探测 / 握手 / 认证）。
    Connecting,
    /// 可重试失败，退避中。
    Backoff,
    /// 已连接。
    Connected,
    /// 被阻断，需要用户介入（凭据 / 配置 / 权限 / 版本）。
    Blocked,
}

/// 连接尝试的阶段（对齐 t3code `ConnectionAttemptStage`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectionAttemptStage {
    #[default]
    Preparing,
    Opening,
    Synchronizing,
}

/// supervisor 完整状态（对齐 t3code `SupervisorConnectionState`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorConnectionState {
    pub desired: bool,
    pub network: NetworkStatus,
    pub phase: SupervisorConnectionPhase,
    pub stage: Option<ConnectionAttemptStage>,
    pub attempt: u32,
    pub generation: u32,
    pub last_failure: Option<ConnectFailure>,
    /// 下次重试的 epoch 毫秒（clock::now_millis 基准）。
    pub retry_at: Option<u64>,
    /// 连接过程中拒绝过本设备凭据的 route id（aacode 暂无数据源，恒空）。
    pub refused_route_ids: Vec<String>,
}

impl Default for SupervisorConnectionState {
    fn default() -> Self {
        Self {
            desired: false,
            network: NetworkStatus::Unknown,
            phase: SupervisorConnectionPhase::Available,
            stage: None,
            attempt: 0,
            generation: 0,
            last_failure: None,
            retry_at: None,
            refused_route_ids: Vec::new(),
        }
    }
}

/// UI 消费的投影阶段（对齐 t3code `ConnectionProjectionPhase`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionProjectionPhase {
    Disconnected,
    Synchronizing,
    Ready,
}

impl SupervisorConnectionState {
    /// connecting → Synchronizing；connected → Ready；其余 → Disconnected。
    pub fn projection_phase(&self) -> ConnectionProjectionPhase {
        match self.phase {
            SupervisorConnectionPhase::Connecting => ConnectionProjectionPhase::Synchronizing,
            SupervisorConnectionPhase::Connected => ConnectionProjectionPhase::Ready,
            SupervisorConnectionPhase::Available
            | SupervisorConnectionPhase::Offline
            | SupervisorConnectionPhase::Backoff
            | SupervisorConnectionPhase::Blocked => ConnectionProjectionPhase::Disconnected,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_folds_phases_to_three_states() {
        let mut state = SupervisorConnectionState::default();
        assert_eq!(state.projection_phase(), ConnectionProjectionPhase::Disconnected);
        state.phase = SupervisorConnectionPhase::Connecting;
        assert_eq!(state.projection_phase(), ConnectionProjectionPhase::Synchronizing);
        state.phase = SupervisorConnectionPhase::Connected;
        assert_eq!(state.projection_phase(), ConnectionProjectionPhase::Ready);
        state.phase = SupervisorConnectionPhase::Offline;
        assert_eq!(state.projection_phase(), ConnectionProjectionPhase::Disconnected);
        state.phase = SupervisorConnectionPhase::Backoff;
        assert_eq!(state.projection_phase(), ConnectionProjectionPhase::Disconnected);
        state.phase = SupervisorConnectionPhase::Blocked;
        assert_eq!(state.projection_phase(), ConnectionProjectionPhase::Disconnected);
    }
}
