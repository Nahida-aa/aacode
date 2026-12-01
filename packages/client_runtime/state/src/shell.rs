//! 壳投影：项目、线程表（活跃 / 归档）与这条流自己的游标。
//!
//! 壳是「列表」：快照给出权威内容，之后只有 upsert / remove。快照与增量都落在这里，
//! 客户端只读切片，不再自己 `match` 流项——协议将来多一种壳事件，只改这个文件。

use aacode_contracts::{Project, ShellSnapshot, ShellStreamItem, ThreadShell};

use crate::cursor::{Cursor, Step};
use crate::{Outcome, Source, Subscription};

/// 壳投影。还没收到快照时列表为空、游标没有起点。
#[derive(Debug, Default)]
pub struct ShellState {
    /// 内容来自哪里：缓存水合后是 [`Source::Cache`]，server 的流一到就是 [`Source::Live`]。
    source: Source,
    projects: Vec<Project>,
    threads: Vec<ThreadShell>,
    archived: Vec<ThreadShell>,
    cursor: Cursor,
}

impl ShellState {
    /// 是否有内容可画（缓存或 live）。
    pub fn is_loaded(&self) -> bool {
        self.source != Source::Empty
    }

    /// 当前内容是缓存还是 server 确认过的。
    pub fn source(&self) -> Source {
        self.source
    }

    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    /// 活跃线程在前、归档在后，与 `ThreadList` 应答同形。
    pub fn threads(&self) -> impl Iterator<Item = &ThreadShell> {
        self.threads.iter().chain(self.archived.iter())
    }

    pub fn active_threads(&self) -> &[ThreadShell] {
        &self.threads
    }

    pub fn archived_threads(&self) -> &[ThreadShell] {
        &self.archived
    }

    pub fn thread(&self, thread_id: &str) -> Option<&ThreadShell> {
        self.threads()
            .find(|thread| thread.thread_id == thread_id)
    }

    /// 壳流游标：重连时靠它续传。
    pub fn sequence(&self) -> Option<u64> {
        self.cursor.last()
    }

    /// 把当前行整理成快照（写缓存用）：序号取本地游标，没有游标时为 0。
    pub fn snapshot(&self) -> ShellSnapshot {
        ShellSnapshot {
            snapshot_sequence: self.cursor.last().unwrap_or(0),
            projects: self.projects.clone(),
            threads: self.threads.clone(),
            archived_threads: self.archived.clone(),
        }
    }

    /// 一次性查询（`ProjectList`）的应答：只覆盖列表，不动游标。
    pub(crate) fn set_projects(&mut self, projects: Vec<Project>) {
        self.projects = projects;
    }

    /// 一次性查询（`ThreadList`）的应答：按 `archived` 分表，不动游标。
    ///
    /// 壳流随后的增量仍按序号纠正它，两边的 upsert / remove 语义一致。
    pub(crate) fn set_threads(&mut self, threads: Vec<ThreadShell>) {
        let (active, archived) = split_threads(threads);
        self.threads = active;
        self.archived = archived;
    }

