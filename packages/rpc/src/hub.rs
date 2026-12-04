//! 服务端流注册表与事件分发。
//!
//! 取代「按连接记线程订阅 + 全局事件广播」：
//! - 每条连接一条**有界**发送队列。发不进去说明 socket 写不动了，直接摘掉这条连接，
//!   由客户端重连 + 订阅快照自愈，不再静默丢消息。
//! - **流**（`stream` = 订阅请求的 `request_id`）绑定一个作用域：壳或某个线程。
//!   事件只发给订阅了该作用域的流。
//! - 订阅是**两段式**的：先 [`Hub::subscribe`] 进入缓冲（此时实时事件先积压），
//!   调用方再准备历史（快照 + 重放）并 [`Hub::flush`]。历史与积压在同一把锁内一次
//!   放进队列，客户端看到的顺序永远是「快照 → 重放 → 实时」。
//! - 每条流记「已下发但客户端还没确认」的项数与字节数（对齐 t3code
//!   `LiveStreamBudget` 的 1000 项 / 8MB）。超预算说明客户端**没有在读**：
//!   只结束**这一条流**（[`ServerFrame::StreamEnd`] + `StreamBufferFull`），
//!   连接与同一连接上的其它流照常——客户端按本地游标重新订阅即可续上。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use aacode_contracts::{
    ResponseError, ServerConfigItem, ServerFrame, ShellStreamItem, StreamItem, ThreadStreamItem,
};
use tokio::sync::mpsc;

pub use aacode_contracts::StreamScope;

/// 每条连接最多积压多少帧。socket 写不动时在这里被摘掉。
const CONNECTION_QUEUE: usize = 1024;
/// 订阅还没填历史时，允许积压多少条实时事件（超了按慢订阅处理）。
const SUBSCRIPTION_BUFFER: usize = CONNECTION_QUEUE;
/// 一条流最多允许多少项「已下发但客户端还没确认」（对齐 t3code 的 1000 项）。
const STREAM_UNACKED_ITEMS: usize = 1_000;
/// 已下发未确认的序列化字节上限（对齐 t3code 的 8MB）。
const STREAM_UNACKED_BYTES: usize = 8 * 1024 * 1024;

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
    /// 还在等历史：这段时间的实时事件先放进 `pending`（带预先算好的字节数）。
    buffering: bool,
    pending: Vec<(ServerFrame, usize)>,
    /// 已下发、客户端还没确认的项，按发送顺序；确认时从队首释放。
    sent: VecDeque<SentItem>,
    unacked_bytes: usize,
    /// 客户端累计确认到的序号；重放水位即初始值，也是缓冲满时给客户端的续订提示。
    acked: u64,
}

struct SentItem {
    /// 无序号项（快照 / synchronized / 配置）只能随「前面项被确认」释放。
    sequence: Option<u64>,
    bytes: usize,
}

impl Stream {
    fn record(&mut self, sequence: Option<u64>, bytes: usize) {
        self.sent.push_back(SentItem { sequence, bytes });
        self.unacked_bytes += bytes;
    }

    fn over_budget(&self) -> bool {
        self.sent.len() > STREAM_UNACKED_ITEMS || self.unacked_bytes > STREAM_UNACKED_BYTES
    }
}

