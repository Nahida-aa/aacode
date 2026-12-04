//! 同步状态指示器的防闪烁状态机（对齐 t3code `delayedStatus.ts` 400/400）。
//!
//! 状态须持续 400ms 才显示；显示后至少保持 400ms。快速切换线程时短暂出现的
//! Loading 不会闪一下就消失。纯状态机，不依赖 iced，便于单测。

use std::time::{Duration, Instant};

use acp_ui::SyncPhase;

/// 显示延迟：状态持续这么久才显示。
pub const SHOW_DELAY: Duration = Duration::from_millis(400);
/// 最小展示：显示后至少保持这么久。
pub const MIN_VISIBLE: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelayedIndicator {
    /// 上一次从真相源派生的原始值（用于检测变化）。
    pub last_raw: Option<SyncPhase>,
    /// 等待显示的候选：(开始时间, 值, epoch)。
    pub pending: Option<(Instant, Option<SyncPhase>, u64)>,
    /// 当前展示：(显示时间, 值, epoch)。
    pub visible: Option<(Instant, SyncPhase, u64)>,
    /// 递增 epoch：旧计时器带旧 epoch，回来时发现不匹配就丢弃。
    pub epoch: u64,
}

impl Default for DelayedIndicator {
    fn default() -> Self {
        Self {
            last_raw: None,
            pending: None,
            visible: None,
            epoch: 0,
        }
    }
}

impl DelayedIndicator {
    /// 真相源派生值变化：记录候选并启动 400ms 计时；返回 (epoch, 要显示的候选)。
    /// 值没变则不做任何事。
    pub fn on_raw_change(&mut self, raw: Option<SyncPhase>, now: Instant) -> Option<(u64, Option<SyncPhase>)> {
        if raw == self.last_raw {
            return None;
        }
        self.last_raw = raw;
        self.epoch = self.epoch.wrapping_add(1);
        let epoch = self.epoch;
        self.pending = Some((now, raw, epoch));
        Some((epoch, raw))
    }

    /// 400ms 到点：把 pending 兑现为 visible（None = 不显示，但要结束 pending）。
    pub fn on_show_timer(&mut self, epoch: u64, now: Instant) {
        let Some((_started, value, pending_epoch)) = self.pending else {
            return;
        };
        if pending_epoch != epoch {
            return; // 旧计时器
        }
        self.pending = None;
        match value {
            Some(phase) => self.visible = Some((now, phase, epoch)),
            None => self.visible = None,
        }
    }

    /// 最小展示期到点：隐藏 visible（仅当 epoch 匹配，且没有新的 pending）。
    pub fn on_hide_timer(&mut self, epoch: u64) {
        if let Some((_shown, _phase, visible_epoch)) = self.visible
            && visible_epoch == epoch
            && self.pending.is_none()
        {
            self.visible = None;
        }
    }

    /// 当前应展示的值（供 view 读取）。
    pub fn displayed(&self) -> Option<SyncPhase> {
        self.visible.map(|(_, phase, _)| phase)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_lived_state_never_shows() {
        let mut ind = DelayedIndicator::default();
        let t0 = Instant::now();
        let Some((epoch, _)) = ind.on_raw_change(Some(SyncPhase::Loading), t0) else {
            panic!("应启动计时");
        };
        // 200ms 后状态就变了：旧 pending 被新 epoch 取代，不会显示。
        ind.on_raw_change(None, t0 + Duration::from_millis(200));
        ind.on_show_timer(epoch, t0 + SHOW_DELAY);
        assert_eq!(ind.displayed(), None, "短暂状态不应显示");
    }

    #[test]
    fn state_shown_after_delay_and_held_minimum() {
        let mut ind = DelayedIndicator::default();
        let t0 = Instant::now();
        let Some((epoch, _)) = ind.on_raw_change(Some(SyncPhase::Loading), t0) else {
            panic!("应启动计时");
        };
        ind.on_show_timer(epoch, t0 + SHOW_DELAY);
        assert_eq!(ind.displayed(), Some(SyncPhase::Loading));

        // 真相源已经 Live，但最小展示期未满：仍然显示。
        ind.on_raw_change(None, t0 + SHOW_DELAY + Duration::from_millis(100));
        ind.on_hide_timer(epoch);
        assert_eq!(ind.displayed(), Some(SyncPhase::Loading), "最小展示期内不隐藏");
    }

    #[test]
    fn state_hides_after_minimum_visible() {
        let mut ind = DelayedIndicator::default();
        let t0 = Instant::now();
        let Some((show_epoch, _)) = ind.on_raw_change(Some(SyncPhase::Loading), t0) else {
            panic!("应启动计时");
        };
        ind.on_show_timer(show_epoch, t0 + SHOW_DELAY);
        let hide_epoch = show_epoch;
        // 状态变 None → 新 pending（None），400ms 后兑现清空 visible。
        let Some((epoch, _)) = ind.on_raw_change(None, t0 + SHOW_DELAY + MIN_VISIBLE) else {
            panic!("应启动计时");
        };
        assert_eq!(epoch, hide_epoch.wrapping_add(1));
        ind.on_show_timer(epoch, t0 + SHOW_DELAY + MIN_VISIBLE + SHOW_DELAY);
        assert_eq!(ind.displayed(), None);
    }
}
