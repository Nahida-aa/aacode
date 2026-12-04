//! 验证 aacode_connection：读同机引导 / 给定地址 → 连接 → 订阅壳 → 打印前几条流项。
//! cargo run -p aacode_connection --example connect -- [host code]
//!
//! 不给参数时用同机 server 写的引导文件（桌面端启动走的就是这条）。

use aacode_contracts::{ClientMethod, ServerFrame, SubscribeShellRequest};
use aacode_connection::{
    ClientConnector, ConnectRequest, ConnectionCatalog, ConnectionManager, ConnectionProfiles,
    ConnectionState, ConnectionTarget, Credentials, Event, RetryPolicy,
};
use aacode_storage::FileStorage;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let home = aacode_util::home();
    let store = FileStorage::new(home.clone());
    let catalog = ConnectionCatalog::load(store.clone()).await?;
    let profiles = ConnectionProfiles::load(store.clone()).await?;
    let credentials = Credentials::load(store).await?;

    let mut args = std::env::args().skip(1);
    let target = match (args.next(), args.next()) {
        // 显式地址 + 配对码：按首次配对处理（接入配置由 supervisor 落库）。
        (Some(host), Some(credential)) => ConnectRequest::pairing(host, credential),
        (Some(host), None) => {
            // 目录里记过这个 server 时，用保存的长效凭据（模拟启动自动重连）。
            let entry = catalog
                .entries()
                .into_iter()
                .find(|entry| entry.direct_hosts().any(|saved| saved == host))
                .ok_or("连接目录里没有该 server")?;
            // 凭据按接入配置 id 落库；主环境没有 id，退回 environment_id。
            let key = entry
                .route_for_host(&host)
                .and_then(|route| route.target.connection_id())
                .map(str::to_owned)
                .unwrap_or_else(|| entry.environment_id.clone());
            let credential = credentials
                .token(&key)
                .ok_or("该 server 没有保存的凭据：请用配对码连接一次")?;
            ConnectRequest::pairing(host, credential).expecting(entry.environment_id)
        }
        (None, _) => {
            let bootstrap = aacode_connection::local_bootstrap(&home).ok_or("同机没有 server 引导文件")?;
            ConnectRequest::new(ConnectionTarget::primary(bootstrap.host), bootstrap.token)
                .expecting(bootstrap.environment_id)
        }
    };

    let started = ConnectionManager::start(
        ClientConnector,
        target,
        catalog,
        profiles,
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
                    // v4：状态只有订阅才有，先订壳（快照 + 之后的增量同一条流）。
                    handle.send(ClientMethod::SubscribeShell(SubscribeShellRequest {
                        after_sequence: None,
                        request_completion_marker: Some(true),
                    }))?;
                }
            }
            // 一元方法的应答没有要展示的内容，示例只看流项。
            Event::Host(ServerFrame::Stream { item, .. }) => {
                println!("{item:?}");
                received += 1;
                if received >= 3 {
                    break;
                }
            }
            Event::Host(_) => {}
            Event::Failed { reason, .. } => {
                eprintln!("连接失败: {reason}");
                break;
            }
            Event::Warning(message) => eprintln!("警告: {message}"),
        }
    }
    Ok(())
}
