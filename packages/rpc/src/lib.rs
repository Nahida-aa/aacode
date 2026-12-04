//! 两端共用的连接层运行时（协议 v4）。
//!
//! 分层与 Zed 的 `proto` + `rpc` 一致：
//! - **schema** 在 [`aacode_contracts`]：`ClientRequest` / `ServerFrame` /
//!   `ClientMethod` / `StreamItem`，两端共用同一份定义，不存在第二套 wire 类型。
//! - **运行时** 在这里：服务端用 [`Hub`] 注册流、分发事件，用 [`EventLog`]
//!   记录可重放的应用事件；客户端用 [`ClientRpc`] 分配请求号并持有等待者，
//!   让请求能真的等到应答。
//!
//! 这里刻意不带定时器：native 用 tokio、浏览器用 gloo-timers，超时由 transport 决定。

pub mod errors;
pub mod hub;
pub mod log;
pub mod method;

pub use errors::{CallError, MethodError, Never, ProjectError, RejectedError, ThreadError};
pub use hub::{Hub, StreamScope};
pub use log::{
    EventLog, Replay, SHELL_REPLAY_PAYLOAD_BUDGET_BYTES, SHELL_RESUME_MAX_GAP,
    THREAD_REPLAY_PAYLOAD_BUDGET_BYTES, THREAD_RESUME_MAX_EVENTS, can_resume_shell,
    can_resume_thread,
};
pub use method::Method;

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use aacode_contracts::{ResponseError, ResponseResult, ResponseValue};
use tokio::sync::oneshot;

/// 应答的两种形态：带载荷的 `Ok`，以及只表示「收到了」的 `Ack`。
#[derive(Debug, Clone)]
pub enum Reply {
    Value(ResponseValue),
    Ack,
}

impl Reply {
    /// 区分「载荷」与「拒绝」：`Error` 一律是 [`RequestError::Rejected`]，不在这里分类。
    pub fn from_result(result: ResponseResult) -> Result<Self, RequestError> {
        match result {
            ResponseResult::Ok { value } => Ok(Self::Value(value)),
            ResponseResult::Ack => Ok(Self::Ack),
            ResponseResult::Error(error) => Err(RequestError::Rejected(error)),
        }
    }

    pub fn into_value(self) -> Option<ResponseValue> {
        match self {
            Self::Value(value) => Some(value),
            Self::Ack => None,
        }
    }
}

/// 请求失败的原因。超时的时长由调用方决定（这里只管「等了但没等到」）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestError {
    /// 连接已关闭：发送时失败，或等待期间断开（重连是另一条连接，旧请求不会重放）。
    Closed,
    /// server 没在期限内回这条请求。
    Timeout,
    /// server 明确拒绝，`error` 是它的分类与理由，调用方可按 `kind` 分支。
    Rejected(ResponseError),
    /// 应答形状与方法契约不符（见 [`Method`]）：两端契约漂移，不是 server 拒绝。
    Malformed(String),
}

impl std::fmt::Display for RequestError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed => write!(formatter, "连接已关闭，请求未完成"),
            Self::Timeout => write!(formatter, "等待应答超时"),
            Self::Rejected(error) => write!(formatter, "server 拒绝: {error}"),
            Self::Malformed(message) => write!(formatter, "应答不符合方法契约: {message}"),
        }
    }
}

impl std::error::Error for RequestError {}

/// 客户端运行时：请求号分配 + 等待者表。
///
/// 请求号只用来把应答归到具体请求，不参与顺序；订阅方法拿它当流 id，
/// fire-and-forget 的请求不登记等待者，应答到达时 `resolve` 就是空操作。
pub struct ClientRpc {
    next_request: AtomicU64,
    waiting: Mutex<HashMap<u64, oneshot::Sender<ResponseResult>>>,
    closed: std::sync::atomic::AtomicBool,
}

