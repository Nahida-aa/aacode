//! 服务端流注册表与事件分发（协议 v4）。
//!
//! 取代「按连接记线程订阅 + 全局事件广播」：
//! - 每条连接一条**有界**发送队列。发不进去说明客户端跟不上，直接摘掉这条连接，
//!   由客户端重连 + 订阅快照自愈，不再静默丢消息。
//! - **流**（`stream` = 订阅请求的 `request_id`）绑定一个作用域：壳或某个线程。
//!   事件只发给订阅了该作用域的流。
//! - 订阅是**两段式**的：先 [`Hub::subscribe`] 进入缓冲（此时实时事件先积压），
//!   调用方再准备历史（快照 + 重放）并 [`Hub::flush`]。历史与积压在同一把锁内一次
//!   放进队列，客户端看到的顺序永远是「快照 → 重放 → 实时」。
//! - 每个带序号的流记两个游标：`newest`（已下发的最新序号）与 `acked`（客户端
//!   累计确认到的序号，见 [`Hub::ack`]）。两者相差超过 [`STREAM_UNACKED_BUDGET`]
//!   说明客户端**没有在读**（不只是写队列满），按慢连接摘掉。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use aacode_contracts::{
    ServerConfigItem, ServerFrame, ShellStreamItem, StreamItem, ThreadStreamItem,
};
use tokio::sync::mpsc;

/// 每条连接最多积压多少帧。长线程的流式条目很密，慢客户端在这里被摘掉。
const CONNECTION_QUEUE: usize = 1024;
/// 订阅还没填历史时，允许积压多少条实时事件（超了按慢连接处理）。
const SUBSCRIPTION_BUFFER: usize = CONNECTION_QUEUE;
/// 一条流最多允许多少项「已下发但客户端还没确认」。
///
/// 写队列只说明「还没写进 socket」，确认才说明「客户端真的在读」。客户端消费
/// 卡住时队列可能一路正常，但确认游标不动——这里就是那条兜底线。
const STREAM_UNACKED_BUDGET: u64 = CONNECTION_QUEUE as u64;

/// 一条流订阅的作用域。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum StreamScope {
    Shell,
    Thread(String),
    /// server 配置：整份覆盖，没有游标（对齐 t3code `subscribeServerConfig`）。
    ServerConfig,
}

/// 连接注册表：谁在线、各订阅了哪些流、往哪里发。
pub struct Hub {
    inner: Mutex<Inner>,
    next_connection: AtomicU64,
}

#[derive(Default)]
struct Inner {
    connections: HashMap<u64, Connection>,
}

struct Connection {
    tx: mpsc::Sender<ServerFrame>,
    streams: HashMap<u64, Stream>,
}

struct Stream {
    scope: StreamScope,
    /// 还在等历史：这段时间的实时事件先放进 `pending`。
    buffering: bool,
    pending: Vec<ServerFrame>,
    /// 已下发的最新序号（没有序号的流恒为 0）。
    newest: u64,
    /// 客户端累计确认到的序号；订阅 / 重放时以历史水位为基准（客户端本来就有）。
    acked: u64,
}

