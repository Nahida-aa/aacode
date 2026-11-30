//! 怎么到达 server（路由描述）。**不含凭据**，也不含已解析地址。
//!
//! 传输层只接手解析后的 [`aacode_transport::Endpoint`]；把 target 变成地址是
//! 本模块与 [`crate::profile`] 的活：主环境自带地址，存档直连同址要按
//! `ConnectionId` 去 [`crate::ConnectionProfiles`] 查，relay / SSH 还没有实现。

/// 一次连接的到达方式。
///
/// 变体自带各自需要的引用（而不是塞一个万能地址字段）：主环境直接给地址，
/// 存档直连 / SSH 给接入配置 id，relay 给对端标识。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ConnectionTarget {
    /// **主环境**：本客户端自带 / 托管它的那台 server。
    ///
    /// 地址与凭据都由宿主或页面给出（桌面端内置、网页端同源托管），不落接入配置、
    /// 也不落凭据；**不承诺是 loopback**——网页端的主环境可能是远端地址。
    /// 今天唯一的来源是同机 `local_server.json`，但变体本身不假设本机。
    /// TODO(web)：同源托管且 server 能注入凭据时，网页端也可走这条，而不是带配对码直连。
    Primary { host: String },
    /// 存档直连：地址（以及校验用的 `server_id`）按 `connection_id` 从
    /// [`crate::ConnectionProfiles`] 取，凭据按同一个 id 从 [`crate::Credentials`] 取。
    Direct { connection_id: String },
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
    pub fn direct(connection_id: impl Into<String>) -> Self {
        Self::Direct {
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
            Self::Direct { connection_id } => connection_id,
            Self::Relay { environment_id } => environment_id,
            Self::Ssh { connection_id } => connection_id,
        }
    }
}
