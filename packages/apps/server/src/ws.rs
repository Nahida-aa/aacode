//! WebSocket 连接：升级、认证、把已认证方法交给 [`crate::domains`]、按 hub 写回帧。
//!
//! 一条连接的生命周期都在 [`handle_client`] 里：认证前只放行 `Auth`，认证成功后把
//! 发送端交给 [`Hub`] 登记；之后一元方法回 [`ServerFrame::Response`]（按 `request_id`
//! 归属），订阅方法回 [`ServerFrame::Stream`]（`request_id` 就是流 id），流的终态是
//! [`ServerFrame::StreamEnd`]。
//!
//! 控制帧（[`ClientFrame::Ping`] / `Interrupt` / `Ack`）只影响这一层：
//! - `ping`：立刻回 `pong`，不经过方法分发；
//! - `interrupt`：取消还在跑的方法调用；若这个请求号是一条流，则退订并给它
//!   [`ServerFrame::StreamEnd`]（仍在跑的任务先 abort）；
//! - `ack`：把累计确认交给 [`Hub::ack`]，用于识别「没在读」的客户端。
//!
//! 每个已认证方法在自己的任务里跑（`in_flight` 记着它们的句柄）：一个慢方法
//! （连 agent、fork、导入）不能挡住同一连接上的控制帧与其它请求，中断也才有落点。
//!
//! 这里只管**连接**：认证、分发入口、帧的写出与撤销断连。方法语义在
//! [`crate::domains`] 里按领域实现；流的快照 / 重放在其 `subscriptions` 子模块。
//!
//! 发送队列有界，慢连接直接被摘除，由客户端重连 + 新订阅的快照自愈，不再静默丢消息。

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use aacode_contracts::{
    AuthRequest, AuthResult, ClientFrame, ClientMethod, ResponseError, ResponseResult,
    ResponseValue, ServerFrame,
};
use aacode_rpc::Hub;
use axum::{
    extract::{
        ConnectInfo, State, WebSocketUpgrade,
        ws::{Message as WsMessage, WebSocket},
    },
    http::{HeaderMap, header},
    response::Response,
};
use futures::{SinkExt, StreamExt};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;

use crate::auth::AuthAttempt;
use crate::domains::dispatch;
use crate::state::ServerState;

pub(crate) async fn ws_upgrade(
    ws: WebSocketUpgrade,
    headers: HeaderMap,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(state): State<Arc<ServerState>>,
) -> Response {
    // 浏览器会话：建过 Cookie 的浏览器在握手时自动带上它，客户端不必再持有凭据。
    let cookie = state
        .descriptor
        .auth
        .session_cookie_name
        .as_deref()
        .and_then(|name| session_cookie(&headers, name));
    ws.on_upgrade(move |socket| handle_client(socket, state, peer, cookie))
}

