//! 怎么到达 server（路由描述）。**不含凭据**，也不含已解析地址。
//!
//! 传输层只接手解析后的 [`aacode_transport::Endpoint`]；把 target 变成地址是
//! 本模块与 [`crate::profile`] 的活：主环境自带地址，存档直连同址要按
//! `ConnectionId` 去 [`crate::ConnectionProfiles`] 查，relay / SSH 还没有实现。

/// 一次连接的到达方式。
///
/// 变体自带各自需要的引用（而不是塞一个万能地址字段）：主环境直接给地址，
/// 存档直连 / SSH 给接入配置 id，relay 给对端标识。
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind")]
pub enum ConnectionTarget {
    /// **主环境**：本客户端自带 / 托管它的那台 server。
    ///
    /// 地址与凭据都由宿主或页面给出（桌面端内置、网页端同源托管），不落接入配置、
    /// 也不落凭据；**不承诺是 loopback**——网页端的主环境可能是远端地址。
    /// 今天唯一的来源是同机 `local_server.json`，但变体本身不假设本机。
    /// TODO(web)：同源托管且 server 能注入凭据时，网页端也可走这条，而不是带配对码直连。
    Primary { host: String },
    /// 存档直连：地址（以及校验用的 `environment_id`）按 `connection_id` 从
    /// [`crate::ConnectionProfiles`] 取，凭据按同一个 id 从 [`crate::Credentials`] 取。
    Bearer { connection_id: String },
    /// 云端中转（T3 Connect 式）：只有对端标识，端点与授权由 relay 换取。
    /// TODO(relay)：尚未实现，解析时返回 [`aacode_transport::ConnectError::Unsupported`]。
    Relay { environment_id: String },
    /// SSH 隧道：凭据库里的 SSH 配置负责建隧道，再在隧道上握手。
    /// TODO(ssh)：尚未实现，解析时返回 [`aacode_transport::ConnectError::Unsupported`]。
    Ssh { connection_id: String },
}

impl ConnectionTarget {
    /// 主环境入口（地址与凭据随宿主 / 页面下发）。
    pub fn primary(host: impl Into<String>) -> Self {
        Self::Primary { host: host.into() }
    }

    /// 存档直连：地址与凭据都按这个接入配置 id 取。
    pub fn bearer(connection_id: impl Into<String>) -> Self {
        Self::Bearer {
            connection_id: connection_id.into(),
        }
    }

    /// 云端中转（尚未实现）。
    pub fn relay(environment_id: impl Into<String>) -> Self {
        Self::Relay {
            environment_id: environment_id.into(),
        }
    }

    /// SSH 隧道（尚未实现）。
    pub fn ssh(connection_id: impl Into<String>) -> Self {
        Self::Ssh {
            connection_id: connection_id.into(),
        }
    }

    /// 展示用的标识，**不是地址**：主环境是 host，其余是接入配置 / 对端引用。
    ///
    /// 它可能出现在目录条目、状态栏与日志里；拿它去连（当 `Endpoint` 用）是错的。
    pub fn reference(&self) -> &str {
        match self {
            Self::Primary { host } => host,
            Self::Bearer { connection_id } => connection_id,
            Self::Relay { environment_id } => environment_id,
            Self::Ssh { connection_id } => connection_id,
        }
    }

    /// 直连地址（只有主环境 / 存档直连有；relay / SSH 要经过解析才有端点）。
    pub fn host(&self) -> Option<&str> {
        match self {
            Self::Primary { host } => Some(host),
            _ => None,
        }
    }

    /// 接入配置 id：存档直连 / SSH 有，主环境与 relay 没有。
    pub fn connection_id(&self) -> Option<&str> {
        match self {
            Self::Bearer { connection_id } | Self::Ssh { connection_id } => Some(connection_id),
            _ => None,
        }
    }

    /// 这条路由属于哪一类（选中继/本地优先时用）。
    ///
    /// 存档直连的地址在接入配置里，这里拿不到，返回 `None`——调用方按
    /// [`crate::ConnectionProfiles`] 解析出地址后再用 [`classify_host`] 分类。
    pub fn route_kind(&self) -> Option<RouteKind> {
        match self {
            Self::Relay { .. } => Some(RouteKind::Relay),
            Self::Ssh { .. } => Some(RouteKind::Ssh),
            Self::Primary { host } => Some(classify_host(host)),
            Self::Bearer { .. } => None,
        }
    }
}

