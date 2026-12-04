//! 桌面端 ↔ aacode-server 的 iced subscription。
//!
//! 重连只有一份实现：[`aacode_connection::ConnectionManager`]。这里只做两件事：
//! 把 manager 的事件流接进 iced，并把 UI 的命令通道转给 manager 的句柄。
//! 不再有本地退避、探测或身份校验。

use iced::widget::Widget;
use std::hash::{Hash, Hasher};

use aacode_contracts::{ClientMethod, ServerDescriptor, ServerFrame};
use aacode_connection::{
    ClientConnector, ConnectRequest, ConnectionCatalog, ConnectionManager, ConnectionProfiles,
    ConnectionState, Credentials, Event as RuntimeEvent, RetryPolicy,
};
use aacode_storage::FileStorage;
use iced::futures::{
    SinkExt, StreamExt, channel::mpsc as futures_mpsc, stream::BoxStream,
};
use iced::{Subscription, stream};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub enum Event {
    /// 连接就绪：身份 + 命令通道（每次重连成功都会再发一次）。
    Connected {
        descriptor: ServerDescriptor,
        outgoing: mpsc::UnboundedSender<ClientMethod>,
    },
    /// 已认证连接上的一帧：一元方法的应答，或订阅流的项。
    Frame(ServerFrame),
    /// 可重试的断开，manager 正在退避重连。
    Reconnecting { attempt: u32, reason: String },
    /// 不可重试的失败（凭据被拒 / 身份或协议不匹配），manager 已停止。
    Failed(aacode_contracts::ConnectFailure),
    /// 可恢复的问题（目录 / 凭据落盘失败等）。
    Warning(String),
}

/// subscription 的身份：只有连接目标变化才重建流。
///
/// iced 只接受 `Hash` 的数据 + 函数指针 builder，所以目录/配置/凭据这些共享句柄
/// （内部都是 Arc）不参与 hash。
struct Recipe {
    target: ConnectRequest,
    catalog: ConnectionCatalog<FileStorage>,
    profiles: ConnectionProfiles<FileStorage>,
    credentials: Credentials<FileStorage>,
}

impl Hash for Recipe {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.target.hash(state);
    }
}

/// 连接目标变化时重建订阅（iced 按 data 的 hash 区分 subscription）。
pub fn subscription(
    target: ConnectRequest,
    catalog: ConnectionCatalog<FileStorage>,
    profiles: ConnectionProfiles<FileStorage>,
    credentials: Credentials<FileStorage>,
) -> Subscription<Event> {
    Subscription::run_with(
        Recipe {
            target,
            catalog,
            profiles,
            credentials,
        },
        build,
    )
}

fn build(recipe: &Recipe) -> BoxStream<'static, Event> {
    let target = recipe.target.clone();
    let catalog = recipe.catalog.clone();
    let profiles = recipe.profiles.clone();
    let credentials = recipe.credentials.clone();
    stream::channel(
        64,
        move |mut output: futures_mpsc::Sender<Event>| async move {
            let started = ConnectionManager::start(
                ClientConnector,
                target,
                catalog,
                profiles,
                credentials,
                RetryPolicy::default(),
            );
            let handle = started.handle.clone();
            let mut events = started.events;
            // UI 侧仍拿普通命令通道，这里转给 manager。
            // 自己留一份 sender：断线时 UI 会把句柄置空，通道不能因此关闭——
            // 关闭意味着「宿主不要这条连接了」，而断线时 manager 还要继续重连。
            let (commands_tx, mut commands_rx) = mpsc::unbounded_channel();
            let _keep_alive = commands_tx.clone();
            let mut manager = Box::pin(started.manager.run());
            loop {
                tokio::select! {
                    _ = manager.as_mut() => {
                        // manager 已退出：把排队的事件（Failed）送完再结束。
                        while let Ok(event) = events.try_recv() {
                            if !forward(&mut output, event, &commands_tx).await {
                                return;
                            }
                        }
                        return;
                    }
                    event = events.recv() => {
                        let Some(event) = event else { return };
                        if !forward(&mut output, event, &commands_tx).await {
                            return;
                        }
                    }
                    command = commands_rx.recv() => {
                        let Some(command) = command else { return };
                        if handle.send(command).is_err() {
                            return;
                        }
                    }
                }
            }
        },
    )
    .boxed()
}

/// 运行时事件 → UI 事件；返回 false 表示 UI 已停止接收。
async fn forward(
    output: &mut futures_mpsc::Sender<Event>,
    event: RuntimeEvent,
    commands: &mpsc::UnboundedSender<ClientMethod>,
) -> bool {
    let event = match event {
        // client_id 只用于 server 侧「谁连过」列表，桌面端不需要它做判断。
        RuntimeEvent::StateChanged(ConnectionState::Ready {
            descriptor,
            client_id: _,
        }) => Event::Connected {
            descriptor,
            outgoing: commands.clone(),
        },
        RuntimeEvent::StateChanged(ConnectionState::Reconnecting { attempt, reason }) => {
            Event::Reconnecting { attempt, reason }
        }
        // 发起连接时状态栏已经有「连接 host…」，这些中间阶段不用单独展示。
        RuntimeEvent::StateChanged(
            ConnectionState::Disconnected
            | ConnectionState::Connecting
            | ConnectionState::Authenticating,
        ) => return true,
        RuntimeEvent::Host(frame) => Event::Frame(frame),
        RuntimeEvent::Failed { failure, .. } => Event::Failed(failure),
        RuntimeEvent::Warning(message) => Event::Warning(message),
    };
    output.send(event).await.is_ok()
}
