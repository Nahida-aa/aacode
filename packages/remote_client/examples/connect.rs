//! 验证 aacode_remote_client：连 server → 列 agent / 项目 / 会话 → 退出。
//! cargo run -p aacode_remote_client --example connect -- <host> [code]
//! 省略 code 时用连接目录里保存的长效令牌（模拟启动自动连接）。

use aacode_protocol::ClientMessage;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let host = args.next().ok_or("用法: connect <host> [code]")?;
    let credential = match args.next() {
        Some(code) => code,
        None => {
            let catalog = aacode_remote_client::ConnectionCatalog::load()?;
            catalog.entries().iter()
                .find(|entry| entry.host == host && entry.access_token.is_some())
                .and_then(|entry| entry.access_token.clone())
                .ok_or("连接目录里没有该 server 的长效令牌")?
        }
    };

    let mut connection = aacode_remote_client::connect(&host, &credential).await?;
    eprintln!("已连接 {} token={}", connection.descriptor.server_id, connection.access_token);
    let mut catalog = aacode_remote_client::ConnectionCatalog::load()?;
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