/// 路由按「离客户端多近」分类，对齐 t3code 的选路顺序
/// （loopback → lan → tailnet → public → ssh → relay）。
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub enum RouteKind {
    Loopback,
    Lan,
    Tailnet,
    Public,
    Ssh,
    Relay,
}

/// 按地址/域名判断路由类别。
///
/// - `localhost` / 回环 IP → [`RouteKind::Loopback`]
/// - 私有网段（10/8、172.16/12、192.168/16、fc00::/7、链路本地）→ [`RouteKind::Lan`]
/// - `*.ts.net`（Tailscale MagicDNS）→ [`RouteKind::Tailnet`]
/// - 其余 → [`RouteKind::Public`]
///
/// 只做分类，不探测可达性；endpoint 是否真的通由连接过程决定。
pub fn classify_host(host: &str) -> RouteKind {
    let hostname = strip_port(host);
    if hostname.eq_ignore_ascii_case("localhost") {
        return RouteKind::Loopback;
    }
    if let Ok(ip) = hostname.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(ip) if ip.is_loopback() => RouteKind::Loopback,
            std::net::IpAddr::V4(ip) if ip.is_private() || ip.is_link_local() => RouteKind::Lan,
            std::net::IpAddr::V6(ip) if ip.is_loopback() => RouteKind::Loopback,
            std::net::IpAddr::V6(ip) => match ip.segments()[0] & 0xfe00 {
                // fc00::/7（唯一本地地址）与 fe80::/10（链路本地）。
                0xfc00 | 0xfe80 => RouteKind::Lan,
                _ => RouteKind::Public,
            },
            _ => RouteKind::Public,
        };
    }
    if hostname.ends_with(".ts.net") || hostname == "ts.net" {
        return RouteKind::Tailnet;
    }
    RouteKind::Public
}

/// 去掉 `host:port` 里的端口；IPv6 用 `[addr]:port` 表示。
fn strip_port(host: &str) -> &str {
    let host = host.trim();
    if let Some(rest) = host.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    // 只有一个冒号时才是 host:port；IPv6 裸地址有多个冒号，保持原样。
    match host.rsplit_once(':') {
        Some((head, tail)) if !head.contains(':') && tail.chars().all(|c| c.is_ascii_digit()) => head,
        _ => host,
    }
}

#[cfg(test)]
mod tests {
    use super::{ConnectionTarget, RouteKind, classify_host};

    #[test]
    fn classifies_common_hosts() {
        assert_eq!(classify_host("127.0.0.1:19999"), RouteKind::Loopback);
        assert_eq!(classify_host("localhost"), RouteKind::Loopback);
        assert_eq!(classify_host("[::1]:19999"), RouteKind::Loopback);
        assert_eq!(classify_host("192.168.1.5:19999"), RouteKind::Lan);
        assert_eq!(classify_host("10.0.0.9"), RouteKind::Lan);
        assert_eq!(classify_host("fd7a:115c:a1e0::1"), RouteKind::Lan);
        assert_eq!(classify_host("box.tailnet.ts.net"), RouteKind::Tailnet);
        assert_eq!(classify_host("example.com:443"), RouteKind::Public);
        assert_eq!(classify_host("8.8.8.8"), RouteKind::Public);
    }

    #[test]
    fn target_kind_covers_every_variant() {
        assert_eq!(
            ConnectionTarget::primary("127.0.0.1:1").route_kind(),
            Some(RouteKind::Loopback)
        );
        // 存档直连的地址不在 target 里，解析前无法分类。
        assert_eq!(ConnectionTarget::bearer("conn-1").route_kind(), None);
        assert_eq!(
            ConnectionTarget::relay("env-1").route_kind(),
            Some(RouteKind::Relay)
        );
        assert_eq!(
            ConnectionTarget::ssh("conn-2").route_kind(),
            Some(RouteKind::Ssh)
        );
    }

    #[test]
    fn target_roundtrips_through_json() {
        for target in [
            ConnectionTarget::primary("10.0.0.1:19999"),
            ConnectionTarget::bearer("conn-1"),
            ConnectionTarget::relay("env-1"),
            ConnectionTarget::ssh("conn-2"),
        ] {
            let text = serde_json::to_string(&target).unwrap();
            let back: ConnectionTarget = serde_json::from_str(&text).unwrap();
            assert_eq!(back, target);
        }
    }
}
