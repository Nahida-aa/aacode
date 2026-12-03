//! 应用事件日志：一条日志、两个游标命名空间（对齐 t3code 的 `applicationEvents`）。
//!
//! - **shell**：全局单调序号，记项目、线程壳、agent 列表的增删改。
//! - **thread**：每线程单调序号，**序号由线程实体（`AcpThread::revision`）分配**，
//!   这里只负责按原样落库——条目与其它线程事件因此共享同一个计数，客户端看到的
//!   序号严格 +1，不会出现「后分配的序号先送到」。
//!
//! 只在进程内存里，且有意偏离 t3code 的落盘：我们的条目归 agent 所有，进程重启后
//! 游标必然对不上，客户端回快照、由 agent 重放历史即可，日志不必持久化。
//! 内存有界：每个 scope 保留固定条数 / 字节数，超出即裁剪并抬高 `pruned_through`，
//! 客户端拿被裁掉的游标续传会被拒（回快照），不会收到残缺的重放。

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use aacode_contracts::{ShellEvent, ThreadEvent};

/// 壳重放允许的最大序号缺口。超过就直接回快照：重放几百条壳事件不如一份快照。
pub const SHELL_RESUME_MAX_GAP: u64 = 1_000;
/// 壳重放允许的载荷上限（序列化字节数）。
pub const SHELL_REPLAY_PAYLOAD_BUDGET_BYTES: usize = 8 * 1024 * 1024;
/// 线程重放允许的事件条数上限。
pub const THREAD_RESUME_MAX_EVENTS: usize = 128;
/// 线程重放允许的载荷上限（序列化字节数）。
pub const THREAD_REPLAY_PAYLOAD_BUDGET_BYTES: usize = 2 * 1024 * 1024;

/// 每个 scope 保留的条数上限。
const RETAINED_EVENTS: usize = 2_048;
/// 每个 scope 保留的字节上限。
const RETAINED_BYTES: usize = 8 * 1024 * 1024;

/// 一段重放：`after` 之后的所有项 + 读的时候的头部序号与裁剪水位。
#[derive(Debug, Clone)]
pub struct Replay<T> {
    pub items: Vec<(u64, T)>,
    /// 读的时候该 scope 的最新序号。之后的实时事件序号都大于它。
    pub head: u64,
    /// 已被裁剪掉的最高序号：`after < pruned_through` 说明缺了内容。
    pub pruned_through: u64,
    /// `items` 的序列化字节数总和。
    pub bytes: usize,
}

impl<T> Default for Replay<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            head: 0,
            pruned_through: 0,
            bytes: 0,
        }
    }
}

/// 一个游标命名空间的日志。
struct Scope<T> {
    head: u64,
    pruned_through: u64,
    bytes: usize,
    items: VecDeque<Stored<T>>,
}

struct Stored<T> {
    sequence: u64,
    bytes: usize,
    event: T,
}

impl<T> Scope<T> {
    fn new() -> Self {
        Self {
            head: 0,
            pruned_through: 0,
            bytes: 0,
            items: VecDeque::new(),
        }
    }
}

impl<T: Clone> Scope<T> {
    fn push(&mut self, sequence: u64, event: T, bytes: usize) {
        self.head = self.head.max(sequence);
        self.bytes += bytes;
        self.items.push_back(Stored {
            sequence,
            bytes,
            event,
        });
        // 有界：条数或字节超上限就从最旧的开始丢，并抬高裁剪水位。
        while self.items.len() > RETAINED_EVENTS || self.bytes > RETAINED_BYTES {
            let Some(dropped) = self.items.pop_front() else {
                break;
            };
            self.bytes = self.bytes.saturating_sub(dropped.bytes);
            self.pruned_through = self.pruned_through.max(dropped.sequence);
        }
    }

    fn read_after(&self, after: u64) -> Replay<T> {
        let items: Vec<(u64, T)> = self
            .items
            .iter()
            .filter(|stored| stored.sequence > after)
            .map(|stored| (stored.sequence, stored.event.clone()))
            .collect();
        Replay {
            bytes: self
                .items
                .iter()
                .filter(|stored| stored.sequence > after)
                .map(|stored| stored.bytes)
                .sum(),
            items,
            head: self.head,
            pruned_through: self.pruned_through,
        }
    }
}

/// 应用事件日志。壳与线程各一条游标命名空间，写入都是「追加 + 有界裁剪」。
pub struct EventLog {
    shell: Mutex<Scope<ShellEvent>>,
    threads: Mutex<HashMap<String, Scope<ThreadEvent>>>,
}

