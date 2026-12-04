//! 一台环境 = 一个 server + 若干条到达它的路由。
//!
//! 对齐 t3code 的 environment 模型：客户端记住的是「环境」，而不是「一个地址」；
//! 同一台 server 可以主环境直连、存档直连、relay、SSH 各有一条路由，
//! 各有各的健康状态，将来按 `RouteKind` 顺序选路。
//!
//! 这里只有展示与选路需要的数据，凭据仍在 [`crate::Credentials`]。

use serde::{Deserialize, Serialize};

use crate::target::{ConnectionTarget, RouteKind};

/// 目录里的一台环境。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Environment {
    pub environment_id: String,
    pub label: String,
    /// 设备类型（t3code EnvironmentMachineKind），设置页用来画环境图标。
    #[serde(default)]
    pub machine: Option<String>,
    /// 上次连上时 server 的版本号。
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub last_connected_at: Option<String>,
    /// 到达这台环境的所有路由；至少一条。
    pub routes: Vec<EnvironmentRoute>,
}

impl Environment {
    /// 所有最近一次解析出的直连地址（主环境 / 存档直连）。
    pub fn direct_hosts(&self) -> impl Iterator<Item = &str> {
        self.routes.iter().filter_map(|route| route.host.as_deref())
    }

    /// 展示用的第一个直连地址；没有直连地址时退回第一条路由的引用。
    pub fn primary_host(&self) -> &str {
        self.routes
            .iter()
            .find_map(|route| route.host.as_deref())
            .or_else(|| self.routes.first().map(|route| route.target.reference()))
            .unwrap_or_default()
    }

    /// 按直连地址找路由（CLI / 桌面端从历史地址反查接入配置）。
    pub fn route_for_host(&self, host: &str) -> Option<&EnvironmentRoute> {
        self.routes
            .iter()
            .find(|route| route.host.as_deref() == Some(host))
    }

    /// 按接入配置 id 找路由。
    pub fn route_for_connection(&self, connection_id: &str) -> Option<&EnvironmentRoute> {
        self.routes
            .iter()
            .find(|route| route.target.connection_id() == Some(connection_id))
    }
}

/// 一条路由：到达方式 + 最近一次成功时间。
///
/// `kind` 是到达方式的分类（loopback / lan / tailnet / public / ssh / relay），
/// 存档直连在解析出地址前为 `None`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentRoute {
    pub target: ConnectionTarget,
    /// 最近一次解析出的地址（主环境 / 存档直连）；relay / SSH 解析前为 `None`。
    #[serde(default)]
    pub host: Option<String>,
    #[serde(default)]
    pub kind: Option<RouteKind>,
    #[serde(default)]
    pub last_ok_at: Option<String>,
}
