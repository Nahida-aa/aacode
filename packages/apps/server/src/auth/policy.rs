//! 认证策略：强度由 server 的可达性（以及显式开关）决定，不由客户端类型决定（ADR 0006）。

use std::net::SocketAddr;

pub use aacode_contracts::{
    ServerAuthBootstrapMethod, ServerAuthDescriptor, ServerAuthPolicy, ServerAuthSessionMethod,
};

/// 桌面端拉起 server 时设置的环境变量（见 `packages/apps/desktop/src/local_server.rs`）。
pub const MANAGED_BY_ENV: &str = "AACODE_SERVER_MANAGED_BY";

/// 关掉认证（`--unsafe-no-auth` 的等价环境变量，取值 1/true/yes）。
pub const UNSAFE_NO_AUTH_ENV: &str = "AACODE_UNSAFE_NO_AUTH";

/// 浏览器会话 Cookie 名前缀；后面接端口——Cookie 不按端口隔离，
/// 同机跑两个 server 时同名会互相覆盖。
const SESSION_COOKIE_PREFIX: &str = "aacode_session";

/// 按**实际**监听地址与「谁拉起的」决定策略。
///
/// 绑到 loopback 才是本机专用；`0.0.0.0` 视为对外可达（LAN / Tailscale），
/// 必须配对——即使连的是 127.0.0.1，也不放宽成匿名。
pub fn for_listener(addr: SocketAddr, managed_by_desktop: bool) -> ServerAuthPolicy {
    if !addr.ip().is_loopback() {
        return ServerAuthPolicy::RemoteReachable;
    }
    if managed_by_desktop {
        ServerAuthPolicy::DesktopManagedLocal
    } else {
        ServerAuthPolicy::LoopbackBrowser
    }
}

/// 完整策略：显式关闭认证优先于按地址分档（开关本身会打印警告）。
pub fn resolve(
    addr: SocketAddr,
    managed_by_desktop: bool,
    unsafe_no_auth: bool,
) -> ServerAuthPolicy {
    if unsafe_no_auth {
        return ServerAuthPolicy::UnsafeNoAuth;
    }
    for_listener(addr, managed_by_desktop)
}

/// 把策略展开成 wire 上的认证描述：可用哪些引导方式、哪些会话方式。
pub fn descriptor(
    policy: ServerAuthPolicy,
    port: u16,
    managed_by_desktop: bool,
) -> ServerAuthDescriptor {
    if !policy.requires_auth() {
        return ServerAuthDescriptor {
            policy,
            ..Default::default()
        };
    }
    let bootstrap_methods = match policy {
        // 桌面端拉起：同机读引导文件即可，不需要人工输入。
        ServerAuthPolicy::DesktopManagedLocal => vec![ServerAuthBootstrapMethod::DesktopBootstrap],
        // 桌面端拉起又对外可达：本机走近路，其它设备走配对码。
        ServerAuthPolicy::RemoteReachable if managed_by_desktop => vec![
            ServerAuthBootstrapMethod::DesktopBootstrap,
            ServerAuthBootstrapMethod::OneTimeToken,
        ],
        // 用户自己起的 server（含只监听 loopback 的）：配对码是唯一入口，
        // 浏览器也一样——loopback 信任只对「地址可达」生效，扫码路径仍是显式的。
        _ => vec![ServerAuthBootstrapMethod::OneTimeToken],
    };
    ServerAuthDescriptor {
        policy,
        bootstrap_methods,
        session_methods: vec![
            ServerAuthSessionMethod::BrowserSessionCookie,
            ServerAuthSessionMethod::BearerAccessToken,
        ],
        session_cookie_name: Some(format!("{SESSION_COOKIE_PREFIX}_{port}")),
    }
}

/// 是否由桌面端拉起（桌面端 spawn 子进程时设置）。
pub fn managed_by_desktop() -> bool {
    matches!(
        std::env::var(MANAGED_BY_ENV).ok().as_deref(),
        Some("desktop")
    )
}

