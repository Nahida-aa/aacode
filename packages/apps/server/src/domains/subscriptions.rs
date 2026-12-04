//! 流订阅：壳（项目 / 线程壳）、单线程、server 配置。
//!
//! 订阅是两段式的：`hub.subscribe` 先进缓冲（此时实时事件积压），再准备历史
//! （快照或按游标重放）并 `hub.flush` 一次放进队列——客户端看到的顺序永远是
//! 「快照 → 重放 → 实时」。
//!
//! 订阅的结束有两种：客户端中断（`ClientFrame::Interrupt`，见 `ws`）由连接层退订；
//! 作用域本身没了（线程关闭 / 删除）由 `Hub::end_scope` 给订阅者发终态。
//! 订阅根本立不住（线程不存在）时这里直接发 `StreamEnd { error }`。

use std::sync::Arc;

use aacode_contracts::{
    ServerFrame, ShellSnapshot, ShellStreamItem, StreamItem, SubscribeShellRequest,
    SubscribeThreadRequest, ThreadSnapshot, ThreadStreamItem,
};
use aacode_rpc::errors::{MethodError, ThreadError};
use aacode_rpc::{StreamScope, can_resume_shell, can_resume_thread};

use super::projects::with_repositories;
use super::Ctx;
use crate::state::{ServerState, server_config_snapshot};

/// 订阅 server 配置：对齐 t3code，先发整份 `Snapshot` 作基准，
/// 之后每次变化再推一项对应事件。
pub(super) fn subscribe_server_config(ctx: &Ctx<'_>, connection: u64, stream: u64) {
    let item = server_config_snapshot(ctx.state);
    if ctx
        .state
        .hub
        .subscribe(connection, stream, StreamScope::ServerConfig)
    {
        ctx.state
            .hub
            .flush(connection, stream, 0, vec![StreamItem::ServerConfig(item)]);
    }
}

/// 订阅壳：先进缓冲 → 快照或按游标重放 → 一次 flush。
pub(super) async fn subscribe_shell(
    ctx: &Ctx<'_>,
    connection: u64,
    stream: u64,
    request: SubscribeShellRequest,
) {
    if !ctx
        .state
        .hub
        .subscribe(connection, stream, StreamScope::Shell)
    {
        return;
    }
    let (mut history, through) = match request.after_sequence {
        None => {
            let snapshot = shell_snapshot(ctx.state).await;
            let sequence = snapshot.snapshot_sequence;
            (
                vec![StreamItem::Shell(ShellStreamItem::Snapshot { snapshot })],
                sequence,
            )
        }
        Some(after) => {
            let replay = ctx.state.log.read_shell_after(after);
            if !can_resume_shell(&replay, after) {
                // 重放不了（缺口 / 已裁剪 / 游标超前）：让客户端重发一次不带游标的订阅。
                ctx.state.hub.flush(
                    connection,
                    stream,
                    0,
                    vec![StreamItem::Shell(ShellStreamItem::SnapshotRequired)],
                );
                return;
            }
            (
                replay
                    .items
                    .into_iter()
                    .map(|(sequence, event)| {
                        StreamItem::Shell(ShellStreamItem::from_event(sequence, event))
                    })
                    .collect(),
                replay.head,
            )
        }
    };
    if request.request_completion_marker.unwrap_or(false) {
        history.push(StreamItem::Shell(ShellStreamItem::Synchronized));
    }
    ctx.state.hub.flush(connection, stream, through, history);
}

/// 订阅线程：同壳，快照来自线程实体；订阅完再连 agent。
///
/// agent 重放的历史随后以 `event` 到达，序号都大于快照序号，客户端按序追平即可。
/// 目标线程不存在时流不成立：直接发终态（而不是静默地回一个空快照），
/// 客户端据此知道这个请求号作废。
pub(super) async fn subscribe_thread(
    ctx: &Ctx<'_>,
    connection: u64,
    stream: u64,
    request: SubscribeThreadRequest,
) {
    let thread_id = request.thread_id;
    if ctx.state.threads.summary(&thread_id).is_none() {
        ctx.state.hub.send(
            connection,
            ServerFrame::StreamEnd {
                request_id: stream,
                scope: StreamScope::thread(&thread_id),
                error: Some(ThreadError::thread_not_found(&thread_id).into_response_error()),
            },
        );
        return;
    }
    if !ctx
        .state
        .hub
        .subscribe(connection, stream, StreamScope::thread(&thread_id))
    {
        return;
    }
    let (mut history, through) = match request.after_sequence {
        None => {
            let (entries, sequence) = ctx.state.threads.snapshot(&thread_id);
            (
                vec![StreamItem::Thread {
                    thread_id: thread_id.clone(),
                    item: ThreadStreamItem::Snapshot {
                        snapshot: ThreadSnapshot {
                            snapshot_sequence: sequence,
                            entries,
                        },
                    },
                }],
                sequence,
            )
        }
        Some(after) => {
            let replay = ctx.state.log.read_thread_after(&thread_id, after);
            if !can_resume_thread(&replay, after) {
                ctx.state.hub.flush(
                    connection,
                    stream,
                    0,
                    vec![StreamItem::Thread {
                        thread_id: thread_id.clone(),
                        item: ThreadStreamItem::SnapshotRequired,
                    }],
                );
                return;
            }
            (
                replay
                    .items
                    .into_iter()
                    .map(|(sequence, event)| StreamItem::Thread {
                        thread_id: thread_id.clone(),
                        item: ThreadStreamItem::Event { sequence, event },
                    })
                    .collect(),
                replay.head,
            )
        }
    };
    if request.request_completion_marker.unwrap_or(false) {
        history.push(StreamItem::Thread {
            thread_id: thread_id.clone(),
            item: ThreadStreamItem::Synchronized,
        });
    }
    ctx.state.hub.flush(connection, stream, through, history);

    let _ = ctx.state.threads.handle(&thread_id).await;
    ctx.state.threads.replay_config_options(&thread_id);
}

/// 壳快照：项目（含仓库摘要）、活跃/归档线程、agent 列表。
///
/// 先读序号再读状态：中间追加的事件只可能让快照「更新一点」，绝不会缺席
/// （我们的壳事件都是幂等的 upsert/remove，重复应用无害）。
async fn shell_snapshot(state: &Arc<ServerState>) -> ShellSnapshot {
    let snapshot_sequence = state.log.latest_shell_sequence();
    // 只下发侧边栏里打开的项目；移除过（`opened = false`）的留给 `ProjectList` 的
    // 「Recently Opened」列表，不进壳流。
    let projects = with_repositories(state.projects.open_projects()).await;
    let (threads, archived_threads) = split_threads(state.threads.list());
    ShellSnapshot {
        snapshot_sequence,
        projects,
        threads,
        archived_threads,
    }
}

fn split_threads(
    threads: Vec<aacode_contracts::ThreadShell>,
) -> (Vec<aacode_contracts::ThreadShell>, Vec<aacode_contracts::ThreadShell>) {
    let mut active = Vec::new();
    let mut archived = Vec::new();
    for thread in threads {
        if thread.archived {
            archived.push(thread);
        } else {
            active.push(thread);
        }
    }
    (active, archived)
}
