//! 客户端状态投影：协议流项 → 与 UI 无关的状态，外加上「下一件要做的事」。
//!
//! 桌面端 / CLI / Web 原先各自手写「帧 → 状态」：各自维护壳游标、各自按序号丢重复、
//! 各自按「版本号 / 内容比较」丢旧 agent 列表。协议一改（v3 → v4 就是一次）三处都要跟着动。
//! 这里把那份逻辑收成一份：
//!
//! - 状态：壳（项目 / 线程表）、server 配置（agent provider 列表）、每条线程的游标；
//! - 决策：[`ClientState::apply`] 返回 [`Outcome`]，其中 [`Outcome::Subscribe`] 就是
//!   「需要重订阅」——带游标续传还是不带游标重拿快照由这里判断；
//! - 订阅：[`Subscription`] 与 [`Subscription::to_method`]，客户端不必自己拼
//!   `after_sequence`，也不会漏掉追平标记。
//!
//! 边界：条目怎么画成聊天记录、面板怎么排，仍然是客户端的事——那是渲染，不是协议。
//! 对应 t3code 的 `packages/client-runtime/src/state`（app 只读投影，不碰 wire 类型）。

mod cursor;
mod server_config;
mod shell;

use std::collections::HashMap;

use aacode_contracts::{
    ClientMethod, Project, StreamItem, ThreadEvent, ThreadShell, ThreadSnapshot, ThreadStreamItem,
};

pub use server_config::ServerConfigState;
pub use shell::ShellState;

use crate::cursor::{Cursor, Step};

/// 需要发起的订阅。客户端把它翻译成 [`ClientMethod`] 发出去即可。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subscription {
    /// 壳流：`after_sequence` 为本地游标，`None` = 重新拿快照。
    Shell { after_sequence: Option<u64> },
    /// 线程流：游标是该线程自己的序号。
    Thread {
        thread_id: String,
        after_sequence: Option<u64>,
    },
    /// server 配置：首项是整份 `Snapshot`，之后按事件种类更新。
    ServerConfig,
}

impl Subscription {
    /// 翻译成客户端方法。
    ///
    /// 追平标记在这里统一带上：三个客户端都靠 `synchronized` 判断「已经追平」，
    /// 少带一次就会让客户端永远停在「同步中」。
    pub fn to_method(&self) -> ClientMethod {
        match self {
            Self::Shell { after_sequence } => ClientMethod::SubscribeShell {
                after_sequence: *after_sequence,
                request_completion_marker: Some(true),
            },
            Self::Thread {
                thread_id,
                after_sequence,
            } => ClientMethod::SubscribeThread {
                thread_id: thread_id.clone(),
                after_sequence: *after_sequence,
                request_completion_marker: Some(true),
            },
            Self::ServerConfig => ClientMethod::SubscribeServerConfig,
        }
    }
}

/// 一条流项处理完之后需要做的事（每项最多一件）。
#[derive(Debug, Clone)]
pub enum Outcome {
    /// 壳快照：项目与线程表整体替换。内容读 [`ClientState::shell`]。
    ShellSnapshot,
    /// 壳增量：项目新增 / 更新（列表里就地替换）。
    ShellProjectUpdated(Project),
    ShellProjectRemoved(String),
    /// 壳增量：线程新增 / 更新（归档状态变了会换表）。
    ShellThreadUpdated(ThreadShell),
    /// 壳增量：线程没了（已从两张表里摘掉，本地游标也已作废）。
    ShellThreadRemoved(String),
    /// 壳已追平：此时线程表是权威的，可以据此决定订阅哪条线程。
    ShellSynchronized,
    /// 线程快照：视图应整体重建（右侧内容就是快照里的条目历史）。
    ThreadSnapshot {
        thread_id: String,
        snapshot: ThreadSnapshot,
    },
    /// 线程事件（已通过序号校验，越序的不会送到这里）。
    ThreadEvent {
        thread_id: String,
        event: ThreadEvent,
    },
    /// agent provider 列表变了（内容从 [`ClientState::server_config`] 读）。
    AgentsChanged,
    /// 需要发起的订阅（缺口续传 / 快照续不上）。
    Subscribe(Subscription),
}

