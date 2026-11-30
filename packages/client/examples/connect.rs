//! 验证 aacode_client：连 server → 列 agent / 项目 / 会话 → 退出。
//! cargo run -p aacode_client --example connect -- <host> [code]
//! 省略 code 时用连接目录里保存的长效令牌（模拟启动自动连接）。

use aacode_client::Route;
use aacode_protocol::ClientMessage;

/// 示例只跑 native：连接目录落在和桌面端同一个文件里。
fn catalog() -> Result<aacode_client::ConnectionCatalog, String> {
    aacode_client::ConnectionCatalog::new(aacode_client::FileStorage::new(
        aacode_client::catalog_path(&aacode_config::home()),
    ))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let route = match args.next() {
        Some(host) => {
            let credential = match args.next() {
                Some(code) => code,
                None => {
                    let catalog = catalog()?;
                    catalog.entries().iter()
                        .find(|entry| entry.host == host && entry.access_token.is_some())
                        .and_then(|entry| entry.access_token.clone())
                        .ok_or("连接目录里没有该 server 的长效令牌")?
                }
            };
            Route::Bearer { host, credential }
        }
        // 无参数：同机免配对码引导（桌面端启动走的就是这条）。
        None => {
            let bootstrap = aacode_client::local_bootstrap()
                .ok_or("同机没有 server 引导文件")?;
            Route::Primary {
                host: bootstrap.host,
                credential: bootstrap.token,
            }
        }
    };

    let host = route.host().to_owned();
    let mut connection = aacode_client::connect(&route).await?;
    eprintln!("已连接 {} token={}", connection.descriptor.server_id, connection.access_token);
    let mut catalog = catalog()?;
    catalog.remember(&connection.descriptor, &host, Some(connection.access_token.clone()))?;
    for message in [
        ClientMessage::AgentList,
        ClientMessage::ProjectList { after_sequence: None },
        ClientMessage::SessionList,
    ] {
        connection.outgoing.send(message)?;
    }
    for _ in 0..3 {
        if let Some(event) = connection.incoming.recv().await {
            eprintln!("{event:?}");
        }
    }
    Ok(())
}