impl Hub {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            next_connection: AtomicU64::new(0),
        }
    }

    /// 为一条连接建发送队列；队列长度即背压上限。
    pub fn channel() -> (mpsc::Sender<ServerFrame>, mpsc::Receiver<ServerFrame>) {
        mpsc::channel(CONNECTION_QUEUE)
    }

    /// 认证通过后登记。未认证的连接不登记，因此收不到任何流。
    pub fn register(&self, tx: mpsc::Sender<ServerFrame>) -> u64 {
        let id = self.next_connection.fetch_add(1, Ordering::Relaxed) + 1;
        self.inner
            .lock()
            .expect("hub 锁被污染")
            .connections
            .insert(
                id,
                Connection {
                    tx,
                    streams: HashMap::new(),
                },
            );
        id
    }

    pub fn unregister(&self, connection: u64) {
        self.inner
            .lock()
            .expect("hub 锁被污染")
            .connections
            .remove(&connection);
    }

    /// 已认证在线的连接数（dev 共享 server 用于判断「还有没有客户端」）。
    pub fn connection_count(&self) -> usize {
        self.inner
            .lock()
            .expect("hub 锁被污染")
            .connections
            .len()
    }

    /// 登记一条流并进入缓冲。同一连接对同一作用域只保留一条流：重订阅替换旧的
    /// （客户端重连后重新订阅同一个线程就是这个路径）。旧流会先收到
    /// [`ServerFrame::StreamEnd`]（正常结束），客户端据此知道那个请求号已经作废。
    pub fn subscribe(&self, connection: u64, stream: u64, scope: StreamScope) -> bool {
        let mut inner = self.inner.lock().expect("hub 锁被污染");
        let Some(conn) = inner.connections.get_mut(&connection) else {
            return false;
        };
        let replaced: Vec<u64> = conn
            .streams
            .iter()
            .filter(|(id, existing)| **id != stream && existing.scope == scope)
            .map(|(id, _)| *id)
            .collect();
        for old in replaced {
            conn.streams.remove(&old);
            let _ = conn.tx.try_send(ServerFrame::StreamEnd {
                request_id: old,
                error: None,
            });
        }
        conn.streams.insert(
            stream,
            Stream {
                scope,
                buffering: true,
                pending: Vec::new(),
                newest: 0,
                acked: 0,
            },
        );
        true
    }

    /// 填历史：先放历史项，再放缓冲期的实时项（`sequence <= through` 的丢掉，
    /// 它们已经在历史里了）。返回 `false` = 连接已被摘除。
    pub fn flush(
        &self,
        connection: u64,
        stream: u64,
        through: u64,
        history: Vec<StreamItem>,
    ) -> bool {
        let mut inner = self.inner.lock().expect("hub 锁被污染");
        let Some(conn) = inner.connections.get_mut(&connection) else {
            return false;
        };
        let Some(slot) = conn.streams.get_mut(&stream) else {
            return false;
        };
        let pending = std::mem::take(&mut slot.pending);
        slot.buffering = false;
        // 历史水位即客户端已有的游标：从这里起算「已确认」，否则快照本身就会被
        // 当成一大笔未确认的积压。
        slot.acked = slot.acked.max(through);
        slot.newest = slot.newest.max(through);
        let mut failed = false;
        for item in history {
            slot.newest = slot.newest.max(item.sequence().unwrap_or(0));
            let frame = ServerFrame::Stream {
                request_id: stream,
                item,
            };
            if conn.tx.try_send(frame).is_err() {
                failed = true;
                break;
            }
        }
        if !failed {
            for frame in pending {
                let already_in_history =
                    frame_sequence(&frame).is_some_and(|sequence| sequence <= through);
                if already_in_history {
                    continue;
                }
                if let Some(sequence) = frame_sequence(&frame) {
                    slot.newest = slot.newest.max(sequence);
                }
                if conn.tx.try_send(frame).is_err() {
                    failed = true;
                    break;
                }
            }
        }
        if failed || slot.newest.saturating_sub(slot.acked) > STREAM_UNACKED_BUDGET {
            inner.connections.remove(&connection);
            return false;
        }
        true
    }

    /// 客户端对一条流的累计确认：`through` 及之前的项已经收到。
    ///
    /// 只推进 `acked`（单调），不改队列内容——队列里已经发出去的东西不回收：
    /// 拖后腿的客户端由 [`STREAM_UNACKED_BUDGET`] 判定并摘除，靠重连 + 游标自愈。
    pub fn ack(&self, connection: u64, stream: u64, through: u64) {
        let mut inner = self.inner.lock().expect("hub 锁被污染");
        if let Some(conn) = inner.connections.get_mut(&connection)
            && let Some(slot) = conn.streams.get_mut(&stream)
        {
            slot.acked = slot.acked.max(through);
        }
    }

    /// 退掉一条流（客户端中断订阅）。返回它是否真的是一条流。
    pub fn unsubscribe(&self, connection: u64, stream: u64) -> bool {
        let mut inner = self.inner.lock().expect("hub 锁被污染");
        inner
            .connections
            .get_mut(&connection)
            .is_some_and(|conn| conn.streams.remove(&stream).is_some())
    }

    /// 主动结束一个作用域上的所有流，并给它们发 [`ServerFrame::StreamEnd`]。
    ///
    /// 用于「作用域本身没了」的场景：线程关闭 / 删除。发不出去的连接直接摘掉，
    /// 与 [`Hub::deliver`] 一致（慢连接靠重连 + 新订阅自愈）。
    pub fn end_scope(&self, scope: &StreamScope) {
        let mut inner = self.inner.lock().expect("hub 锁被污染");
        let mut slow = Vec::new();
        for (id, conn) in inner.connections.iter_mut() {
            let streams: Vec<u64> = conn
                .streams
                .iter()
                .filter(|(_, stream)| &stream.scope == scope)
                .map(|(stream_id, _)| *stream_id)
                .collect();
            for stream in streams {
                conn.streams.remove(&stream);
                if conn
                    .tx
                    .try_send(ServerFrame::StreamEnd {
                        request_id: stream,
                        error: None,
                    })
                    .is_err()
                {
                    slow.push(*id);
                }
            }
        }
        for id in slow {
            inner.connections.remove(&id);
        }
    }

    /// 往指定连接回一帧应答。返回 `false` = 连接已被摘除（慢或已断开）。
    pub fn send(&self, connection: u64, frame: ServerFrame) -> bool {
        let inner = self.inner.lock().expect("hub 锁被污染");
        inner
            .connections
            .get(&connection)
            .is_some_and(|conn| conn.tx.try_send(frame).is_ok())
    }

    pub fn publish_shell(&self, item: ShellStreamItem) {
        self.deliver(&StreamScope::Shell, StreamItem::Shell(item));
    }

    pub fn publish_thread(&self, thread_id: &str, item: ThreadStreamItem) {
        self.deliver(
            &StreamScope::Thread(thread_id.to_owned()),
            StreamItem::Thread {
                thread_id: thread_id.to_owned(),
                item,
            },
        );
    }

    /// 推一份 server 配置（整份覆盖，不进事件日志）。
    pub fn publish_server_config(&self, item: ServerConfigItem) {
        self.deliver(&StreamScope::ServerConfig, StreamItem::ServerConfig(item));
    }

    /// 发给订阅了该作用域的流；发不进去（队列满 / 接收端已关）就摘掉整条连接。
    /// 摘掉后它的 `tx` 全部被 drop，写循环随之结束，连接关闭。
    fn deliver(&self, scope: &StreamScope, item: StreamItem) {
        let mut inner = self.inner.lock().expect("hub 锁被污染");
        let mut slow = Vec::new();
        for (id, conn) in inner.connections.iter_mut() {
            let Some(stream) = conn
                .streams
                .iter()
                .find(|(_, stream)| &stream.scope == scope)
                .map(|(id, _)| *id)
            else {
                continue;
            };
            let frame = ServerFrame::Stream {
                request_id: stream,
                item: item.clone(),
            };
            let stream = conn
                .streams
                .get_mut(&stream)
                .expect("上面刚找到这条流");
            if stream.buffering {
                stream.pending.push(frame);
                if stream.pending.len() > SUBSCRIPTION_BUFFER {
                    slow.push(*id);
                }
                continue;
            }
            if let Some(sequence) = frame_sequence(&frame) {
                stream.newest = stream.newest.max(sequence);
            }
            if conn.tx.try_send(frame).is_err()
                || stream.newest.saturating_sub(stream.acked) > STREAM_UNACKED_BUDGET
            {
                slow.push(*id);
            }
        }
        for id in slow {
            inner.connections.remove(&id);
        }
    }
}

