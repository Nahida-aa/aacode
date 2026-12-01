//! 序号推进：壳流与线程流各自一条游标，规则完全一样。
//!
//! v4 的顺序保证是「快照 → 重放 → 实时」，同一条流上的序号连续（`last + 1`）：
//!
//! - 重复项：同一线程被订阅两次、或重放与实时重叠，`sequence <= last`，丢弃即可；
//! - 缺口：带游标重订阅让 server 补齐，补齐之前的非连续项一律丢掉，免得越序应用。
//!
//! 这套判断原先在三个客户端各写了一遍（桌面端还把两条流写成了两份函数），
//! 收在这里之后，客户端只关心「拿到 [`Step::Gap`] 要重订阅」这一件事。

/// 一条流项与本地游标的关系。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// 序号连续（或还没有快照作起点）：可以应用。
    Apply,
    /// 重复，或重放期间的越序项：丢弃。
    Drop,
    /// 缺口：带上 [`Cursor::last`] 重订阅，等 server 重放。
    Gap,
}

/// 一条流的游标。`last = None` 表示还没有快照作起点。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cursor {
    last: Option<u64>,
    /// 已因缺口重订阅：重放到达前的非连续项都丢掉。
    awaiting_replay: bool,
}

impl Cursor {
    /// 以快照序号为起点（收到快照时用）。
    pub fn at(sequence: u64) -> Self {
        Self {
            last: Some(sequence),
            awaiting_replay: false,
        }
    }

    /// 已经应用到哪一号；订阅时作为 `after_sequence`。
    pub fn last(&self) -> Option<u64> {
        self.last
    }

    /// 推进到下一项。返回 [`Step::Gap`] 时游标不动，调用方应带 `last` 重订阅。
    pub fn accept(&mut self, sequence: u64) -> Step {
        match self.last {
            Some(last) if sequence <= last => Step::Drop,
            Some(last) if sequence == last + 1 => {
                self.last = Some(sequence);
                self.awaiting_replay = false;
                Step::Apply
            }
            Some(_) if self.awaiting_replay => Step::Drop,
            Some(_) => {
                self.awaiting_replay = true;
                Step::Gap
            }
            // 还没有快照：server 保证订阅先发快照，这里的项直接接受。
            None => {
                self.last = Some(sequence);
                Step::Apply
            }
        }
    }

    /// 收到快照：游标对齐到快照序号（快照自己就是那一号的完整内容）。
    pub fn reset(&mut self, sequence: u64) {
        *self = Self::at(sequence);
    }

    /// 收到 `snapshot-required`：游标作废，下次订阅不带游标。
    pub fn invalidate(&mut self) {
        *self = Self::default();
    }
}
