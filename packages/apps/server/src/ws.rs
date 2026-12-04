//! WebSocket 连接：升级、认证、把已认证方法交给 [`crate::domains`]、按 hub 写回帧。
//!
//! 一条连接的生命周期都在 [`handle_client`] 里：认证前只放行 `Auth`，认证成功后把
//! 发送端交给 [`Hub`] 登记；之后一元方法回 [`ServerFrame::Response`]（按 `request_id`
//! 归属），订阅方法回 [`ServerFrame::Stream`]（`request_id` 就是流 id）。
//!
//! 这里只管**连接**：认证、分发入口、帧的写出与撤销断连。方法语义在
//! [`crate::domains`] 里按领域实现；流的快照 / 重放在其 `subscriptions` 子模块。
//!
//! 发送队列有界，慢连接直接被摘除，由客户端重连 + 新订阅的快照自愈，不再静默丢消息。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use aacode_contracts::{
    AuthRequest, AuthResult, ClientMethod, ClientRequest, ResponseError, ResponseResult,
    ResponseValue, ServerFrame,
};
use aacode_rpc::Hub;
use axum::{
    extract::{
        ConnectInfo, State, WebSocketUpgrade,
        ws::{Message as WsMessage, WebSocket},
    },
    response::Response,
};
use futures::{SinkExt, StreamExt};
use tokio::sync::{broadcast, mpsc};

use crate::auth::AuthAttempt;
use crate::domains::dispatch;
use crate::state::ServerState;

pub(crate) async fn ws_upgrade(
    ws: WebSocketUpgrade,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    State(state): State<Arc<ServerState>>,
) -> Response {
    ws.on_upgrade(move |socket| handle_client(socket, state, peer))
}

/// 未认证连接的自有发送端：登记进 hub 之前靠它回认证结果 / 未认证错误。
type LocalSender = mpsc::Sender<ServerFrame>;

async fn handle_client(websocket: WebSocket, state: Arc<ServerState>, peer: SocketAddr) {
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
                let Some(ClientRequest { request_id, method }) = ClientRequest::from_json(&text)
                    else { continue };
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
                        // `None` = 订阅分支自己发了流项（先缓冲，再 flush 历史）。
                        if let Some(result) = dispatch(&state, id, request_id, method).await {
                            let _ = state.hub.send(
                                id,
                                ServerFrame::Response {
                                    request_id,
                                    result,
                                },
                            );
                        }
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
    let frame = ServerFrame::Response {
        request_id,
        result,
    };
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