/// 从 `Cookie` 头里取指定名字的值（同名只取第一个非空值）。
fn session_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| key.trim() == name)
        .map(|(_, value)| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// 未认证连接的自有发送端：登记进 hub 之前靠它回认证结果 / 未认证错误。
type LocalSender = mpsc::Sender<ServerFrame>;

async fn handle_client(
    websocket: WebSocket,
    state: Arc<ServerState>,
    peer: SocketAddr,
    cookie: Option<String>,
) {
    let (mut writer, mut reader) = websocket.split();
    // 认证后的客户端身份（撤销断连认它）；None = 还没认证。
    let mut client_id: Option<String> = None;
    // 认证后由 hub 接管发送端；None 时用 local 自己发。
    let mut connection: Option<u64> = None;
    // 本次连接的默认 cwd：客户端同设备时给它自己的目录，否则 server 启动目录。
    let mut preferred_cwd = state.cwd.clone();
    // 发送队列：有界（见 `Hub::channel`），认证后所有权交给 hub。
    let (tx, mut rx) = Hub::channel();
    let mut local: Option<LocalSender> = Some(tx);
    let mut revocations = state.auth.revocations();
    // 还在跑的方法调用：`interrupt` 取消它们，顺带在每次新请求时清掉已完成的。
    let mut in_flight: HashMap<u64, JoinHandle<()>> = HashMap::new();

    loop {
        tokio::select! {
            // 被撤销的客户端即使连接还在也要断开（R4）。
            revoked = revocations.recv() => match revoked {
                Ok(revoked) => {
                    if client_id.as_deref() == Some(revoked.as_str()) {
                        // 先把已排队的应答写完（撤销请求自己的应答就在里面），再断开。
                        while let Ok(frame) = rx.try_recv() {
                            let _ = writer
                                .send(WsMessage::Text(frame.to_json().into()))
                                .await;
                        }
                        break;
                    }
                }
                // 漏收的撤销消息：直接查登记表，别让被撤销的连接留在原地。
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if client_id.as_deref().is_some_and(|id| state.auth.is_revoked(id)) {
                        break;
                    }
                }
                // 发送端关闭 = server 正在退出。
                Err(broadcast::error::RecvError::Closed) => break,
            },
            incoming = reader.next() => {
                let Some(Ok(WsMessage::Text(text))) = incoming else { break };
                let Some(frame) = ClientFrame::from_json(&text) else { continue };
                // 控制帧先处理：它们不参与授权判定，也不产生业务侧副作用。
                let (request_id, method) = match frame {
                    ClientFrame::Request { request_id, method } => (request_id, method),
                    ClientFrame::Ping => {
                        send_frame(&state, connection, &local, ServerFrame::Pong);
                        continue;
                    }
                    ClientFrame::Ack { stream, through } => {
                        if let Some(id) = connection {
                            state.hub.ack(id, stream, through);
                        }
                        continue;
                    }
                    ClientFrame::Interrupt { request_id } => {
                        // 还在跑的任务先取消（已结束的请求没有句柄）。
                        let task = in_flight.remove(&request_id);
                        if let Some(task) = &task {
                            task.abort();
                        }
                        let Some(id) = connection else { continue };
                        // 订阅的 request_id 同时也是流 id：退订成功说明这是一条流，
                        // 终态走 StreamEnd；否则按一元请求回 Interrupted。
                        if let Some(scope) = state.hub.unsubscribe(id, request_id) {
                            send_frame(
                                &state,
                                connection,
                                &local,
                                ServerFrame::StreamEnd {
                                    request_id,
                                    scope,
                                    error: Some(ResponseError::Interrupted),
                                },
                            );
                        } else if task.is_some() {
                            respond(
                                &state,
                                connection,
                                &local,
                                request_id,
                                ResponseResult::Error(ResponseError::Interrupted),
                            );
                        }
                        continue;
                    }
                };
                match method {
                    // 一条连接只认证一次：重复认证不会刷新凭据，也不该再消耗配对码。
                    ClientMethod::Auth(_) if connection.is_some() => {
                        respond(&state, connection, &local, request_id, ResponseResult::Ack);
                    }
                    ClientMethod::Auth(AuthRequest {
                        credential,
                        client,
                        cwd,
                    }) => {
                        // 显式凭据优先：Cookie 只在客户端没带凭据时兜底（浏览器读不到
                        // HttpOnly Cookie，它的 Auth 帧本来就是空的）。
                        let credential = if credential.trim().is_empty() {
                            cookie.clone().unwrap_or_default()
                        } else {
                            credential
                        };
                        // 三条入口：本机引导凭据 → 已登记凭据 → 一次性配对码。
                        let AuthAttempt { outcome, renewed_code } =
                            state.auth.authenticate(&credential, &client, peer);
                        let (value, registered) = match outcome {
                            Ok(session) => {
                                preferred_cwd = cwd
                                    .map(PathBuf::from)
                                    .filter(|path| path.is_absolute() && path.is_dir())
                                    .unwrap_or_else(|| state.cwd.clone());
                                client_id = Some(session.client_id.clone());
                                (
                                    AuthResult {
                                        ok: true,
                                        reason: None,
                                        client_id: Some(session.client_id),
                                        client_token: Some(session.client_token),
                                        default_cwd: preferred_cwd.to_string_lossy().into_owned(),
                                    },
                                    true,
                                )
                            }
                            Err(reason) => (
                                AuthResult {
                                    ok: false,
                                    reason: Some(reason),
                                    client_id: None,
                                    client_token: None,
                                    default_cwd: preferred_cwd.to_string_lossy().into_owned(),
                                },
                                false,
                            ),
                        };
                        if registered {
                            // 认证成功才登记：未认证连接订阅不到任何流。
                            let id = state
                                .hub
                                .register(local.take().expect("认证前应持有本地发送端"));
                            connection = Some(id);
                        }
                        respond(
                            &state,
                            connection,
                            &local,
                            request_id,
                            ResponseResult::Ok {
                                value: ResponseValue::Auth(value),
                            },
                        );
                        if let Some(code) = renewed_code {
                            // 配对码用掉/失效即换新：新码只出现在终端里。
                            eprintln!("新配对码: {code}（一次性，10 分钟内有效）");
                        }
                    }
                    _method if connection.is_none() => {
                        respond(
                            &state,
                            connection,
                            &local,
                            request_id,
                            ResponseResult::Error(ResponseError::Unauthenticated),
                        );
                    }
                    method => {
                        let id = connection.expect("已认证连接必须有 hub 登记号");
                        // 每个方法独立跑：慢方法（连 agent / fork / 导入）不能挡住
                        // 同一连接上的控制帧，中断也才有可以取消的落点。
                        in_flight.retain(|_, task| !task.is_finished());
                        let task_state = Arc::clone(&state);
                        in_flight.insert(
                            request_id,
                            tokio::spawn(async move {
                                // `None` = 订阅分支自己发了流项（先缓冲，再 flush 历史）。
                                if let Some(result) =
                                    dispatch(Arc::clone(&task_state), id, request_id, method).await
                                {
                                    let _ = task_state.hub.send(
                                        id,
                                        ServerFrame::Response {
                                            request_id,
                                            result,
                                        },
                                    );
                                }
                            }),
                        );
                    }
                }
            }
            frame = rx.recv() => {
                let Some(frame) = frame else {
                    // hub 丢掉了这个连接（慢 / server 退出），写不出去了。
                    break;
                };
                // 写失败 = 对端已断开，按关闭处理（照常走下面的 unregister）。
                if writer.send(WsMessage::Text(frame.to_json().into())).await.is_err() {
                    break;
                }
            }
        }
    }
    if let Some(id) = connection {
        state.hub.unregister(id);
    }
}

