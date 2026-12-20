//! 同步队列纯状态机：单在途、2 秒防抖与配置代次隔离。
//! 不访问界面、线程、网络、凭据或存储，时间由调用方传入。

use std::time::{Duration, Instant};

const DEBOUNCE: Duration = Duration::from_secs(2);
const RETRY_SECONDS: [u64; 3] = [5, 15, 45];
const ERR_AUTO: &str = "auto";
const ERR_BUSY: &str = "busy";
const ERR_CLOSED: &str = "closed";
const ERR_UNBOUND: &str = "unbound";

/// 同步操作类型
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    AutoPush,
    Push,
    ForcePush,
    Pull,
    Validate,
    Check,
}

/// 已启动任务的票据
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub id: u64,
    pub epoch: u64,
    pub revision: u64,
    pub operation: Operation,
}

/// 任务完成判定
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    Accept,
    Ignore,
    Reconfirm,
}

#[derive(Copy, Clone, Debug)]
struct Pending {
    revision: u64,
    due: Instant,
}

/// 单在途同步队列
pub struct SyncQueue {
    auto: bool,
    bound: bool,
    closed: bool,
    epoch: u64,
    next_id: u64,
    highest_revision: Option<u64>,
    pending: Option<Pending>,
    active: Option<Ticket>,
    retry_count: usize,
}

impl Default for SyncQueue {
    fn default() -> Self {
        Self {
            auto: false,
            bound: false,
            closed: false,
            epoch: 0,
            next_id: 0,
            highest_revision: None,
            pending: None,
            active: None,
            retry_count: 0,
        }
    }
}

impl SyncQueue {
    /// 配置变化（含凭据或代理）时调用：递增代次、清除待推，在途任务保持占位但结果过期
    pub fn configure(&mut self, auto: bool, bound: bool) {
        self.auto = auto;
        self.bound = bound;
        self.retry_count = 0;
        self.pending = None;
        match self.epoch.checked_add(1) {
            Some(next) => self.epoch = next,
            // 代次溢出后不再接收新任务，避免旧票据与新代次重合
            None => self.closed = true,
        }
    }

    /// 本地保存成功后提交修订号；仅自动同步启用、已绑定且未停机时排期
    pub fn saved(&mut self, revision: u64, now: Instant) {
        if self.closed || !self.auto || !self.bound {
            return;
        }
        if let Some(highest) = self.highest_revision {
            if revision <= highest {
                return;
            }
        }
        self.highest_revision = Some(revision);
        self.retry_count = 0;
        self.pending = Some(Pending {
            revision,
            due: now + DEBOUNCE,
        });
    }

    /// 未占用且有待推时给出饱和剩余时间
    pub fn delay(&self, now: Instant) -> Option<Duration> {
        if self.closed || self.active.is_some() {
            return None;
        }
        self.pending
            .as_ref()
            .map(|pending| pending.due.saturating_duration_since(now))
    }

    /// 到期启动普通自动推送
    pub fn take_due(&mut self, now: Instant) -> Option<Ticket> {
        if self.closed || self.active.is_some() || !self.auto || !self.bound {
            return None;
        }
        let pending = self.pending?;
        if now < pending.due {
            return None;
        }
        let id = match self.alloc_id() {
            Some(id) => id,
            None => {
                self.closed = true;
                self.pending = None;
                return None;
            }
        };
        let ticket = Ticket {
            id,
            epoch: self.epoch,
            revision: pending.revision,
            operation: Operation::AutoPush,
        };
        self.pending = None;
        self.active = Some(ticket);
        Some(ticket)
    }

