//! 桌面端 ↔ aacode-server 的 iced subscription。
//!
//! 传输与协议在 aacode_remote_client / aacode_protocol；这里把长连接变成
//! iced 事件流，并像 t3code 的 EnvironmentSupervisor 那样在后台持续重连。

use std::time::Duration;

use aacode_protocol::{ClientMessage, HostMessage, ServerDescriptor};
use aacode_remote_client::RemoteConnection;
use iced::futures::{SinkExt, StreamExt, stream::BoxStream};
use iced::{Subscription, stream};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub enum Event {
    /// 握手完成：descriptor + 长效令牌 + 命令通道。
    Connected {
        descriptor: ServerDescriptor,
        client_id: String,
        access_token: String,
        outgoing: mpsc::UnboundedSender<ClientMessage>,
    },
    Host(HostMessage),
    /// 连接失败或断开。retryable=false 表示认证失败/身份不匹配等致命错误，
    /// 宿主应清掉订阅；否则订阅保留，由本模块的退避循环自动重连。
    Disconnected { message: String, retryable: bool },
}

/// host/凭据变化时重建订阅（iced 按 data 身份区分 subscription）。
pub fn subscription(
    host: String,
    credential: String,
    expected_server_id: Option<String>,
) -> Subscription<Event> {
    Subscription::run_with((host, credential, expected_server_id), build)
}

fn build(data: &(String, String, Option<String>)) -> BoxStream<'static, Event> {
    let host = data.0.clone();
    let credential = data.1.clone();
    let expected_server_id = data.2.clone();
    stream::channel(64, |mut output: iced::futures::channel::mpsc::Sender<Event>| async move {
        let mut failures = 0u32;
        loop {
            let connected_at = std::time::Instant::now();
            match aacode_remote_client::connect(&host, &credential).await {
                Ok(connection) => {
                    let RemoteConnection {
                        descriptor,
                        client_id,
                        access_token,
                        outgoing,
                        mut incoming,
                    } = connection;
                    if expected_server_id.as_deref().is_some_and(
                        |expected| expected != descriptor.server_id
                    ) {
                        let _ = output.send(Event::Disconnected {
                            message: "server 身份不匹配：地址上的服务不是预期的 server".into(),
                            retryable: false,
                        }).await;
                        return;
                    }
                    let _ = output.send(Event::Connected {
                        descriptor,
                        client_id,
                        access_token,
                        outgoing,
                    }).await;
                    while let Some(message) = incoming.recv().await {
                        if output.send(Event::Host(message)).await.is_err() {
                            return;
                        }
                    }
                    let _ = output.send(Event::Disconnected {
                        message: "连接已关闭，正在重连…".into(),
                        retryable: true,
                    }).await;
                    // t3code：稳定连接超过 30s 后清空失败阶梯，下次断线快速重连。
                    if connected_at.elapsed() >= Duration::from_secs(30) {
                        failures = 0;
                    }
                }
                Err(error) => {
                    let blocked = error.contains("认证失败")
                        || error.contains("不兼容")
                        || error.contains("身份不匹配");
                    let _ = output.send(Event::Disconnected {
                        message: error,
                        retryable: !blocked,
                    }).await;
                    if blocked {
                        // 凭据错误不会靠重试解决，交给用户重新配对。
                        return;
                    }
                }
            }
            let delay = backoff(failures);
            failures = failures.saturating_add(1);
            tokio::time::sleep(delay).await;
        }
    })
    .boxed()
}

/// 指数退避 + 抖动：1s 起、300s 封顶（t3code 的 supervisor 同款区间）。
fn backoff(failures: u32) -> Duration {
    let ceiling_ms = 1_000u64.saturating_mul(1u64 << failures.min(8)).min(300_000);
    let jitter = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos() as u64)
        .unwrap_or(0))
        % (ceiling_ms / 2 + 1);
    Duration::from_millis(ceiling_ms / 2 + jitter)
}
