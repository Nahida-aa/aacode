//! 诊断三段式：locate → present → text（对齐 t3code diagnosis.ts）。

use aacode_contracts::{ConnectionHop, FailureReason};

use super::model::{
    Cause, ConnectionDiagnosis, ConnectionDiagnosisHop, ConnectionHopResult, DiagnosisInput,
    Located,
};
use crate::supervisor::{NetworkStatus, SupervisorConnectionPhase, SupervisorConnectionState};

/// "服务不回答"类 cause（对齐 t3code NOT_ANSWERING）。
fn not_answering(cause: Option<Cause>) -> bool {
    matches!(cause, Some(Cause::OriginUnreachable | Cause::InvalidResponse))
}

/// 8 条优先级定位失败点（对齐 t3code locate()）。
pub fn locate(input: &DiagnosisInput<'_>) -> Option<Located> {
    let state = input.state;
    let failure = state.last_failure.as_ref();

    // 1. 本机离线优先于一切。
    if state.network == NetworkStatus::Offline || state.phase == SupervisorConnectionPhase::Offline {
        return Some(Located {
            hop: ConnectionHop::Device,
            cause: Some(Cause::Offline),
            guessed: false,
        });
    }
    // 2. 服务端版本过旧（aacode 无 serverUpdateRequired 数据源，此分支暂不可达）。
    // 3. 会话仍在加载。
    if failure.is_some_and(|f| f.reason == FailureReason::SessionPending) {
        return Some(Located {
            hop: ConnectionHop::Device,
            cause: Some(Cause::SessionPending),
            guessed: false,
        });
    }
    // 4. failure 已点名 hop：直接采用。
    if let Some(failure) = failure
        && let Some(hop) = failure.hop
    {
        return Some(Located {
            hop,
            cause: failure.failure_cause.as_ref().map(|cause| Cause::from(cause.clone())),
            guessed: false,
        });
    }
    // 5. failure 未点名 hop：按 reason 推断，标记 guessed。
    if let Some(failure) = failure {
        let unreachable = matches!(
            failure.reason,
            FailureReason::Network | FailureReason::Timeout | FailureReason::Transport
        );
        let via = failure.via.unwrap_or(input.via);
        return Some(Located {
            hop: if unreachable
                && via == aacode_contracts::ConnectionVia::Relay
            {
                ConnectionHop::Tunnel
            } else {
                ConnectionHop::Server
            },
            cause: None,
            guessed: true,
        });
    }
    // 6~8. 没有连接失败时，才用 relay 健康检查（aacode 恒 None）。
    let status = input.relay_status.as_ref()?;
    if !status.status_offline {
        return None;
    }
    if status.offline_reason.as_deref() == Some("tunnel_released") {
        return Some(Located {
            hop: ConnectionHop::Tunnel,
            cause: Some(Cause::Released),
            guessed: false,
        });
    }
    let cause = status.endpoint_failure.as_ref().map(|cause| Cause::from(cause.clone()));
    Some(Located {
        hop: if not_answering(cause) {
            ConnectionHop::Server
        } else {
            ConnectionHop::Tunnel
        },
        cause,
        guessed: false,
    })
}

/// hop 顺序：relay 路径 [device, relay, tunnel, server]，direct 路径 [device, server]。
fn hop_order(via: aacode_contracts::ConnectionVia) -> &'static [ConnectionHop] {
    match via {
        aacode_contracts::ConnectionVia::Relay => &[
            ConnectionHop::Device,
            ConnectionHop::Relay,
            ConnectionHop::Tunnel,
            ConnectionHop::Server,
        ],
        aacode_contracts::ConnectionVia::Direct => &[ConnectionHop::Device, ConnectionHop::Server],
    }
}

fn hop_label(hop: ConnectionHop, host: &str) -> String {
    match hop {
        ConnectionHop::Device => "本机".to_owned(),
        ConnectionHop::Relay => "中转服务".to_owned(),
        ConnectionHop::Tunnel => format!("{host} 的隧道"),
        ConnectionHop::Server => format!("{host} 上的 server"),
    }
}