impl Default for EventLog {
    fn default() -> Self {
        Self {
            shell: Mutex::new(Scope::new()),
            threads: Mutex::new(HashMap::new()),
        }
    }
}

fn serialized_bytes<T: serde::Serialize>(event: &T) -> usize {
    serde_json::to_string(event).map(|text| text.len()).unwrap_or(0)
}

impl EventLog {
    pub fn new() -> Self {
        Self {
            shell: Mutex::new(Scope::new()),
            threads: Mutex::new(HashMap::new()),
        }
    }

    /// 追加一条壳事件，序号自己分配（壳事件没有别的序号来源）。
    pub fn append_shell(&self, event: ShellEvent) -> u64 {
        let bytes = serialized_bytes(&event);
        let mut shell = self.shell.lock().expect("事件日志锁被污染");
        let sequence = shell.head + 1;
        shell.push(sequence, event, bytes);
        sequence
    }

    /// 追加一条线程事件。`sequence` **必须**由线程实体在锁内分配（与条目同源），
    /// 日志不重新编号，否则条目和其它事件会各走一套计数。
    pub fn append_thread(&self, thread_id: &str, sequence: u64, event: ThreadEvent) {
        let bytes = serialized_bytes(&event);
        let mut threads = self.threads.lock().expect("事件日志锁被污染");
        threads
            .entry(thread_id.to_owned())
            .or_insert_with(Scope::new)
            .push(sequence, event, bytes);
    }

    /// 线程实体重建（agent 重新连上）时序号从 1 重新开始，旧日志必须作废：
    /// 留着会让续传的客户端拿到比快照更"新"的旧序号。
    pub fn reset_thread(&self, thread_id: &str) {
        self.threads
            .lock()
            .expect("事件日志锁被污染")
            .remove(thread_id);
    }

    /// 线程被删除：连同日志一起丢掉，别让内存跟着历史线程一直长。
    pub fn forget_thread(&self, thread_id: &str) {
        self.reset_thread(thread_id);
    }

    pub fn latest_shell_sequence(&self) -> u64 {
        self.shell.lock().expect("事件日志锁被污染").head
    }

    pub fn latest_thread_sequence(&self, thread_id: &str) -> u64 {
        self.threads
            .lock()
            .expect("事件日志锁被污染")
            .get(thread_id)
            .map(|scope| scope.head)
            .unwrap_or(0)
    }

    pub fn shell_pruned_through(&self) -> u64 {
        self.shell.lock().expect("事件日志锁被污染").pruned_through
    }

    pub fn thread_pruned_through(&self, thread_id: &str) -> u64 {
        self.threads
            .lock()
            .expect("事件日志锁被污染")
            .get(thread_id)
            .map(|scope| scope.pruned_through)
            .unwrap_or(0)
    }

    pub fn read_shell_after(&self, after: u64) -> Replay<ShellEvent> {
        self.shell.lock().expect("事件日志锁被污染").read_after(after)
    }

    pub fn read_thread_after(&self, thread_id: &str, after: u64) -> Replay<ThreadEvent> {
        self.threads
            .lock()
            .expect("事件日志锁被污染")
            .get(thread_id)
            .map(|scope| scope.read_after(after))
            .unwrap_or_else(|| Replay {
                head: 0,
                ..Replay::default()
            })
    }
}

/// 壳游标能否续传：缺口、裁剪水位、载荷预算三者任一不满足就必须回快照。
pub fn can_resume_shell(replay: &Replay<ShellEvent>, after: u64) -> bool {
    if replay.head == after {
        return true;
    }
    if after > replay.head || replay.head - after > SHELL_RESUME_MAX_GAP {
        return false;
    }
    if after < replay.pruned_through {
        return false;
    }
    replay.bytes <= SHELL_REPLAY_PAYLOAD_BUDGET_BYTES
}

/// 线程游标能否续传：同壳，只是预算换成条数与更小的字节数。
pub fn can_resume_thread(replay: &Replay<ThreadEvent>, after: u64) -> bool {
    if replay.head == after {
        return true;
    }
    if after > replay.head || replay.items.len() > THREAD_RESUME_MAX_EVENTS {
        return false;
    }
    if after < replay.pruned_through {
        return false;
    }
    replay.bytes <= THREAD_REPLAY_PAYLOAD_BUDGET_BYTES
}

#[cfg(test)]
mod tests {
    use super::*;
    use aacode_contracts::{Project, ThreadEvent};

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

    fn project_event(id: &str) -> ShellEvent {
        ShellEvent::ProjectUpdated {
            project: project(id),
        }
    }