/// 一项流内容的序列化字节数（t3code 同样按序列化后的字节计费）。
fn item_bytes(item: &StreamItem) -> usize {
    serde_json::to_vec(item).map_or(0, |bytes| bytes.len())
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
                scope: scope.clone(),
                error: None,
            });
        }
        conn.streams.insert(
            stream,
            Stream {
                scope,
                buffering: true,
                pending: Vec::new(),
                sent: VecDeque::new(),
                unacked_bytes: 0,
                acked: 0,
            },
        );
        true
    }

    /// 填历史：先放历史项，再放缓冲期的实时项（`sequence <= through` 的丢掉，
    /// 它们已经在历史里了）。返回 `false` = 连接已被摘除。
    ///
    /// 这里**不检查**未确认预算：快照可能很大，而它只在被确认前占一项；慢订阅的
    /// 判定交给后续的实时推送（[`Hub::deliver`]）。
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
        let mut failed = false;
        for item in history {
            let bytes = item_bytes(&item);
            let sequence = item.sequence();
            let frame = ServerFrame::Stream {
                request_id: stream,
                item,
            };
            if conn.tx.try_send(frame).is_err() {
                failed = true;
                break;
            }
            slot.record(sequence, bytes);
        }
        if !failed {
            for (frame, bytes) in pending {
                let already_in_history =
                    frame_sequence(&frame).is_some_and(|sequence| sequence <= through);
                if already_in_history {
                    continue;
                }
                let sequence = frame_sequence(&frame);
                if conn.tx.try_send(frame).is_err() {
                    failed = true;
                    break;
                }
                slot.record(sequence, bytes);
            }
        }
        if failed {
            inner.connections.remove(&connection);
            return false;
        }
        true
    }

    /// 客户端对一条流的累计确认：`through` 及之前的项已经收到。
    ///
    /// 释放这些项占用的字节预算（无序号项随它们前面的项一起释放）。
    pub fn ack(&self, connection: u64, stream: u64, through: u64) {
        let mut inner = self.inner.lock().expect("hub 锁被污染");
        if let Some(conn) = inner.connections.get_mut(&connection)
            && let Some(slot) = conn.streams.get_mut(&stream)
        {
            slot.acked = slot.acked.max(through);
            while let Some(front) = slot.sent.front() {
                if front.sequence.is_some_and(|sequence| sequence > through) {
                    break;
                }
                let front = slot.sent.pop_front().expect("刚看过队首");
                slot.unacked_bytes = slot.unacked_bytes.saturating_sub(front.bytes);
            }
        }
    }

    /// 退掉一条流（客户端中断订阅）。返回它的作用域（不是流则 `None`）。
    pub fn unsubscribe(&self, connection: u64, stream: u64) -> Option<StreamScope> {
        let mut inner = self.inner.lock().expect("hub 锁被污染");
        inner
            .connections
            .get_mut(&connection)?
            .streams
            .remove(&stream)
            .map(|stream| stream.scope)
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
                        scope: scope.clone(),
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
            &StreamScope::thread(thread_id),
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

    /// 发给订阅了该作用域的流。
    ///
    /// 三种结局分开处理（对齐 t3code 的慢订阅语义）：
    /// - 写队列满：socket 写不动了，摘掉整条连接；
    /// - 这条流的「已发未确认」超预算：只结束这条流，带 `StreamBufferFull`；
    /// - buffering 期间实时事件积压超限：同样只结束这条流。
    fn deliver(&self, scope: &StreamScope, item: StreamItem) {
        let bytes = item_bytes(&item);
        let sequence = item.sequence();
        let mut inner = self.inner.lock().expect("hub 锁被污染");
        let mut slow_connections = Vec::new();
        let mut overflowed = Vec::new();
        for (id, conn) in inner.connections.iter_mut() {
            let Some(stream_id) = conn
                .streams
                .iter()
                .find(|(_, stream)| &stream.scope == scope)
                .map(|(id, _)| *id)
            else {
                continue;
            };
            let frame = ServerFrame::Stream {
                request_id: stream_id,
                item: item.clone(),
            };
            let stream = conn
                .streams
                .get_mut(&stream_id)
                .expect("上面刚找到这条流");
            if stream.buffering {
                stream.pending.push((frame, bytes));
                if stream.pending.len() > SUBSCRIPTION_BUFFER {
                    overflowed.push((*id, stream_id, stream.scope.clone(), stream.acked));
                }
                continue;
            }
            if conn.tx.try_send(frame).is_err() {
                slow_connections.push(*id);
                continue;
            }
            stream.record(sequence, bytes);
            if stream.over_budget() {
                overflowed.push((*id, stream_id, stream.scope.clone(), stream.acked));
            }
        }
        for (id, stream_id, scope, resume_after) in overflowed {
            let Some(conn) = inner.connections.get_mut(&id) else {
                continue;
            };
            conn.streams.remove(&stream_id);
            if conn
                .tx
                .try_send(ServerFrame::StreamEnd {
                    request_id: stream_id,
                    scope,
                    error: Some(ResponseError::StreamBufferFull { resume_after }),
                })
                .is_err()
            {
                slow_connections.push(id);
            }
        }
        for id in slow_connections {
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
    use super::{Hub, StreamScope, STREAM_UNACKED_ITEMS};
    use aacode_contracts::{
        Project, ResponseError, ResponseResult, ServerFrame, ShellStreamItem, StreamItem,
        ThreadEvent, ThreadStreamItem,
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
        hub.subscribe(b, 20, StreamScope::thread("s1"));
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
        hub.subscribe(connection, 7, StreamScope::thread("s1"));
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
                scope: StreamScope::Shell,
                error: None
            })
        ));
        hub.flush(connection, 2, 0, Vec::new());
        hub.publish_shell(shell_update(1));
        assert_eq!(next_stream(&mut rx).map(|(id, _)| id), Some(2));
        assert!(next_stream(&mut rx).is_none(), "旧流应已被替换");

        assert_eq!(
            hub.unsubscribe(connection, 2),
            Some(StreamScope::Shell),
            "2 是一条已登记的流"
        );
        assert_eq!(
            hub.unsubscribe(connection, 2),
            None,
            "重复退订是幂等的"
        );
        hub.publish_shell(shell_update(2));
        assert!(next_stream(&mut rx).is_none());
    }

    /// 作用域没了（线程关闭）：订阅它的流收到正常终态并被摘除。
    #[tokio::test]
    async fn end_scope_completes_its_streams() {
        let hub = Hub::new();
        let (tx, mut rx) = Hub::channel();
        let connection = hub.register(tx);
        hub.subscribe(connection, 5, StreamScope::thread("s1"));
        hub.subscribe(connection, 6, StreamScope::thread("s2"));
        hub.flush(connection, 5, 0, Vec::new());
        hub.flush(connection, 6, 0, Vec::new());

        hub.end_scope(&StreamScope::thread("s1"));
        assert!(matches!(
            next_frame(&mut rx),
            Some(ServerFrame::StreamEnd {
                request_id: 5,
                scope: StreamScope::Thread { thread_id },
                error: None
            }) if thread_id == "s1"
        ));
        // 别的作用域不受影响。
        hub.publish_thread("s2", thread_event(1));
        assert_eq!(next_stream(&mut rx).map(|(id, _)| id), Some(6));
        assert!(next_stream(&mut rx).is_none());
    }

    /// 客户端一直不确认：只结束这条流（带作用域与续订游标），连接与别的流不受影响。
    #[tokio::test]
    async fn slow_stream_fails_without_killing_connection() {
        let hub = Hub::new();
        let (tx, mut rx) = Hub::channel();
        let connection = hub.register(tx);
        hub.subscribe(connection, 5, StreamScope::thread("s1"));
        hub.subscribe(connection, 6, StreamScope::Shell);
        hub.flush(connection, 5, 0, Vec::new());
        hub.flush(connection, 6, 0, Vec::new());

        // 预算内：不掉线（读空队列，别让它先因为写队列满被摘掉）。
        for sequence in 1..=STREAM_UNACKED_ITEMS as u64 {
            hub.publish_thread("s1", thread_event(sequence));
            while next_stream(&mut rx).is_some() {}
        }
        assert!(
            hub.send(connection, ServerFrame::Pong),
            "预算内的未确认项不该结束流"
        );

        // 再超一条：这条流以 StreamBufferFull 结束，连接与壳流继续活着。
        hub.publish_thread("s1", thread_event(STREAM_UNACKED_ITEMS as u64 + 1));
        let mut end = None;
        while let Some(frame) = next_frame(&mut rx) {
            if let ServerFrame::StreamEnd {
                request_id,
                scope,
                error,
            } = frame
            {
                end = Some((request_id, scope, error));
            }
        }
        assert_eq!(
            end,
            Some((
                5,
                StreamScope::thread("s1"),
                Some(ResponseError::StreamBufferFull { resume_after: 0 })
            ))
        );
        hub.publish_shell(shell_update(1));
        assert_eq!(
            next_stream(&mut rx).map(|(id, _)| id),
            Some(6),
            "同一连接上的其它流不受影响"
        );
    }

    /// 确认跟得上就一直在预算内：不会误伤慢一点但有在消费的客户端。
    #[tokio::test]
    async fn acks_keep_stream_alive() {
        let hub = Hub::new();
        let (tx, mut rx) = Hub::channel();
        let connection = hub.register(tx);
        hub.subscribe(connection, 5, StreamScope::thread("s1"));
        hub.flush(connection, 5, 0, Vec::new());

        for sequence in 1..=(STREAM_UNACKED_ITEMS as u64 * 2) {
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