/// headline：按 cause 精确文案，否则按 hop + reason 兜底（中文，对齐 t3code 语义）。
fn headline(host: &str, located: &Located, input: &DiagnosisInput<'_>) -> String {
    let reason = input.state.last_failure.as_ref().map(|f| &f.reason);
    if let Some(cause) = located.cause {
        let text = match cause {
            Cause::Offline => "本机处于离线状态".to_owned(),
            Cause::SessionPending => "本机仍在加载登录状态".to_owned(),
            Cause::ApprovalPending => format!("{host} 正在等待批准此设备"),
            Cause::Outdated => format!("{host} 运行的 server 版本过旧"),
            Cause::ClockSkew => "本机时钟不准确".to_owned(),
            Cause::NotLinked => format!("{host} 未关联到你的账号"),
            Cause::RelayError => "中转服务返回错误".to_owned(),
            Cause::TunnelPending => format!("{host} 的隧道仍在建立中"),
            Cause::TunnelNotEnabled => format!("{host} 未开启隧道"),
            Cause::Released | Cause::TunnelDown => format!("{host} 的隧道已断开"),
            Cause::OriginUnreachable => format!("隧道正常，但 {host} 上的 server 没有响应"),
            Cause::InvalidResponse => format!("{host} 上的 server 返回了意外应答"),
            Cause::Dns => format!("{host} 的隧道地址无法解析"),
            Cause::Tls => format!("与 {host} 隧道的安全连接失败"),
            Cause::Refused => format!("{host} 的隧道拒绝连接"),
            Cause::Timeout => format!("{host} 响应超时"),
            Cause::Unknown => String::new(),
        };
        if !text.is_empty() {
            return text;
        }
    }
    match located.hop {
        ConnectionHop::Device => "本机无法准备连接".to_owned(),
        ConnectionHop::Relay => match reason {
            Some(FailureReason::Authentication) => "中转服务未接受此设备的登录".to_owned(),
            _ => "本机无法连接中转服务".to_owned(),
        },
        ConnectionHop::Tunnel => match reason {
            Some(FailureReason::Network | FailureReason::Transport | FailureReason::Timeout) => {
                format!("本机无法连接 {host} 的隧道")
            }
            _ => format!("中转服务无法连接 {host} 的隧道"),
        },
        ConnectionHop::Server => match reason {
            Some(FailureReason::Authentication | FailureReason::Permission) => {
                format!("{host} 上的 server 未接受此设备")
            }
            _ => format!("{host} 上的 server 没有响应"),
        },
    }
}

/// 建议步骤（中文简化版，对齐 t3code steps 的语义分类）。
fn steps(host: &str, located: &Located) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(cause) = located.cause {
        let step = match cause {
            Cause::Offline => Some("检查本机网络连接".to_owned()),
            Cause::SessionPending => Some("等待登录完成，然后重试".to_owned()),
            Cause::ApprovalPending => Some(format!("在 {host} 上批准此设备，然后重试")),
            Cause::Outdated => Some(format!("升级 {host} 上的 server 版本")),
            Cause::ClockSkew => Some("在两端开启自动时间同步".to_owned()),
            Cause::NotLinked | Cause::TunnelNotEnabled => {
                Some(format!("确认 {host} 已开启远程访问"))
            }
            Cause::RelayError => Some("稍后重试；若持续失败请上报".to_owned()),
            Cause::TunnelPending => Some(format!("等待 {host} 的隧道建立完成")),
            Cause::Released | Cause::TunnelDown => {
                Some(format!("确认 {host} 在线，并检查本机 VPN / 防火墙"))
            }
            Cause::OriginUnreachable | Cause::InvalidResponse => {
                Some(format!("重启 {host} 上的 server，然后重试"))
            }
            Cause::Dns | Cause::Tls | Cause::Refused | Cause::Timeout | Cause::Unknown => {
                Some(format!("确认 {host} 在线，然后重试"))
            }
        };
        if let Some(step) = step {
            out.push(step);
        }
    }
    if out.is_empty() {
        out.push(match located.hop {
            ConnectionHop::Device => "检查本机网络与防火墙设置，然后重试".to_owned(),
            ConnectionHop::Relay => "重新登录，或检查本机代理 / 防火墙".to_owned(),
            ConnectionHop::Tunnel => format!("确认 {host} 在线，检查本机 VPN / DNS 过滤"),
            ConnectionHop::Server => format!("确认 {host} 上的 server 正在运行，然后重试"),
        });
    }
    out
}

