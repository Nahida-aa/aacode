//! 验证 aacode_remote_client：连 server → 列 agent / 项目 / 会话 → 退出。
//! cargo run -p aacode_remote_client --example connect -- 127.0.0.1:3773 123456

use aacode_protocol::ClientMessage;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let host = args.next().ok_or("用法: connect <host> <code>")?;
    let code = args.next().ok_or("用法: connect <host> <code>")?;

    let mut connection = aacode_remote_client::connect(&host, &code).await?;
    eprintln!("已连接 {}", connection.descriptor.server_id);
    for message in [
        ClientMessage::AgentList,
        ClientMessage::ProjectList,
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