/// 一个连接上所有订阅流的投影。
///
/// 生命周期跟着「连哪台 server」走：重新配对要 [`ClientState::reset`]，
/// 断线重连则**不能**清——正是靠这里的游标续传。
#[derive(Debug, Default)]
pub struct ClientState {
    shell: ShellState,
    server_config: ServerConfigState,
    /// 每条线程一条游标：切走再切回来、断线重连都靠它续传。
    thread_cursors: HashMap<String, Cursor>,
}

impl ClientState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn shell(&self) -> &ShellState {
        &self.shell
    }

    pub fn server_config(&self) -> &ServerConfigState {
        &self.server_config
    }

    /// 壳订阅：带本地游标（没有游标时 server 回快照）。
    pub fn shell_subscription(&self) -> Subscription {
        Subscription::Shell {
            after_sequence: self.shell.sequence(),
        }
    }

    /// 一条线程的订阅：带该线程的本地游标。
    pub fn thread_subscription(&self, thread_id: &str) -> Subscription {
        Subscription::Thread {
            thread_id: thread_id.to_owned(),
            after_sequence: self.thread_sequence(thread_id),
        }
    }

    /// 某条线程已经应用到哪一号。
    pub fn thread_sequence(&self, thread_id: &str) -> Option<u64> {
        self.thread_cursors.get(thread_id).and_then(Cursor::last)
    }

    /// 丢掉一条线程的本地状态（会话已结束）：游标作废，下次订阅重拿快照。
    pub fn forget_thread(&mut self, thread_id: &str) {
        self.thread_cursors.remove(thread_id);
    }

    /// 一次性查询（`ProjectList`）的应答：只覆盖列表，不动游标。
    pub fn set_projects(&mut self, projects: Vec<Project>) {
        self.shell.set_projects(projects);
    }

    /// 一次性查询（`ThreadList`）的应答：只覆盖列表，不动游标。
    pub fn set_threads(&mut self, threads: Vec<ThreadShell>) {
        self.shell.set_threads(threads);
    }

    /// 换 server（重新配对）后清空：游标与配置基准都不能跨 server 复用。
    ///
    /// 注意：`AgentList` 这类一次性应答**不写状态**（配置流才是权威来源），所以这里
    /// 不存在「重置版本号」这种要求——重连后配置流的第一项一定是 `Snapshot`。
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// 应用一条流项，返回需要做的下一件事（`None` = 重复 / 越序 / 无变化）。
    pub fn apply(&mut self, item: StreamItem) -> Option<Outcome> {
        match item {
            StreamItem::Shell(item) => {
                let outcome = self.shell.apply(item);
                // 线程已从壳里消失：它的本地投影也没有意义了。
                if let Some(Outcome::ShellThreadRemoved(thread_id)) = &outcome {
                    self.thread_cursors.remove(thread_id);
                }
                outcome
            }
            StreamItem::Thread { thread_id, item } => self.apply_thread(thread_id, item),
            StreamItem::ServerConfig(item) => self
                .server_config
                .apply(item)
                .then_some(Outcome::AgentsChanged),
        }
    }

    fn apply_thread(&mut self, thread_id: String, item: ThreadStreamItem) -> Option<Outcome> {
        match item {
            // 线段的追平标记：客户端目前不需要区分「线程同步完」和「又来了一条事件」。
            ThreadStreamItem::Synchronized => None,
            // 游标续不上：重订阅但不带游标，等 server 发快照。
            ThreadStreamItem::SnapshotRequired => {
                self.thread_cursors.remove(&thread_id);
                Some(Outcome::Subscribe(Subscription::Thread {
                    thread_id,
                    after_sequence: None,
                }))
            }
            ThreadStreamItem::Snapshot { snapshot } => {
                self.thread_cursors
                    .insert(thread_id.clone(), Cursor::at(snapshot.snapshot_sequence));
                Some(Outcome::ThreadSnapshot { thread_id, snapshot })
            }
            ThreadStreamItem::Event { sequence, event } => {
                let cursor = self.thread_cursors.entry(thread_id.clone()).or_default();
                match cursor.accept(sequence) {
                    Step::Apply => Some(Outcome::ThreadEvent { thread_id, event }),
                    Step::Drop => None,
                    // 缺口：这条事件之前的内容都会丢，带游标重订阅自愈。
                    Step::Gap => Some(Outcome::Subscribe(Subscription::Thread {
                        thread_id,
                        after_sequence: cursor.last(),
                    })),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aacode_contracts::{
        Project, ServerConfigItem, ShellSnapshot, ShellStreamItem, ThreadLocation, ThreadShell,
        ThreadSnapshot, ThreadStreamItem,
    };

    fn project(id: &str) -> Project {
        Project {
            id: id.to_owned(),
            path: format!("/tmp/{id}"),
            title: id.to_owned(),
            created_at: "0".into(),
            repository: None,
        }
    }

    fn thread(id: &str) -> ThreadShell {
        ThreadShell {
            thread_id: id.to_owned(),
            project_id: None,
            agent_session_id: None,
            agent: "test".into(),
            cwd: "/tmp".into(),
            title: Some(id.to_owned()),
            updated_at: None,
            archived: false,
        }
    }

    fn snapshot(sequence: u64, projects: Vec<Project>, threads: Vec<ThreadShell>) -> StreamItem {
        StreamItem::Shell(ShellStreamItem::Snapshot {
            snapshot: ShellSnapshot {
                snapshot_sequence: sequence,
                projects,
                threads,
                archived_threads: Vec::new(),
            },
        })
    }

    #[test]
    fn shell_snapshot_then_delta() {
        let mut state = ClientState::new();
        let outcome = state.apply(snapshot(5, vec![project("a")], vec![thread("t1")]));
        assert!(matches!(outcome, Some(Outcome::ShellSnapshot)));
        assert_eq!(state.shell().projects().len(), 1);
        assert_eq!(state.shell().sequence(), Some(5));
        assert!(state.shell().is_loaded());

        let outcome = state.apply(StreamItem::Shell(ShellStreamItem::ProjectUpdated {
            sequence: 6,
            project: project("b"),
        }));
        assert!(matches!(outcome, Some(Outcome::ShellProjectUpdated(_))));
        assert_eq!(state.shell().projects().len(), 2);
        assert_eq!(state.shell().sequence(), Some(6));

        // 重复项（重复订阅 / 重放与实时重叠）：丢弃。
        let outcome = state.apply(StreamItem::Shell(ShellStreamItem::ProjectUpdated {
            sequence: 6,
            project: project("b"),
        }));
        assert!(outcome.is_none());
    }

    /// 取出一项里的重订阅决定。
    fn subscribe(outcome: Option<Outcome>) -> Subscription {
        match outcome {
            Some(Outcome::Subscribe(subscription)) => subscription,
            other => panic!("期望重订阅，实际 {other:?}"),
        }
    }

    #[test]
    fn shell_gap_resubscribes_with_cursor_and_drops_until_replay() {
        let mut state = ClientState::new();
        state.apply(snapshot(1, Vec::new(), Vec::new()));

        let outcome = state.apply(StreamItem::Shell(ShellStreamItem::ProjectRemoved {
            sequence: 3,
            project_id: "a".into(),
        }));
        assert_eq!(
            subscribe(outcome),
            Subscription::Shell {
                after_sequence: Some(1)
            }
        );
        // 重放到达前的越序项一律丢掉，别把状态画到旧的底子上。
        let outcome = state.apply(StreamItem::Shell(ShellStreamItem::ProjectRemoved {
            sequence: 4,
            project_id: "a".into(),
        }));
        assert!(outcome.is_none());
        // 重放补齐后继续推进。
        let outcome = state.apply(StreamItem::Shell(ShellStreamItem::ProjectUpdated {
            sequence: 2,
            project: project("a"),
        }));
        assert!(matches!(outcome, Some(Outcome::ShellProjectUpdated(_))));
        assert_eq!(state.shell().sequence(), Some(2));
    }

    #[test]
    fn shell_snapshot_required_resets_cursor() {
        let mut state = ClientState::new();
        state.apply(snapshot(9, vec![project("a")], Vec::new()));
        let outcome = state.apply(StreamItem::Shell(ShellStreamItem::SnapshotRequired));
        assert_eq!(
            subscribe(outcome),
            Subscription::Shell {
                after_sequence: None
            }
        );
        assert_eq!(state.shell().sequence(), None);
        // 快照到达后从头开始。
        state.apply(snapshot(2, Vec::new(), Vec::new()));
        assert_eq!(state.shell().sequence(), Some(2));
        assert!(state.shell().projects().is_empty());
    }

    #[test]
    fn thread_removed_drops_local_cursor() {
        let mut state = ClientState::new();
        state.apply(snapshot(1, Vec::new(), vec![thread("t1")]));
        state.apply(StreamItem::Thread {
            thread_id: "t1".into(),
            item: ThreadStreamItem::Snapshot {
                snapshot: ThreadSnapshot {
                    snapshot_sequence: 7,
                    entries: Vec::new(),
                },
            },
        });
        assert_eq!(state.thread_sequence("t1"), Some(7));

        let outcome = state.apply(StreamItem::Shell(ShellStreamItem::ThreadRemoved {
            sequence: 2,
            location: ThreadLocation::Active,
            thread_id: "t1".into(),
        }));
        assert!(matches!(
            outcome,
            Some(Outcome::ShellThreadRemoved(thread_id)) if thread_id == "t1"
        ));
        assert_eq!(state.thread_sequence("t1"), None);
        assert!(state.shell().thread("t1").is_none());
        assert_eq!(
            state.thread_subscription("t1"),
            Subscription::Thread {
                thread_id: "t1".into(),
                after_sequence: None
            }
        );    }

    #[test]
    fn thread_gap_resubscribes() {
        let mut state = ClientState::new();
        state.apply(StreamItem::Thread {
            thread_id: "t1".into(),
            item: ThreadStreamItem::Snapshot {
                snapshot: ThreadSnapshot {
                    snapshot_sequence: 3,
                    entries: Vec::new(),
                },
            },
        });
        let outcome = state.apply(StreamItem::Thread {
            thread_id: "t1".into(),
            item: ThreadStreamItem::Event {
                sequence: 5,
                event: ThreadEvent::ThreadEnded { reason: None },
            },
        });
        assert_eq!(
            subscribe(outcome),
            Subscription::Thread {
                thread_id: "t1".into(),
                after_sequence: Some(3)
            }
        );
    }

    #[test]
    fn server_config_snapshot_then_provider_statuses() {
        use acp_types::AgentDescriptor;

        let mut state = ClientState::new();
        let agent = |name: &str| AgentDescriptor::local(name, name, Vec::new());
        let snapshot = |agents: Vec<AgentDescriptor>| {
            StreamItem::ServerConfig(ServerConfigItem::Snapshot {
                config: aacode_contracts::ServerConfig { agents },
            })
        };
        let statuses = |agents: Vec<AgentDescriptor>| {
            StreamItem::ServerConfig(ServerConfigItem::AgentProviderStatuses { agents })
        };

        // 订阅起点：整份配置。
        assert!(matches!(
            state.apply(snapshot(vec![agent("a")])),
            Some(Outcome::AgentsChanged)
        ));
        assert!(state.server_config().is_loaded());
        assert_eq!(state.server_config().agents().len(), 1);

        // 探测结果整份覆盖，内容相同则不惊动 UI（服务端已去重，这里兜住重连重叠）。
        assert!(state.apply(statuses(vec![agent("a")])).is_none());

        // 成员变化：整份替换。
        assert!(matches!(
            state.apply(statuses(vec![agent("a"), agent("b")])),
            Some(Outcome::AgentsChanged)
        ));
        assert_eq!(state.server_config().agents().len(), 2);

        // 再次重连：新的 Snapshot 就是新基准（没有版本号要 reset）。
        assert!(matches!(
            state.apply(snapshot(vec![agent("c")])),
            Some(Outcome::AgentsChanged)
        ));
        assert_eq!(state.server_config().agents()[0].name, "c");
    }

    #[test]
    fn thread_list_response_splits_archive_without_touching_cursor() {
        let mut state = ClientState::new();
        state.apply(snapshot(4, Vec::new(), Vec::new()));
        let mut archived = thread("old");
        archived.archived = true;
        state.set_threads(vec![thread("new"), archived]);
        assert_eq!(state.shell().active_threads().len(), 1);
        assert_eq!(state.shell().archived_threads().len(), 1);
        assert_eq!(state.shell().threads().count(), 2);
        assert_eq!(state.shell().sequence(), Some(4));
    }
}