/// 流帧携带的序号；没有序号的项（快照 / synchronized / 配置流）返回 `None`。
/// 只看数据帧：`Response` 从不进流队列。
fn frame_sequence(frame: &ServerFrame) -> Option<u64> {
    match frame {
        ServerFrame::Response { .. } | ServerFrame::StreamEnd { .. } | ServerFrame::Pong => None,
        ServerFrame::Stream { item, .. } => item.sequence(),
    }
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::{Hub, StreamScope};
    use aacode_contracts::{
        Project, ResponseResult, ServerFrame, ShellStreamItem, StreamItem, ThreadEvent,
        ThreadStreamItem,
    };

    fn project(id: &str) -> Project {
        Project {
            id: id.to_owned(),
            path: format!("/work/{id}"),
            title: id.to_owned(),
            created_at: "0".to_owned(),
            repository: None,
            favicon_data: None,
            opened: true,
        }
    }

    fn shell_update(sequence: u64) -> ShellStreamItem {
        ShellStreamItem::ProjectUpdated {
            sequence,
            project: project("p1"),
        }
    }

    fn thread_event(sequence: u64) -> ThreadStreamItem {
        ThreadStreamItem::Event {
            sequence,
            event: ThreadEvent::ThreadEnded { reason: None },
        }
    }

    fn next_stream(rx: &mut tokio::sync::mpsc::Receiver<ServerFrame>) -> Option<(u64, StreamItem)> {
        match rx.try_recv().ok()? {
            ServerFrame::Stream { request_id, item } => Some((request_id, item)),
            ServerFrame::Response { .. } | ServerFrame::StreamEnd { .. } | ServerFrame::Pong => None,
        }
    }

    /// 收下一帧原样（含终态），用于断言流的结束。
    fn next_frame(rx: &mut tokio::sync::mpsc::Receiver<ServerFrame>) -> Option<ServerFrame> {
        rx.try_recv().ok()
    }

    /// 壳与线程各自只发给订阅了对应作用域的流。
    #[tokio::test]
    async fn events_follow_stream_scope() {
        let hub = Hub::new();
        let (tx_a, mut rx_a) = Hub::channel();
        let (tx_b, mut rx_b) = Hub::channel();
        let a = hub.register(tx_a);
        let b = hub.register(tx_b);
        hub.subscribe(a, 10, StreamScope::Shell);
        hub.subscribe(b, 20, StreamScope::Thread("s1".into()));
        hub.flush(a, 10, 0, Vec::new());
        hub.flush(b, 20, 0, Vec::new());

        hub.publish_shell(shell_update(1));
        hub.publish_thread("s1", thread_event(1));
        hub.publish_thread("s2", thread_event(1));

        assert_eq!(next_stream(&mut rx_a).map(|(id, _)| id), Some(10));
        assert!(next_stream(&mut rx_a).is_none(), "a 只订阅了壳");
        assert_eq!(next_stream(&mut rx_b).map(|(id, _)| id), Some(20));
        assert!(next_stream(&mut rx_b).is_none(), "b 只订阅了 s1");
    }

    /// 缓冲期的实时事件排在历史之后，且与历史重复的（序号 ≤ through）被丢掉。
    #[tokio::test]
    async fn flush_orders_history_before_live_and_drops_duplicates() {
        let hub = Hub::new();
        let (tx, mut rx) = Hub::channel();
        let connection = hub.register(tx);
        hub.subscribe(connection, 7, StreamScope::Thread("s1".into()));
        // 历史还没填：这两条先进缓冲。
        hub.publish_thread("s1", thread_event(3));
        hub.publish_thread("s1", thread_event(4));

        // 历史到 3 为止：4 是缓冲里多出来的实时事件。
        hub.flush(
            connection,
            7,
            3,
            vec![StreamItem::Thread {
                thread_id: "s1".into(),
                item: ThreadStreamItem::Snapshot {
                    snapshot: aacode_contracts::ThreadSnapshot {
                        snapshot_sequence: 3,
                        entries: Vec::new(),
                    },
                },
            }],
        );

        let first = next_stream(&mut rx).expect("应先收到历史");
        assert!(matches!(
            first.1,
            StreamItem::Thread {
                item: ThreadStreamItem::Snapshot { .. },
                ..
            }
        ));
        let second = next_stream(&mut rx).expect("再收到缓冲里的实时事件");
        assert_eq!(second.1.sequence(), Some(4));
        assert!(next_stream(&mut rx).is_none(), "序号 3 重复，应被丢掉");
    }

    /// 重订阅同一作用域替换旧流（旧流先收到终态）；退订后不再收到该作用域的事件。
    #[tokio::test]
    async fn resubscribe_replaces_and_unsubscribe_stops() {
        let hub = Hub::new();
        let (tx, mut rx) = Hub::channel();
        let connection = hub.register(tx);
        hub.subscribe(connection, 1, StreamScope::Shell);
        hub.subscribe(connection, 2, StreamScope::Shell);
        // 旧流先收到终态，然后才轮到新流的内容。
        assert!(matches!(
            next_frame(&mut rx),
            Some(ServerFrame::StreamEnd {
                request_id: 1,
                error: None
            })
        ));
        hub.flush(connection, 2, 0, Vec::new());
        hub.publish_shell(shell_update(1));
        assert_eq!(next_stream(&mut rx).map(|(id, _)| id), Some(2));
        assert!(next_stream(&mut rx).is_none(), "旧流应已被替换");

        assert!(hub.unsubscribe(connection, 2), "2 是一条已登记的流");
        assert!(!hub.unsubscribe(connection, 2), "重复退订是幂等的");
        hub.publish_shell(shell_update(2));
        assert!(next_stream(&mut rx).is_none());
    }

    /// 作用域没了（线程关闭）：订阅它的流收到正常终态并被摘除。
    #[tokio::test]
    async fn end_scope_completes_its_streams() {
        let hub = Hub::new();
        let (tx, mut rx) = Hub::channel();
        let connection = hub.register(tx);
        hub.subscribe(connection, 5, StreamScope::Thread("s1".into()));
        hub.subscribe(connection, 6, StreamScope::Thread("s2".into()));
        hub.flush(connection, 5, 0, Vec::new());
        hub.flush(connection, 6, 0, Vec::new());

        hub.end_scope(&StreamScope::Thread("s1".into()));
        assert!(matches!(
            next_frame(&mut rx),
            Some(ServerFrame::StreamEnd {
                request_id: 5,
                error: None
            })
        ));
        // 别的作用域不受影响。
        hub.publish_thread("s2", thread_event(1));
        assert_eq!(next_stream(&mut rx).map(|(id, _)| id), Some(6));
        assert!(next_stream(&mut rx).is_none());
    }

    /// 客户端一直不确认：未确认项超过预算，按「没在读」摘掉连接。
    #[tokio::test]
    async fn stream_without_acks_is_dropped() {
        let hub = Hub::new();
        let (tx, mut rx) = Hub::channel();
        let connection = hub.register(tx);
        hub.subscribe(connection, 5, StreamScope::Thread("s1".into()));
        hub.flush(connection, 5, 0, Vec::new());

        // 预算内：不掉线（读空队列，别让它先因为写队列满被摘掉）。
        for sequence in 1..=super::STREAM_UNACKED_BUDGET {
            hub.publish_thread("s1", thread_event(sequence));
            while next_stream(&mut rx).is_some() {}
        }
        assert!(
            hub.send(connection, ServerFrame::Pong),
            "预算内的未确认项不该摘连接"
        );

        // 再超一条：预算用尽。
        hub.publish_thread("s1", thread_event(super::STREAM_UNACKED_BUDGET + 1));
        assert!(
            !hub.send(connection, ServerFrame::Pong),
            "客户端没在读就该摘掉"
        );
    }

    /// 确认跟得上就一直在预算内：不会误伤慢一点但有在消费的客户端。
    #[tokio::test]
    async fn acks_keep_stream_alive() {
        let hub = Hub::new();
        let (tx, mut rx) = Hub::channel();
        let connection = hub.register(tx);
        hub.subscribe(connection, 5, StreamScope::Thread("s1".into()));
        hub.flush(connection, 5, 0, Vec::new());

        for sequence in 1..=(super::STREAM_UNACKED_BUDGET * 2) {
            hub.publish_thread("s1", thread_event(sequence));
            while next_stream(&mut rx).is_some() {}
            hub.ack(connection, 5, sequence);
        }
        assert!(hub.send(connection, ServerFrame::Pong));
    }

    /// 连接摘除后不再接受定向发送。
    #[tokio::test]
    async fn unregister_stops_direct_send() {
        let hub = Hub::new();
        let (tx, _rx) = Hub::channel();
        let connection = hub.register(tx);
        assert!(hub.send(
            connection,
            ServerFrame::Response {
                request_id: 1,
                result: ResponseResult::Ack,
            }
        ));
        hub.unregister(connection);
        assert!(!hub.send(
            connection,
            ServerFrame::Response {
                request_id: 2,
                result: ResponseResult::Ack,
            }
        ));
    }
}
