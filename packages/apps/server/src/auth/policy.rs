//! 认证策略：强度由 server 的可达性决定，不由客户端类型决定（ADR 0006）。

use std::net::SocketAddr;

pub use aacode_contracts::AuthPolicy;

/// 桌面端拉起 server 时设置的环境变量（见 `packages/apps/desktop/src/local_server.rs`）。
pub const MANAGED_BY_ENV: &str = "AACODE_SERVER_MANAGED_BY";

/// 按**实际**监听地址与「谁拉起的」决定策略。
///
/// 绑到 loopback 才是本机专用；`0.0.0.0` 视为对外可达（LAN / Tailscale），
/// 必须配对——即使连的是 127.0.0.1，也不放宽成匿名。
pub fn for_listener(addr: SocketAddr, managed_by_desktop: bool) -> AuthPolicy {
    if !addr.ip().is_loopback() {
        return AuthPolicy::RemoteReachable;
    }
    if managed_by_desktop {
        AuthPolicy::DesktopManagedLocal
    } else {
        AuthPolicy::Loopback
    }
}

/// 是否由桌面端拉起（桌面端 spawn 子进程时设置）。
pub fn managed_by_desktop() -> bool {
    matches!(
        std::env::var(MANAGED_BY_ENV).ok().as_deref(),
        Some("desktop")
    )
}

#[cfg(test)]
mod tests {
    use super::{AuthPolicy, for_listener};
    use std::net::SocketAddr;

    fn addr(text: &str) -> SocketAddr {
        text.parse().unwrap()
    }

    #[test]
    fn loopback_is_local_only() {
        assert_eq!(
            for_listener(addr("127.0.0.1:19999"), false),
            AuthPolicy::Loopback
        );
        assert_eq!(
            for_listener(addr("[::1]:19999"), true),
            AuthPolicy::DesktopManagedLocal
        );
        assert!(AuthPolicy::Loopback.trusts_loopback());
        assert!(!AuthPolicy::DesktopManagedLocal.trusts_loopback());
    }

    /// 对外可达（含 0.0.0.0）一律要求配对，不管是谁拉起的。
    #[test]
    fn reachable_address_requires_pairing() {
        for bind in ["0.0.0.0:19999", "192.168.1.10:19999", "[::]:19999"] {
            let policy = for_listener(addr(bind), true);
            assert_eq!(policy, AuthPolicy::RemoteReachable, "{bind}");
            assert!(policy.pairing_required());
            assert!(!policy.trusts_loopback());
        }
    }
}