/// 生成用户可读诊断（对齐 t3code presentConnectionDiagnosis）。
pub fn present(input: &DiagnosisInput<'_>) -> Option<ConnectionDiagnosis> {
    let located = locate(input)?;
    // relayPath 对齐 t3code：hop 是 relay/tunnel，或无失败但 relay 健康检查离线，
    // 或 (failure.via ?? input.via) == relay。
    let failure = input.state.last_failure.as_ref();
    let relay_path = matches!(located.hop, ConnectionHop::Relay | ConnectionHop::Tunnel)
        || (failure.is_none()
            && input
                .relay_status
                .as_ref()
                .is_some_and(|status| status.status_offline))
        || failure.and_then(|f| f.via).unwrap_or(input.via)
            == aacode_contracts::ConnectionVia::Relay;
    let order = hop_order(if relay_path {
        aacode_contracts::ConnectionVia::Relay
    } else {
        aacode_contracts::ConnectionVia::Direct
    });
    let failed_index = order.iter().position(|hop| *hop == located.hop);
    let hops: Vec<ConnectionDiagnosisHop> = order
        .iter()
        .enumerate()
        .map(|(index, hop)| {
            let result = if Some(index) == failed_index {
                ConnectionHopResult::Failed
            } else if failed_index.is_some_and(|failed| index < failed) && !located.guessed {
                ConnectionHopResult::Ok
            } else {
                ConnectionHopResult::Unchecked
            };
            ConnectionDiagnosisHop {
                hop: *hop,
                label: hop_label(*hop, &input.host_label),
                result,
            }
        })
        .collect();

    let state = input.state;
    let failure = state.last_failure.as_ref();
    let mut facts: Vec<(String, String)> = Vec::new();
    let mut add = |label: &str, value: Option<String>| {
        if let Some(value) = value
            && !value.is_empty()
        {
            facts.push((label.to_owned(), value));
        }
    };
    add(
        "原因",
        Some(
            located
                .cause
                .map(|c| c.as_str().to_owned())
                .or_else(|| failure.map(|f| format!("{:?}", f.reason)))
                .unwrap_or_default(),
        ),
    );
    add(
        "HTTP 状态",
        failure.and_then(|f| f.http_status).map(|s| s.to_string()),
    );
    add(
        "尝试次数",
        (state.attempt > 0).then(|| state.attempt.to_string()),
    );
    add("下次重试", state.retry_at.map(|at| at.to_string()));
    add(
        "路由",
        Some(if relay_path { "中转" } else { "直连" }.to_owned()),
    );
    add("客户端版本", input.client_version.clone());
    add("服务端版本", input.server_version.clone());
    add("错误", failure.map(|f| f.detail.clone()));
    // Trace ID：aacode 暂无数据源。

    Some(ConnectionDiagnosis {
        headline: headline(&input.host_label, &located, input),
        hops,
        steps: steps(&input.host_label, &located),
        facts,
        more_info_url: None,
    })
}

/// 便捷入口：只有结构化失败时生成诊断文本（CLI 等没有完整 supervisor 快照的消费者）。
pub fn text_for_failure(
    host: &str,
    failure: aacode_contracts::ConnectFailure,
    via: aacode_contracts::ConnectionVia,
) -> String {
    let state = SupervisorConnectionState {
        last_failure: Some(failure),
        ..SupervisorConnectionState::default()
    };
    let input = DiagnosisInput {
        host_label: host.to_owned(),
        state: &state,
        via,
        relay_status: None,
        client_version: None,
        server_version: None,
    };
    match present(&input) {
        Some(diagnosis) => text(host, &diagnosis),
        None => format!("与 {host} 的连接失败"),
    }
}