impl ClientRpc {
    pub fn new() -> Self {
        Self {
            next_request: AtomicU64::new(0),
            waiting: Mutex::new(HashMap::new()),
            closed: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// 下一个请求号。发送端与等待者必须用同一个号，所以只在这里分配。
    pub fn next_request_id(&self) -> u64 {
        self.next_request.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// 登记等待者。**必须在发送前调用**，否则应答可能先到而被当成空操作丢掉。
    pub fn wait(&self, request_id: u64) -> oneshot::Receiver<ResponseResult> {
        let (tx, rx) = oneshot::channel();
        if self.closed.load(Ordering::SeqCst) {
            // 连接已经关了：立刻让等待者拿到「已关闭」，不挂到超时。
            drop(tx);
        } else {
            self.waiting
                .lock()
                .expect("等待者锁被污染")
                .insert(request_id, tx);
        }
        rx
    }

    /// 应答到达：唤醒对应等待者。没有等待者就是空操作（流项与 fire-and-forget 都是）。
    pub fn resolve(&self, request_id: u64, result: ResponseResult) {
        let waiting = self
            .waiting
            .lock()
            .expect("等待者锁被污染")
            .remove(&request_id);
        if let Some(tx) = waiting {
            // 等待者可能已经超时走了，发送失败不是错误。
            let _ = tx.send(result);
        }
    }

    /// 连接断开：所有等待者立刻失败，而不是各自等到超时。
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let waiting = std::mem::take(&mut *self.waiting.lock().expect("等待者锁被污染"));
        drop(waiting);
    }
}

impl Default for ClientRpc {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aacode_contracts::AuthResult;

    fn ok() -> ResponseResult {
        ResponseResult::Ok {
            value: ResponseValue::Auth(AuthResult {
                ok: true,
                reason: None,
                client_id: None,
                client_token: None,
                default_cwd: String::new(),
            }),
        }
    }

    /// 请求号自增，应答按号归到对应等待者。
    #[tokio::test]
    async fn resolve_wakes_matching_waiter() {
        let rpc = ClientRpc::new();
        let first = rpc.next_request_id();
        let second = rpc.next_request_id();
        assert_eq!((first, second), (1, 2));

        let mut first_rx = rpc.wait(first);
        let mut second_rx = rpc.wait(second);
        rpc.resolve(second, ok());

        // 先唤醒的是第二个请求，第一个还在等。
        assert!(second_rx.try_recv().is_ok());
        assert!(first_rx.try_recv().is_err());
        rpc.resolve(first, ResponseResult::Ack);
        assert!(first_rx.try_recv().is_ok());
    }

    /// 没有等待者（fire-and-forget）时应答被直接丢掉，不是错误。
    #[test]
    fn resolve_without_waiter_is_noop() {
        let rpc = ClientRpc::new();
        rpc.resolve(42, ok());
        assert!(rpc.waiting.lock().unwrap().is_empty());
    }

    /// 断开后：已登记的等待者立刻收到关闭，之后登记的也一样。
    #[tokio::test]
    async fn close_fails_waiters_and_later_waits() {
        let rpc = ClientRpc::new();
        let mut before = rpc.wait(rpc.next_request_id());
        rpc.close();
        assert!(before.try_recv().is_err());

        let mut after = rpc.wait(rpc.next_request_id());
        assert!(after.try_recv().is_err(), "关闭后登记的等待者不该挂到超时");
    }

    /// `Error` 应答转成拒绝，`Ack` 转成无载荷的成功。
    #[test]
    fn reply_maps_result() {
        assert!(matches!(
            Reply::from_result(ResponseResult::Ack),
            Ok(Reply::Ack)
        ));
        assert!(matches!(
            Reply::from_result(ResponseResult::Error(ResponseError::Unauthenticated)),
            Err(RequestError::Rejected(ResponseError::Unauthenticated))
        ));
        assert!(matches!(
            Reply::from_result(ok()),
            Ok(Reply::Value(ResponseValue::Auth(_)))
        ));
    }
}
