//! 客户端连接层：连接目标、连接目录、凭据、重连 supervisor。
//!
//! 一条连接本身在 `aacode_transport`；这里管「连哪台、怎么到达、用什么凭据、
//! 断了怎么重连」。
//!
//! 分工：
//! - [`ConnectionTarget`]：怎么到达 server（主环境 / 存档直连 / relay / SSH），
//!   不含凭据；由 [`resolve`] 解析成 `aacode_transport::Endpoint`；
//! - [`ConnectionCatalog`]：本地保存的已知 server（展示字段），按 `environment_id` 分键；
//! - [`Credentials`]：认证凭据，和展示字段分开落盘（需求 R8）；
//! - [`ConnectionProfiles`]：接入配置（直连 / SSH / relay），按 `ConnectionId` 分键；
//! - [`ConnectionManager`]：全仓唯一的连接 supervisor（退避、重连、命令队列）；
//! - [`bootstrap`]：同机免配对码引导（读 server 写的文件，`native` feature）。
//!
//! 这里不碰 UI、不碰平台 API，也不认识任何具体 agent 的类型。

mod catalog;
mod environment;
mod clock;
mod credentials;
mod manager;
mod profile;
mod supervisor;
pub mod diagnosis;
mod target;

pub use catalog::{CATALOG_KEY, ConnectionCatalog};
pub use environment::{Environment, EnvironmentRoute};
pub use credentials::{CREDENTIALS_KEY, Credentials};
pub use profile::{
    PROFILES_KEY, ConnectionId, ConnectionProfile, ConnectionProfiles, ConnectionRegistration,
    ProfileKind, resolve,
};
pub use supervisor::{
    ConnectionAttemptStage, ConnectionProjectionPhase, NetworkStatus, SupervisorConnectionPhase,
    SupervisorConnectionState,
};
pub use manager::{
    ClientConnector, ConnectRequest, ConnectionHandle, ConnectionManager, ConnectionState, Connector,
    Event, RetryPolicy, Started, local_client,
};
pub use target::{ConnectionTarget, RouteKind, classify_host};

#[cfg(feature = "native")]
pub mod bootstrap;
#[cfg(feature = "native")]
pub use bootstrap::{bootstrap_path, local_bootstrap, read_bootstrap};

#[cfg(test)]
mod test_support;