    fn entry_event(text: &str) -> ThreadEvent {
        ThreadEvent::Entries {
            entries: vec![acp_types::ThreadEntry::UserText(text.to_owned())],
        }
    }

    /// 壳序号自己分配、严格 +1；线程序号按调用方给的落库。
    #[test]
    fn sequences_are_per_scope() {
        let log = EventLog::new();
        assert_eq!(log.append_shell(project_event("p1")), 1);
        assert_eq!(log.append_shell(project_event("p2")), 2);
        log.append_thread("s1", 7, entry_event("a"));
        log.append_thread("s1", 8, entry_event("b"));
        log.append_thread("s2", 1, entry_event("c"));

        assert_eq!(log.latest_shell_sequence(), 2);
        assert_eq!(log.latest_thread_sequence("s1"), 8);
        assert_eq!(log.latest_thread_sequence("s2"), 1);
        assert_eq!(log.latest_thread_sequence("unknown"), 0);
    }

    /// 重放只给 `after` 之后的项，并带上头部与游标信息。
    #[test]
    fn replay_starts_after_cursor() {
        let log = EventLog::new();
        for index in 1..=5 {
            log.append_shell(project_event(&format!("p{index}")));
        }
        let replay = log.read_shell_after(2);
        assert_eq!(replay.head, 5);
        assert_eq!(
            replay.items.iter().map(|(sequence, _)| *sequence).collect::<Vec<_>>(),
            vec![3, 4, 5]
        );
        assert!(can_resume_shell(&replay, 2));
        assert!(replay.bytes > 0);
    }

    /// 游标超前（换了进程 / 日志被重置）不能续传。
    #[test]
    fn cursor_ahead_of_head_cannot_resume() {
        let log = EventLog::new();
        log.append_shell(project_event("p1"));
        let replay = log.read_shell_after(99);
        assert_eq!(replay.head, 1);
        assert!(!can_resume_shell(&replay, 99));
    }

    /// 超出保留上限即裁剪，被裁掉的游标续传被拒。
    #[test]
    fn trimming_raises_pruned_through() {
        let log = EventLog::new();
        for index in 1..=(RETAINED_EVENTS as u64 + 10) {
            log.append_shell(project_event(&format!("p{index}")));
        }
        assert_eq!(log.shell_pruned_through(), 10);
        // 从被裁掉的游标续传：缺口同时也超了上限，两种理由都该回快照。
        assert!(!can_resume_shell(&log.read_shell_after(0), 0));
        let replay = log.read_shell_after(10);
        assert_eq!(replay.pruned_through, 10);
        assert!(!can_resume_shell(&replay, 10), "缺口超过上限应回快照");
    }

    /// 三个拒绝条件各自独立成立。
    #[test]
    fn resume_rejects_pruned_gap_and_payload() {
        let log = EventLog::new();
        log.append_shell(project_event("p1"));
        let mut replay = log.read_shell_after(0);
        // 裁剪水位在游标之后：中间有内容被丢掉了。
        replay.pruned_through = 1;
        assert!(!can_resume_shell(&replay, 0));

        let mut replay = log.read_shell_after(0);
        replay.pruned_through = 0;
        replay.bytes = SHELL_REPLAY_PAYLOAD_BUDGET_BYTES + 1;
        assert!(!can_resume_shell(&replay, 0));
    }

    /// 线程重放超过条数预算就回快照；重置线程等于丢了这段日志。
    #[test]
    fn thread_replay_budget_and_reset() {
        let log = EventLog::new();
        for sequence in 1..=(THREAD_RESUME_MAX_EVENTS as u64 + 1) {
            log.append_thread("s1", sequence, entry_event("x"));
        }
        let replay = log.read_thread_after("s1", 0);
        assert!(!can_resume_thread(&replay, 0), "超过条数预算应回快照");

        let replay = log.read_thread_after("s1", 1);
        assert!(can_resume_thread(&replay, 1), "刚好在预算内可以续传");

        log.reset_thread("s1");
        assert_eq!(log.latest_thread_sequence("s1"), 0);
        assert_eq!(log.read_thread_after("s1", 0).head, 0);
    }

    /// 游标正好等于头部时不用重放（客户端已经追平）。
    #[test]
    fn cursor_at_head_is_resumable() {
        let log = EventLog::new();
        let sequence = log.append_shell(project_event("p1"));
        let replay = log.read_shell_after(sequence);
        assert!(replay.items.is_empty());
        assert!(can_resume_shell(&replay, sequence));
    }
}