    /// 应用一条壳流项。
    pub(crate) fn apply(&mut self, item: ShellStreamItem) -> Option<Outcome> {
        match item {
            // 追平标记：快照与重放都发完了，之后的都是实时事件。
            ShellStreamItem::Synchronized => {
                self.mark_live();
                Some(Outcome::ShellSynchronized)
            }
            // 游标续不上（server 重启 / 日志已裁剪）：丢掉游标重新拿快照。
            ShellStreamItem::SnapshotRequired => {
                self.cursor.invalidate();
                Some(Outcome::Subscribe(Subscription::Shell {
                    after_sequence: None,
                }))
            }
            ShellStreamItem::Snapshot { snapshot } => {
                self.install(snapshot, Source::Live);
                // 快照整份都在 `self` 里，不再复制一份给调用方。
                Some(Outcome::ShellSnapshot)
            }
            ShellStreamItem::ProjectUpdated { sequence, project } => {
                match self.cursor.accept(sequence) {
                    Step::Apply => {
                        self.mark_live();
                        match self.projects.iter_mut().find(|item| item.id == project.id) {
                            Some(existing) => *existing = project.clone(),
                            None => self.projects.push(project.clone()),
                        }
                        Some(Outcome::ShellProjectUpdated(project))
                    }
                    Step::Drop => None,
                    Step::Gap => Some(self.resubscribe()),
                }
            }
            ShellStreamItem::ProjectRemoved {
                sequence,
                project_id,
            } => match self.cursor.accept(sequence) {
                Step::Apply => {
                    self.mark_live();
                    self.projects.retain(|item| item.id != project_id);
                    Some(Outcome::ShellProjectRemoved(project_id))
                }
                Step::Drop => None,
                Step::Gap => Some(self.resubscribe()),
            },
            // `location` 不参与判定：`ThreadShell::archived` 就是它的来源，直接用。
            ShellStreamItem::ThreadUpdated {
                sequence, thread, ..
            } => match self.cursor.accept(sequence) {
                Step::Apply => {
                    self.mark_live();
                    self.upsert_thread(thread.clone());
                    Some(Outcome::ShellThreadUpdated(thread))
                }
                Step::Drop => None,
                Step::Gap => Some(self.resubscribe()),
            },
            ShellStreamItem::ThreadRemoved {
                sequence,
                thread_id,
                ..
            } => match self.cursor.accept(sequence) {
                Step::Apply => {
                    self.mark_live();
                    self.threads.retain(|item| item.thread_id != thread_id);
                    self.archived.retain(|item| item.thread_id != thread_id);
                    Some(Outcome::ShellThreadRemoved(thread_id))
                }
                Step::Drop => None,
                Step::Gap => Some(self.resubscribe()),
            },
        }
    }

    /// 缓存水合：整份装上，来源标成 [`Source::Cache`]（等 server 的流来纠正）。
    pub(crate) fn restore(&mut self, snapshot: ShellSnapshot) {
        self.install(snapshot, Source::Cache);
    }

    /// server 的流落实了内容：缓存转 live（内容相同也算，来源变了）。
    fn mark_live(&mut self) {
        self.source = Source::Live;
    }

    fn resubscribe(&self) -> Outcome {
        Outcome::Subscribe(Subscription::Shell {
            after_sequence: self.cursor.last(),
        })
    }

    /// 整份替换：快照 / 缓存水合共用一处，差别只在来源标记。
    fn install(&mut self, snapshot: ShellSnapshot, source: Source) {
        let ShellSnapshot {
            snapshot_sequence,
            projects,
            threads,
            archived_threads,
        } = snapshot;
        self.cursor.reset(snapshot_sequence);
        self.projects = projects;
        self.threads = threads;
        self.archived = archived_threads;
        self.source = source;
    }

    /// 同 id 覆盖（标题 / 归档状态会变），新的追加；归档状态决定它在哪张表。
    fn upsert_thread(&mut self, thread: ThreadShell) {
        let archived = thread.archived;
        let (target, other) = if archived {
            (&mut self.archived, &mut self.threads)
        } else {
            (&mut self.threads, &mut self.archived)
        };
        // 从另一张表里摘掉：改归档状态的线程不该同时出现在两边。
        other.retain(|item| item.thread_id != thread.thread_id);
        match target
            .iter_mut()
            .find(|item| item.thread_id == thread.thread_id)
        {
            Some(existing) => *existing = thread,
            None => target.push(thread),
        }
    }
}

/// 按 `archived` 分成活跃 / 归档两组，组内保持原顺序。
fn split_threads(threads: Vec<ThreadShell>) -> (Vec<ThreadShell>, Vec<ThreadShell>) {
    threads
        .into_iter()
        .partition(|thread| !thread.archived)
}