/// 环境变量里的无认证开关。
pub fn unsafe_no_auth_from_env() -> bool {
    std::env::var(UNSAFE_NO_AUTH_ENV)
        .ok()
        .is_some_and(|value| matches!(value.trim(), "1" | "true" | "yes"))
}

#[cfg(test)]
mod tests {
    use super::{ServerAuthBootstrapMethod, ServerAuthPolicy, ServerAuthSessionMethod, descriptor, for_listener, resolve};
    use std::net::SocketAddr;

    fn addr(text: &str) -> SocketAddr {
        text.parse().unwrap()
    }

    #[test]
    fn loopback_is_local_only() {
        assert_eq!(
            for_listener(addr("127.0.0.1:19999"), false),
            ServerAuthPolicy::LoopbackBrowser
        );
        assert_eq!(
            for_listener(addr("[::1]:19999"), true),
            ServerAuthPolicy::DesktopManagedLocal
        );
        assert!(ServerAuthPolicy::LoopbackBrowser.trusts_loopback());
        assert!(!ServerAuthPolicy::DesktopManagedLocal.trusts_loopback());
    }

    /// 对外可达（含 0.0.0.0）一律要求配对，不管是谁拉起的。
    #[test]
    fn reachable_address_requires_pairing() {
        for bind in ["0.0.0.0:19999", "192.168.1.10:19999", "[::]:19999"] {
            let policy = for_listener(addr(bind), true);
            assert_eq!(policy, ServerAuthPolicy::RemoteReachable, "{bind}");
            assert!(policy.pairing_required());
            assert!(!policy.trusts_loopback());
        }
    }

    /// 显式关闭认证压过地址分档：哪怕绑的是对外地址。
    #[test]
    fn unsafe_no_auth_overrides_listener() {
        let policy = resolve(addr("0.0.0.0:19999"), true, true);
        assert_eq!(policy, ServerAuthPolicy::UnsafeNoAuth);
        assert!(!policy.requires_auth());
        let auth = descriptor(policy, 19999, true);
        assert!(auth.bootstrap_methods.is_empty());
        assert!(auth.session_methods.is_empty());
        assert!(auth.session_cookie_name.is_none());
    }

    /// 桌面托管本机：只靠引导文件；用户自起：只靠配对码。
    #[test]
    fn bootstrap_methods_follow_policy() {
        assert_eq!(
            descriptor(ServerAuthPolicy::DesktopManagedLocal, 19999, true).bootstrap_methods,
            [ServerAuthBootstrapMethod::DesktopBootstrap]
        );
        assert_eq!(
            descriptor(ServerAuthPolicy::LoopbackBrowser, 19999, false).bootstrap_methods,
            [ServerAuthBootstrapMethod::OneTimeToken]
        );
        assert_eq!(
            descriptor(ServerAuthPolicy::RemoteReachable, 19999, true).bootstrap_methods,
            [
                ServerAuthBootstrapMethod::DesktopBootstrap,
                ServerAuthBootstrapMethod::OneTimeToken
            ]
        );
        assert_eq!(
            descriptor(ServerAuthPolicy::RemoteReachable, 19999, false).bootstrap_methods,
            [ServerAuthBootstrapMethod::OneTimeToken]
        );
    }

    /// Cookie 名带端口，避免同机多个 server 互相覆盖；两种会话方式都声明。
    #[test]
    fn descriptor_declares_cookie_session() {
        let auth = descriptor(ServerAuthPolicy::RemoteReachable, 20001, false);
        assert_eq!(
            auth.session_cookie_name.as_deref(),
            Some("aacode_session_20001")
        );
        assert!(auth.supports(ServerAuthSessionMethod::BrowserSessionCookie));
        assert!(auth.supports(ServerAuthSessionMethod::BearerAccessToken));
    }
}
