//! 验证 aacode_connection：读同机引导 / 给定地址 → 连接 → 打印事件。
//! cargo run -p aacode_connection --example connect -- [host code]
//!
//! 不给参数时用同机 server 写的引导文件（桌面端启动走的就是这条）。

use aacode_transport::ConnectionTarget;
use aacode_contracts::ClientMessage;
use aacode_connection::{
    ClientConnector, ConnectRequest, ConnectionCatalog, ConnectionManager, ConnectionState,
    Credentials, Event, RetryPolicy,
};
use aacode_storage::FileStorage;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let home = aacode_config::home();
    let store = FileStorage::new(home.clone());
    let catalog = ConnectionCatalog::load(store.clone()).await?;
    let credentials = Credentials::load(store).await?;

    let mut args = std::env::args().skip(1);
    let target = match (args.next(), args.next()) {
        (Some(host), Some(credential)) => ConnectRequest::new(ConnectionTarget::bearer(host), credential),
        (Some(host), None) => {
            // 目录里记过这个 server 时，用保存的长效凭据（模拟启动自动重连）。
            let entry = catalog
                .entries()
                .into_iter()
                .find(|entry| entry.host == host)
                .ok_or("连接目录里没有该 server")?;
            let credential = credentials
                .token(&entry.server_id)
                .ok_or("该 server 没有保存的凭据：请用配对码连接一次")?;
            ConnectRequest::new(ConnectionTarget::bearer(host), credential).expecting(entry.server_id)
        }
        (None, _) => {
            let bootstrap = aacode_connection::local_bootstrap(&home).ok_or("同机没有 server 引导文件")?;
            ConnectRequest::new(ConnectionTarget::primary(bootstrap.host), bootstrap.token)
                .expecting(bootstrap.server_id)
        }
    };

    let started = ConnectionManager::start(
        ClientConnector,
        target,
        catalog,
        credentials,
        RetryPolicy::default(),
    );
    tokio::spawn(started.manager.run());
    let handle = started.handle;
    let mut events = started.events;

    let mut received = 0usize;
    while let Some(event) = events.recv().await {
        match event {
            Event::StateChanged(state) => {
                eprintln!("{state:?}");
                if matches!(state, ConnectionState::Ready { .. }) {
                    for message in [
                        ClientMessage::AgentList,
                        ClientMessage::ProjectList {
                            after_sequence: None,
                        },
                        ClientMessage::SessionList,
                    ] {
                        handle.send(message)?;
                    }
                }
            }
            Event::Host(message) => {
                eprintln!("{message:?}");
                received += 1;
                if received >= 3 {
                    break;
                }
            }
            Event::Failed { reason } => {
                eprintln!("连接失败: {reason}");
                break;
            }
            Event::Warning(message) => eprintln!("警告: {message}"),
        }
    }
    Ok(())
}
