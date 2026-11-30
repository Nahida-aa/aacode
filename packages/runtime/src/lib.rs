//! 客户端运行时的「连接那一层」。
//!
//! 分工：
//! - [`ConnectionCatalog`]：本地保存的已知 server（展示字段），按 `server_id` 分键；
//! - [`Credentials`]：认证凭据，和展示字段分开落盘（需求 R8）；
//! - [`ConnectionManager`]：全仓唯一的连接 supervisor（退避、重连、命令队列）；
//! - [`bootstrap`]：同机免配对码引导（读 server 写的文件，`native` feature）。
//!
//! 这里不碰 UI、不碰平台 API，也不认识任何具体 agent 的类型。

mod catalog;
mod clock;
mod credentials;
mod manager;

pub use catalog::{CATALOG_KEY, ConnectionCatalog, ConnectionEntry};
pub use credentials::{CREDENTIALS_KEY, Credentials};
pub use manager::{
    ClientConnector, ConnectTarget, ConnectionHandle, ConnectionManager, ConnectionState, Connector,
    Event, RetryPolicy, Started, local_client,
};

#[cfg(feature = "native")]
pub mod bootstrap;
#[cfg(feature = "native")]
pub use bootstrap::{bootstrap_path, local_bootstrap, read_bootstrap};

#[cfg(test)]
mod test_support;