    /// 手动启动操作；错误不自动重试
    pub fn start(&mut self, operation: Operation, revision: u64) -> Result<Ticket, &'static str> {
        if operation == Operation::AutoPush {
            return Err(ERR_AUTO);
        }
        if self.closed {
            return Err(ERR_CLOSED);
        }
        if self.active.is_some() {
            return Err(ERR_BUSY);
        }
        if matches!(operation, Operation::Pull | Operation::Check) && !self.bound {
            return Err(ERR_UNBOUND);
        }
        let id = match self.alloc_id() {
            Some(id) => id,
            None => {
                self.closed = true;
                self.pending = None;
                return Err(ERR_CLOSED);
            }
        };
        let ticket = Ticket {
            id,
            epoch: self.epoch,
            revision,
            operation,
        };
        // 显式推送移除不高于本次修订号的待推
        if matches!(operation, Operation::Push | Operation::ForcePush) {
            if let Some(pending) = self.pending {
                if pending.revision <= revision {
                    self.pending = None;
                }
            }
            self.highest_revision = Some(
                self.highest_revision
                    .map_or(revision, |highest| highest.max(revision)),
            );
        }
        self.active = Some(ticket);
        Ok(ticket)
    }

    /// 结束任务：非当前票据忽略且不释放占位；当前票据释放占位并给出判定
    pub fn finish(&mut self, ticket: Ticket, current_revision: u64) -> Decision {
        if self.active != Some(ticket) {
            return Decision::Ignore;
        }
        self.active = None;
        if self.closed || ticket.epoch != self.epoch {
            return Decision::Ignore;
        }
        if ticket.operation == Operation::Pull && current_revision != ticket.revision {
            return Decision::Reconfirm;
        }
        Decision::Accept
    }

    /// 仅在当前自动推送结束且结果已接受后调用。旧结果不得挤掉后续本地编辑。
    pub(super) fn retry_auto(&mut self, ticket: Ticket, now: Instant) -> bool {
        if self.closed
            || !self.auto
            || !self.bound
            || self.epoch != ticket.epoch
            || ticket.operation != Operation::AutoPush
            || self.active.is_some()
            || self.pending.is_some()
            || self.highest_revision != Some(ticket.revision)
        {
            return false;
        }
        let Some(&seconds) = RETRY_SECONDS.get(self.retry_count) else {
            return false;
        };
        self.retry_count += 1;
        self.pending = Some(Pending {
            revision: ticket.revision,
            due: now + Duration::from_secs(seconds),
        });
        true
    }

    /// 仅在拉取成功落盘后调用：取消旧待推并记录最高修订
    pub fn pulled(&mut self, revision: u64) {
        self.retry_count = 0;
        self.pending = None;
        self.highest_revision = Some(
            self.highest_revision
                .map_or(revision, |highest| highest.max(revision)),
        );
    }

    /// 是否有在途任务
    pub fn busy(&self) -> bool {
        self.active.is_some()
    }

    /// 停机：拒绝新操作、废弃待推，旧结果由关闭标记隔离
    pub fn shutdown(&mut self) {
        self.closed = true;
        self.pending = None;
    }

    /// 分配递增票据 ID，溢出时返回 None，绝不复用旧 ID
    fn alloc_id(&mut self) -> Option<u64> {
        let next = self.next_id.checked_add(1)?;
        self.next_id = next;
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debounce_boundary_1999_2000() {
        let mut q = SyncQueue::default();
        q.configure(true, true);
        let base = Instant::now();
        q.saved(1, base);
        assert_eq!(q.delay(base), Some(Duration::from_secs(2)));
        let before = base + Duration::from_millis(1999);
        assert_eq!(q.delay(before), Some(Duration::from_millis(1)));
        assert_eq!(q.take_due(before), None);
        assert!(!q.busy());
        let due = base + Duration::from_millis(2000);
        assert_eq!(q.delay(due), Some(Duration::ZERO));
        let ticket = q.take_due(due).expect("到期应启动");
        assert_eq!(ticket.id, 1);
        assert_eq!(ticket.epoch, 1);
        assert_eq!(ticket.revision, 1);
        assert_eq!(ticket.operation, Operation::AutoPush);
        assert!(q.busy());
        assert_eq!(q.delay(due), None);
        assert_eq!(q.take_due(due + Duration::from_secs(1)), None);
    }

    #[test]
    fn retry_budget_is_bounded_and_never_replaces_a_newer_snapshot() {
        let mut q = SyncQueue::default();
        q.configure(true, true);
        let mut t = Instant::now();
        q.saved(1, t);
        t += DEBOUNCE;
        for delay in RETRY_SECONDS {
            let ticket = q.take_due(t).unwrap();
            assert_eq!(q.finish(ticket, 1), Decision::Accept);
            assert!(q.retry_auto(ticket, t));
            assert_eq!(q.delay(t), Some(Duration::from_secs(delay)));
            t += Duration::from_secs(delay);
        }
        let last = q.take_due(t).unwrap();
        q.finish(last, 1);
        assert!(!q.retry_auto(last, t));
        assert_eq!(q.delay(t), None);
        q.saved(2, t);
        let next = q.take_due(t + DEBOUNCE).unwrap();
        q.saved(3, t + DEBOUNCE);
        q.finish(next, 3);
        assert!(!q.retry_auto(next, t + DEBOUNCE));
        let latest = q.take_due(t + DEBOUNCE * 2).unwrap();
        assert_eq!(latest.revision, 3);
        q.finish(latest, 3);
        assert!(q.retry_auto(latest, t));
        q.configure(false, true);
        assert_eq!(q.delay(t), None);
        assert!(!q.retry_auto(latest, t));
    }

    #[test]
    fn debounce_reset_keeps_latest() {
        let mut q = SyncQueue::default();
        q.configure(true, true);
        let base = Instant::now();
        q.saved(1, base);
        q.saved(3, base + Duration::from_secs(1));
        let early = base + Duration::from_millis(1500);
        assert_eq!(q.delay(early), Some(Duration::from_millis(1500)));
        let now = base + Duration::from_millis(2500);
        assert_eq!(q.delay(now), Some(Duration::from_millis(500)));
        q.saved(3, base + Duration::from_millis(2600));
        assert_eq!(q.delay(now), Some(Duration::from_millis(500)));
        assert_eq!(
            q.delay(base + Duration::from_millis(2600)),
            Some(Duration::from_millis(400))
        );
        q.saved(2, base + Duration::from_millis(2700));
        assert_eq!(q.delay(now), Some(Duration::from_millis(500)));
        assert_eq!(
            q.delay(base + Duration::from_millis(2700)),
            Some(Duration::from_millis(300))
        );
        assert_eq!(q.take_due(base + Duration::from_millis(2999)), None);
        let ticket = q.take_due(base + Duration::from_secs(3)).expect("应到期");
        assert_eq!(ticket.revision, 3);
        assert_eq!(ticket.operation, Operation::AutoPush);
        assert_eq!(q.delay(base + Duration::from_secs(4)), None);
    }

    #[test]
    fn saved_while_busy_then_after_finish() {
        let mut q = SyncQueue::default();
        q.configure(true, true);
        let base = Instant::now();
        let push = q.start(Operation::Push, 1).unwrap();
        q.saved(2, base);
        assert_eq!(q.delay(base), None);
        assert_eq!(q.take_due(base + Duration::from_secs(5)), None);
        assert_eq!(q.finish(push, 1), Decision::Accept);
        assert_eq!(q.delay(base + Duration::from_secs(5)), Some(Duration::ZERO));
        let ticket = q.take_due(base + Duration::from_secs(5)).unwrap();
        assert_eq!(ticket.revision, 2);
        assert_eq!(ticket.operation, Operation::AutoPush);
        assert_eq!(q.finish(ticket, 2), Decision::Accept);
    }

    #[test]
    fn manual_start_rules_and_conflict() {
        let mut q = SyncQueue::default();
        assert_eq!(q.start(Operation::AutoPush, 1), Err("auto"));
        assert_eq!(q.start(Operation::Pull, 1), Err("unbound"));
        assert_eq!(q.start(Operation::Check, 1), Err("unbound"));
        let push = q.start(Operation::Push, 1).unwrap();
        assert_eq!(push.operation, Operation::Push);
        assert_eq!(q.start(Operation::ForcePush, 2), Err("busy"));
        assert_eq!(q.start(Operation::Pull, 2), Err("busy"));
        assert_eq!(q.finish(push, 1), Decision::Accept);
        let force = q.start(Operation::ForcePush, 2).unwrap();
        assert_eq!(force.operation, Operation::ForcePush);
        assert_eq!(q.finish(force, 3), Decision::Accept);
        let validate = q.start(Operation::Validate, 3).unwrap();
        assert_eq!(q.finish(validate, 3), Decision::Accept);
        q.configure(true, true);
        let check = q.start(Operation::Check, 3).unwrap();
        assert_eq!(q.finish(check, 3), Decision::Accept);
        let pull = q.start(Operation::Pull, 3).unwrap();
        assert_eq!(q.finish(pull, 3), Decision::Accept);
    }

    #[test]
    fn explicit_push_clears_only_not_newer_pending() {
        let mut q = SyncQueue::default();
        q.configure(true, true);
        let base = Instant::now();
        q.saved(2, base);
        let push = q.start(Operation::Push, 2).unwrap();
        assert_eq!(q.delay(base), None);
        assert_eq!(q.finish(push, 2), Decision::Accept);
        assert_eq!(q.delay(base), None);

        let base2 = base + Duration::from_secs(10);
        q.saved(3, base2);
        let push = q.start(Operation::Push, 2).unwrap();
        assert_eq!(q.finish(push, 2), Decision::Accept);
        assert_eq!(q.delay(base2), Some(Duration::from_secs(2)));
        let ticket = q.take_due(base2 + Duration::from_secs(2)).unwrap();
        assert_eq!(ticket.revision, 3);
        assert_eq!(q.finish(ticket, 3), Decision::Accept);

        let base3 = base2 + Duration::from_secs(10);
        q.saved(5, base3);
        let force = q.start(Operation::ForcePush, 6).unwrap();
        assert_eq!(q.delay(base3), None);
        assert_eq!(q.finish(force, 6), Decision::Accept);
        assert_eq!(q.delay(base3), None);
        q.saved(4, base3 + Duration::from_secs(1));
        assert_eq!(q.delay(base3 + Duration::from_secs(1)), None);
    }

    #[test]
    fn configure_bumps_epoch_and_keeps_active_slot() {
        let mut q = SyncQueue::default();
        q.configure(true, true);
        let base = Instant::now();
        q.saved(1, base);
        let pull = q.start(Operation::Pull, 1).unwrap();
        assert_eq!(pull.epoch, 1);
        q.configure(true, false);
        assert!(q.busy());
        assert_eq!(q.delay(base), None);
        assert_eq!(q.start(Operation::Push, 2), Err("busy"));
        assert_eq!(q.finish(pull, 1), Decision::Ignore);
        assert!(!q.busy());
        assert_eq!(q.start(Operation::Pull, 2), Err("unbound"));
        q.saved(2, base);
        assert_eq!(q.delay(base), None);
        q.configure(true, true);
        let new_push = q.start(Operation::Push, 2).unwrap();
        assert_eq!(new_push.epoch, 3);
        assert_eq!(q.finish(pull, 1), Decision::Ignore);
        assert!(q.busy());
        assert_eq!(q.finish(new_push, 2), Decision::Accept);
        assert!(!q.busy());
    }

    #[test]
    fn pull_stale_and_pulled_cancel() {
        let mut q = SyncQueue::default();
        q.configure(true, true);
        let base = Instant::now();
        q.saved(1, base);
        let pull = q.start(Operation::Pull, 1).unwrap();
        q.saved(2, base + Duration::from_millis(500));
        assert_eq!(q.finish(pull, 2), Decision::Reconfirm);
        assert!(!q.busy());
        assert_eq!(
            q.delay(base + Duration::from_millis(500)),
            Some(Duration::from_secs(2))
        );

        let pull2 = q.start(Operation::Pull, 2).unwrap();
        assert_eq!(q.finish(pull2, 2), Decision::Accept);
        q.pulled(3);
        assert_eq!(q.delay(base), None);
        assert_eq!(q.take_due(base + Duration::from_secs(10)), None);
        q.saved(2, base + Duration::from_secs(11));
        assert_eq!(q.delay(base + Duration::from_secs(11)), None);
        q.saved(3, base + Duration::from_secs(11));
        assert_eq!(q.delay(base + Duration::from_secs(11)), None);
        q.saved(4, base + Duration::from_secs(12));
        assert_eq!(
            q.delay(base + Duration::from_secs(12)),
            Some(Duration::from_secs(2))
        );
    }

    #[test]
    fn auto_disabled_blocks_scheduling_but_not_manual() {
        let mut q = SyncQueue::default();
        q.configure(true, true);
        let base = Instant::now();
        q.saved(1, base);
        q.configure(false, true);
        assert_eq!(q.delay(base), None);
        q.saved(2, base);
        assert_eq!(q.delay(base), None);
        assert_eq!(q.take_due(base + Duration::from_secs(3)), None);
        q.configure(false, true);
        q.saved(3, base);
        assert_eq!(q.delay(base), None);
        let push = q.start(Operation::Push, 3).unwrap();
        assert_eq!(q.finish(push, 3), Decision::Accept);
        q.configure(true, true);
        q.saved(4, base);
        assert_eq!(q.delay(base), Some(Duration::from_secs(2)));
    }

    #[test]
    fn unknown_result_not_retried() {
        let mut q = SyncQueue::default();
        q.configure(true, true);
        let base = Instant::now();
        let force = q.start(Operation::ForcePush, 5).unwrap();
        assert_eq!(q.finish(force, 5), Decision::Accept);
        assert!(!q.busy());
        assert_eq!(q.delay(base), None);
        assert_eq!(q.take_due(base + Duration::from_secs(10)), None);
        assert_eq!(q.delay(base + Duration::from_secs(10)), None);
    }

    #[test]
    fn shutdown_rejects_discards_pending_and_old_results() {
        let mut q = SyncQueue::default();
        q.configure(true, true);
        let base = Instant::now();
        q.saved(1, base);
        let pull = q.start(Operation::Pull, 1).unwrap();
        q.shutdown();
        assert!(q.busy());
        assert_eq!(q.delay(base), None);
        assert_eq!(q.start(Operation::Push, 2), Err("closed"));
        assert_eq!(q.take_due(base + Duration::from_secs(3)), None);
        assert_eq!(q.finish(pull, 1), Decision::Ignore);
        assert!(!q.busy());
        assert_eq!(q.start(Operation::ForcePush, 2), Err("closed"));
        q.saved(2, base + Duration::from_secs(4));
        assert_eq!(q.delay(base + Duration::from_secs(4)), None);
    }

    #[test]
    fn non_current_ticket_cannot_release_active() {
        let mut q = SyncQueue::default();
        let active = q.start(Operation::Push, 1).unwrap();
        let fake = Ticket {
            id: active.id + 1,
            epoch: active.epoch,
            revision: active.revision,
            operation: active.operation,
        };
        assert_eq!(q.finish(fake, 1), Decision::Ignore);
        assert!(q.busy());
        assert_eq!(q.finish(active, 1), Decision::Accept);
        assert!(!q.busy());
    }

    #[test]
    fn counter_overflow_cannot_reuse_tickets() {
        let mut q = SyncQueue::default();
        q.configure(true, true);
        q.epoch = u64::MAX;
        let ticket = q.start(Operation::Push, 1).unwrap();
        assert_eq!(ticket.epoch, u64::MAX);
        q.configure(true, true);
        assert_eq!(q.finish(ticket, 1), Decision::Ignore);
        assert_eq!(q.start(Operation::Push, 2), Err("closed"));

        let mut q = SyncQueue::default();
        q.configure(true, true);
        q.next_id = u64::MAX;
        assert_eq!(q.start(Operation::Push, 1), Err("closed"));
        assert!(!q.busy());
    }
}
