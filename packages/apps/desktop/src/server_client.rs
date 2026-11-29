//! 桌面端 ↔ aacode-server 的 iced subscription。
//!
//! 传输与协议在 aacode_remote_client / aacode_protocol；这里只把长连接变成
//! iced 事件流，并把命令通道交给 App。

use aacode_protocol::{ClientMessage, HostMessage, ServerDescriptor};
use aacode_remote_client::RemoteConnection;
use iced::futures::{SinkExt, StreamExt, stream::BoxStream};
use iced::{Subscription, stream};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub enum Event {
    /// 握手完成：descriptor + 命令通道（App 用它发 ClientMessage）。
    Connected {
        descriptor: ServerDescriptor,
        client_id: String,
        outgoing: mpsc::UnboundedSender<ClientMessage>,
    },
    Host(HostMessage),
    Disconnected(String),
}

/// host/code 变化时重建订阅（iced 按 data 身份区分 subscription）。
pub fn subscription(host: String, code: String) -> Subscription<Event> {
    Subscription::run_with((host, code), build)
}

fn build(data: &(String, String)) -> BoxStream<'static, Event> {
    let host = data.0.clone();
    let code = data.1.clone();
    stream::channel(64, |mut output: iced::futures::channel::mpsc::Sender<Event>| async move {
        match aacode_remote_client::connect(&host, &code).await {
            Ok(connection) => {
                let RemoteConnection { descriptor, client_id, outgoing, mut incoming } = connection;
                let _ = output.send(Event::Connected { descriptor, client_id, outgoing }).await;
                while let Some(message) = incoming.recv().await {
                    if output.send(Event::Host(message)).await.is_err() {
                        break;
                    }
                }
                let _ = output.send(Event::Disconnected("连接已关闭".into())).await;
            }
            Err(error) => {
                let _ = output.send(Event::Disconnected(error)).await;
            }
        }
    })
    .boxed()
}
