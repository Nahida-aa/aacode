//! 连接注册表与事件分发（协议 v3）。
//!
//! 取代原来的「一条 broadcast 全量外发」：
//! - 每个连接一条**有界**发送队列。发不进去说明客户端跟不上，直接摘掉这条连接，
//!   由客户端重连 + `ThreadOpen` 快照自愈，不再静默丢消息。
//! - **订阅粒度**：shell 事件（线程列表 / 项目 / agent / 客户端）发给所有连接；
//!   线程事件只发给 `ThreadOpen` 订阅过该线程的连接。
//! - **序号**：shell 事件由这里递增；线程事件用线程实体的修订号（见 `acp_types`
//!   的 `AcpThread::revision`），客户端据此检测缺口并重同步。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use aacode_contracts::{EventScope, HostFrame, HostMessage};
use tokio::sync::mpsc;

/// 每条连接最多积压多少帧。长线程的流式条目很密，慢客户端在这里被摘掉。
const CONNECTION_QUEUE: usize = 1024;

/// 连接注册表：谁在线、各订阅了哪些线程、往哪里发。
pub struct Hub {
    inner: Mutex<Inner>,
    next_connection: AtomicU64,
    shell_sequence: AtomicU64,
}

#[derive(Default)]
struct Inner {
    connections: HashMap<u64, Connection>,
}

struct Connection {
    tx: mpsc::Sender<HostFrame>,
    /// 这个连接打开过的线程：只有这些线程的事件会发给它。
    threads: HashSet<String>,
}

impl Hub {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            next_connection: AtomicU64::new(0),
            shell_sequence: AtomicU64::new(0),
        }
    }

    /// 为一条连接建发送队列；队列长度即背压上限。
    pub fn channel() -> (mpsc::Sender<HostFrame>, mpsc::Receiver<HostFrame>) {
        mpsc::channel(CONNECTION_QUEUE)
    }

    /// 认证通过后登记。未认证的连接不登记，因此收不到任何推送。
    pub fn register(&self, tx: mpsc::Sender<HostFrame>) -> u64 {
        let id = self.next_connection.fetch_add(1, Ordering::Relaxed) + 1;
        self.inner
            .lock()
            .expect("hub 锁被污染")
            .connections
            .insert(id, Connection { tx, threads: HashSet::new() });
        id
    }

    pub fn unregister(&self, connection: u64) {
        self.inner.lock().expect("hub 锁被污染").connections.remove(&connection);
    }

    /// 打开线程即订阅：之后该线程的条目与请求只发给这个连接。
    pub fn subscribe(&self, connection: u64, thread_id: &str) {
        let mut inner = self.inner.lock().expect("hub 锁被污染");
        if let Some(conn) = inner.connections.get_mut(&connection) {
            conn.threads.insert(thread_id.to_owned());
        }
    }

    /// 关闭线程即退订：不再往这个连接推该线程的事件。
    pub fn unsubscribe(&self, connection: u64, thread_id: &str) {
        let mut inner = self.inner.lock().expect("hub 锁被污染");
        if let Some(conn) = inner.connections.get_mut(&connection) {
            conn.threads.remove(thread_id);
        }
    }

    /// 往指定连接回一帧应答。返回 `false` = 连接已被摘除（慢或已断开），
    /// 调用方应结束这条连接。
    pub fn send(&self, connection: u64, frame: HostFrame) -> bool {
        let inner = self.inner.lock().expect("hub 锁被污染");
        inner
            .connections
            .get(&connection)
            .is_some_and(|conn| conn.tx.try_send(frame).is_ok())
    }

    /// 全局事件：递增 shell 序号后发给所有连接。
    pub fn publish_shell(&self, event: HostMessage) -> u64 {
        let sequence = self.shell_sequence.fetch_add(1, Ordering::SeqCst) + 1;
        self.deliver(
            |_| true,
            HostFrame::Event { scope: EventScope::Shell { sequence }, event },
        );
        sequence
    }

    /// 线程事件：只发给订阅了该线程的连接。`sequence` 是线程实体的修订号。
    pub fn publish_thread(&self, thread_id: &str, sequence: u64, event: HostMessage) {
        self.deliver(
            |threads| threads.contains(thread_id),
            HostFrame::Event {
                scope: EventScope::Thread { thread_id: thread_id.to_owned(), sequence },
                event,
            },
        );
    }

    /// 发给匹配的连接；发不进去（队列满 / 接收端已关）就摘掉它。
    /// 摘掉后它的 `tx` 全部被 drop，写循环随之结束，连接关闭。
    fn deliver(&self, matches: impl Fn(&HashSet<String>) -> bool, frame: HostFrame) {
        let mut inner = self.inner.lock().expect("hub 锁被污染");
        let mut slow = Vec::new();
        for (id, conn) in inner.connections.iter() {
            if !matches(&conn.threads) {
                continue;
            }
            if conn.tx.try_send(frame.clone()).is_err() {
                slow.push(*id);
            }
        }
        for id in slow {
            inner.connections.remove(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Hub;
    use aacode_contracts::{EventScope, HostFrame, HostMessage};

    fn ping() -> HostMessage {
        HostMessage::Error { message: "x".into() }
    }

    /// 线程事件只发给订阅过它的连接；shell 事件发给所有连接。
    #[tokio::test]
    async fn thread_events_follow_subscriptions() {
        let hub = Hub::new();
        let (tx_a, mut rx_a) = Hub::channel();
        let (tx_b, mut rx_b) = Hub::channel();
        let a = hub.register(tx_a);
        let b = hub.register(tx_b);
        hub.subscribe(a, "s1");

        hub.publish_thread("s1", 1, ping());
        hub.publish_shell(ping());

        // a：先线程事件，再 shell 事件。
        assert!(matches!(
            rx_a.try_recv(),
            Ok(HostFrame::Event { scope: EventScope::Thread { sequence: 1, .. }, .. })
        ));
        assert!(matches!(
            rx_a.try_recv(),
            Ok(HostFrame::Event { scope: EventScope::Shell { sequence: 1 }, .. })
        ));
        // b：只收到 shell 事件。
        assert!(matches!(
            rx_b.try_recv(),
            Ok(HostFrame::Event { scope: EventScope::Shell { sequence: 1 }, .. })
        ));
        assert!(rx_b.try_recv().is_err());
        let _ = b;
    }

    /// 关闭线程即退订；连接摘除后不再接受定向发送。
    #[tokio::test]
    async fn unsubscribe_and_unregister() {
        let hub = Hub::new();
        let (tx, mut rx) = Hub::channel();
        let a = hub.register(tx);
        hub.subscribe(a, "s1");
        hub.unsubscribe(a, "s1");
        hub.publish_thread("s1", 1, ping());
        assert!(rx.try_recv().is_err(), "退订后不该再收到该线程事件");

        assert!(hub.send(a, HostFrame::Response {
            request_id: 1,
            result: aacode_contracts::ResponseResult::Ack,
        }));
        hub.unregister(a);
        assert!(!hub.send(a, HostFrame::Response {
            request_id: 2,
            result: aacode_contracts::ResponseResult::Ack,
        }));
    }
}