/// 回一帧应答：已登记走 hub（顺带发现连接已被摘除），未登记只能用本地发送端。
fn respond(
    state: &ServerState,
    connection: Option<u64>,
    local: &Option<LocalSender>,
    request_id: u64,
    result: ResponseResult,
) {
    send_frame(
        state,
        connection,
        local,
        ServerFrame::Response {
            request_id,
            result,
        },
    );
}

/// 往这条连接写一帧（应答或心跳应答）。未认证时 hub 里还没有它，用本地发送端。
fn send_frame(
    state: &ServerState,
    connection: Option<u64>,
    local: &Option<LocalSender>,
    frame: ServerFrame,
) {
    match connection {
        Some(id) => {
            let _ = state.hub.send(id, frame);
        }
        None => {
            if let Some(local) = local {
                let _ = local.try_send(frame);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::session_cookie;
    use axum::http::{HeaderMap, HeaderValue, header};

    #[test]
    fn session_cookie_is_read_by_name() {
        let mut headers = HeaderMap::new();
        headers.append(
            header::COOKIE,
            HeaderValue::from_static("a=1; aacode_session_19999=token; b=2"),
        );
        assert_eq!(
            session_cookie(&headers, "aacode_session_19999").as_deref(),
            Some("token")
        );
        assert_eq!(session_cookie(&headers, "a").as_deref(), Some("1"));
        assert_eq!(session_cookie(&headers, "missing"), None);
    }

    /// 同名但值为空、或根本没有 Cookie 头：都当作没带会话。
    #[test]
    fn empty_cookie_is_absent() {
        let mut headers = HeaderMap::new();
        headers.append(
            header::COOKIE,
            HeaderValue::from_static("aacode_session_19999="),
        );
        assert_eq!(session_cookie(&headers, "aacode_session_19999"), None);
        assert_eq!(session_cookie(&HeaderMap::new(), "aacode_session_19999"), None);
    }
}