/// 纯文本诊断块（对齐 t3code connectionDiagnosisText，供复制举报）。
pub fn text(host: &str, diagnosis: &ConnectionDiagnosis) -> String {
    let mut out = format!("与 {host} 的连接：{}\n\n", diagnosis.headline);
    for hop in &diagnosis.hops {
        let mark = match hop.result {
            ConnectionHopResult::Ok => "ok",
            ConnectionHopResult::Failed => "FAILED",
            ConnectionHopResult::Unchecked => "not checked",
        };
        out.push_str(&format!("{}: {}\n", hop.label, mark));
    }
    if !diagnosis.steps.is_empty() {
        out.push('\n');
        for (index, step) in diagnosis.steps.iter().enumerate() {
            out.push_str(&format!("{}. {}\n", index + 1, step));
        }
    }
    if !diagnosis.facts.is_empty() {
        out.push('\n');
        for (label, value) in &diagnosis.facts {
            out.push_str(&format!("{}: {}\n", label, value));
        }
    }
    if let Some(url) = &diagnosis.more_info_url {
        out.push_str(&format!("\n更多信息: {url}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::supervisor::SupervisorConnectionState;
    use aacode_contracts::{
        ConnectFailure, ConnectionHop, ConnectionVia, FailureCause, FailureReason,
    };

    fn input(
        state: &SupervisorConnectionState,
        via: ConnectionVia,
    ) -> DiagnosisInput<'_> {
        DiagnosisInput {
            host_label: "Mac mini".to_owned(),
            state,
            via,
            relay_status: None,
            client_version: None,
            server_version: None,
        }
    }

    fn state_with(failure: ConnectFailure) -> SupervisorConnectionState {
        SupervisorConnectionState {
            phase: SupervisorConnectionPhase::Blocked,
            last_failure: Some(failure),
            ..SupervisorConnectionState::default()
        }
    }

    fn failure(reason: FailureReason, cause: Option<FailureCause>, hop: Option<ConnectionHop>) -> ConnectFailure {
        ConnectFailure {
            reason,
            detail: "test failure".to_owned(),
            hop,
            via: None,
            failure_cause: cause,
            http_status: None,
        }
    }

    #[test]
    fn origin_unreachable_marks_server_failed_after_three_ok_hops() {
        let state = state_with(failure(
            FailureReason::RemoteUnavailable,
            Some(FailureCause::OriginUnreachable),
            Some(ConnectionHop::Server),
        ));
        let diagnosis = present(&input(&state, ConnectionVia::Relay)).unwrap();
        let results: Vec<_> = diagnosis.hops.iter().map(|h| h.result).collect();
        assert_eq!(
            results,
            vec![
                ConnectionHopResult::Ok,
                ConnectionHopResult::Ok,
                ConnectionHopResult::Ok,
                ConnectionHopResult::Failed,
            ]
        );
        assert!(diagnosis.headline.contains("没有响应"));
    }

    #[test]
    fn failure_via_overrides_input_via() {
        let mut f = failure(FailureReason::Network, None, None);
        f.via = Some(ConnectionVia::Relay);
        let state = state_with(f);
        // input 说 direct，但 failure.via=relay → tunnel 路径。
        let diagnosis = present(&input(&state, ConnectionVia::Direct)).unwrap();
        assert_eq!(diagnosis.hops.len(), 4, "failure 的 via 优先于 input.via");
        assert!(diagnosis.headline.contains("隧道"));
    }

    #[test]
    fn network_failure_without_hop_marks_tunnel_on_relay_path() {
        let state = state_with(failure(FailureReason::Network, None, None));
        let located = locate(&input(&state, ConnectionVia::Relay)).unwrap();
        assert_eq!(located.hop, ConnectionHop::Tunnel);
        assert!(located.guessed);
        let diagnosis = present(&input(&state, ConnectionVia::Relay)).unwrap();
        assert_eq!(diagnosis.hops[0].result, ConnectionHopResult::Unchecked, "guessed 前置 hop 也 unchecked");
    }

    #[test]
    fn relay_error_has_own_headline_and_is_not_attributed_to_device() {
        let state = state_with(failure(
            FailureReason::RelayUnavailable,
            Some(FailureCause::RelayError),
            Some(ConnectionHop::Relay),
        ));
        let diagnosis = present(&input(&state, ConnectionVia::Relay)).unwrap();
        assert_eq!(diagnosis.headline, "中转服务返回错误");
        assert!(!diagnosis.steps.iter().any(|s| s.contains("本机网络")));
    }

    #[test]
    fn network_offline_locates_device_first() {
        let mut state = state_with(failure(
            FailureReason::Network,
            Some(FailureCause::TunnelDown),
            Some(ConnectionHop::Server),
        ));
        state.network = NetworkStatus::Offline;
        let diagnosis = present(&input(&state, ConnectionVia::Direct)).unwrap();
        assert_eq!(diagnosis.hops[0].result, ConnectionHopResult::Failed);
        assert_eq!(diagnosis.headline, "本机处于离线状态");
    }

    #[test]
    fn relay_status_used_only_when_no_connect_failure() {
        let state = SupervisorConnectionState {
            phase: SupervisorConnectionPhase::Available,
            ..SupervisorConnectionState::default()
        };
        let mut diag_input = input(&state, ConnectionVia::Relay);
        diag_input.relay_status = Some(crate::diagnosis::RelayStatus {
            status_offline: true,
            offline_reason: None,
            endpoint_failure: Some(FailureCause::TunnelDown),
            endpoint_status: None,
        });
        let located = locate(&diag_input).unwrap();
        assert_eq!(located.hop, ConnectionHop::Tunnel);
        assert_eq!(located.cause, Some(Cause::TunnelDown));
    }

    #[test]
    fn session_pending_locates_device() {
        let state = state_with(failure(FailureReason::SessionPending, None, Some(ConnectionHop::Server)));
        let located = locate(&input(&state, ConnectionVia::Direct)).unwrap();
        assert_eq!(located.hop, ConnectionHop::Device);
        assert_eq!(located.cause, Some(Cause::SessionPending));
    }

    #[test]
    fn approval_pending_step_is_present() {
        let state = state_with(failure(
            FailureReason::ApprovalPending,
            Some(FailureCause::ApprovalPending),
            Some(ConnectionHop::Device),
        ));
        let diagnosis = present(&input(&state, ConnectionVia::Relay)).unwrap();
        assert!(diagnosis.steps.iter().any(|s| s.contains("批准")));
    }

    #[test]
    fn direct_route_has_two_hops() {
        let state = state_with(failure(FailureReason::Timeout, None, Some(ConnectionHop::Server)));
        let diagnosis = present(&input(&state, ConnectionVia::Direct)).unwrap();
        assert_eq!(diagnosis.hops.len(), 2);
    }

    #[test]
    fn facts_include_cause_and_detail() {
        let state = state_with(failure(FailureReason::Network, None, Some(ConnectionHop::Server)));
        let diagnosis = present(&input(&state, ConnectionVia::Direct)).unwrap();
        assert!(diagnosis.facts.iter().any(|(k, _)| k == "原因"));
        assert!(diagnosis.facts.iter().any(|(k, _)| k == "错误"));
    }

    #[test]
    fn text_contains_headline_and_hops() {
        let state = state_with(failure(FailureReason::Network, None, Some(ConnectionHop::Server)));
        let diagnosis = present(&input(&state, ConnectionVia::Direct)).unwrap();
        let text = text("Mac mini", &diagnosis);
        assert!(text.contains("Mac mini"));
        assert!(text.contains("FAILED"));
    }
}
