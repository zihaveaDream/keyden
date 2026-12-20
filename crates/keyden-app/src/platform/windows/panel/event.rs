//! 原生事件分发：支持回调或现有 async_channel，不阻塞 Win32 消息过程。
//!
//! 有界通道满时保留待发送队列，先按顺序补发旧队列再接收新事件；高频冗余
//! 事件（裁剪帧/指示线状态/计时器指令）可合并，关键移动与显隐事件优先保留，
//! 达到上限时通过 `EventQueueOverflow` 向 runtime 报错。通道关闭后丢弃队列，
//! 避免退出过程中继续排队。

use std::collections::VecDeque;
use std::rc::Rc;

use async_channel::{Sender, TrySendError};

use super::types::{PanelOutput, PanelTimer};

/// EventSink 待发送事件上限。
pub(crate) const EVENT_PENDING_LIMIT: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CoalesceKey {
    ApplyClip,
    IndicatorHover,
    IndicatorVisibility,
    Timer(PanelTimer),
}

fn coalesce_key(event: &PanelOutput) -> Option<CoalesceKey> {
    match event {
        PanelOutput::ApplyClip { .. } => Some(CoalesceKey::ApplyClip),
        PanelOutput::SetIndicatorHover { .. } => Some(CoalesceKey::IndicatorHover),
        PanelOutput::ShowIndicator { .. } | PanelOutput::HideIndicator { .. } => {
            Some(CoalesceKey::IndicatorVisibility)
        }
        PanelOutput::StartTimer { timer, .. } | PanelOutput::CancelTimer { timer } => {
            Some(CoalesceKey::Timer(*timer))
        }
        _ => None,
    }
}

pub(crate) struct EventSink {
    channel: Option<Sender<PanelOutput>>,
    callback: Option<Rc<dyn Fn(PanelOutput)>>,
    pending: VecDeque<PanelOutput>,
    overflow_pending: bool,
}

impl EventSink {
    pub(crate) fn new(channel: Option<Sender<PanelOutput>>) -> Self {
        Self {
            channel,
            callback: None,
            pending: VecDeque::new(),
            overflow_pending: false,
        }
    }

    pub(crate) fn set_channel(&mut self, channel: Option<Sender<PanelOutput>>) {
        // 旧通道已关闭时清空其遗留队列，恢复的新通道只接收后续新事件。
        if self.channel.as_ref().is_some_and(|old| old.is_closed()) {
            self.pending.clear();
            self.overflow_pending = false;
        }
        self.channel = channel;
        if self.channel.is_none() {
            self.pending.clear();
            self.overflow_pending = false;
        } else {
            self.flush();
        }
    }

    pub(crate) fn set_callback(&mut self, callback: Option<Rc<dyn Fn(PanelOutput)>>) {
        self.callback = callback;
    }

    pub(crate) fn callback(&self) -> Option<Rc<dyn Fn(PanelOutput)>> {
        self.callback.clone()
    }

    fn mark_overflow(&mut self) -> bool {
        self.overflow_pending = true;
        true
    }

    fn push_pending(&mut self, event: PanelOutput) -> bool {
        let key = coalesce_key(&event);
        if let Some(key) = key {
            if let Some(index) = self
                .pending
                .iter()
                .rposition(|pending| coalesce_key(pending) == Some(key))
            {
                // 同键冗余事件合并到最新位置，保持与其他关键事件的时间顺序。
                if index + 1 == self.pending.len() {
                    self.pending[index] = event;
                } else {
                    self.pending.remove(index);
                    self.pending.push_back(event);
                }
                return false;
            }
        }
        if self.pending.len() < EVENT_PENDING_LIMIT {
            self.pending.push_back(event);
            return false;
        }
        // 达到上限：先腾挪可合并的冗余项，关键事件不因空间不足被静默丢弃。
        if let Some(index) = self
            .pending
            .iter()
            .position(|pending| coalesce_key(pending).is_some())
        {
            self.pending.remove(index);
            self.pending.push_back(event);
            return self.mark_overflow();
        }
        if key.is_some() {
            // 全是关键事件：不为冗余事件挤掉关键事件，丢弃冗余并报错。
            return self.mark_overflow();
        }
        // 全是关键事件且达到硬上限：淘汰最旧关键事件，但显式向 runtime 报错。
        self.pending.pop_front();
        self.pending.push_back(event);
        self.mark_overflow()
    }

    /// 向通道发送或暂存；返回是否因达到待发送上限触发溢出报错。
    ///
    /// 不调用回调，便于宿主在借用之外调用回调防止重入冲突。
    pub(crate) fn enqueue_channel(&mut self, event: PanelOutput) -> bool {
        let Some(channel) = self.channel.clone() else {
            return false;
        };
        // 先补发旧队列，避免新事件在有界通道中插队。
        self.flush();
        if self.pending.is_empty() {
            match channel.try_send(event) {
                Ok(()) => {
                    self.flush();
                    return false;
                }
                Err(TrySendError::Full(event)) => {
                    return self.push_pending(event);
                }
                Err(TrySendError::Closed(_)) => {
                    self.pending.clear();
                    self.overflow_pending = false;
                    return false;
                }
            }
        }
        // 旧队列尚未排空，新事件只能排在旧事件之后。
        self.push_pending(event)
    }

    pub(crate) fn flush(&mut self) {
        loop {
            let Some(front) = self.pending.front().cloned() else {
                break;
            };
            let Some(channel) = self.channel.clone() else {
                self.pending.clear();
                self.overflow_pending = false;
                return;
            };
            match channel.try_send(front) {
                Ok(()) => {
                    self.pending.pop_front();
                }
                Err(TrySendError::Full(_)) => return,
                Err(TrySendError::Closed(_)) => {
                    self.pending.clear();
                    self.overflow_pending = false;
                    return;
                }
            }
        }
        if self.overflow_pending {
            let Some(channel) = self.channel.clone() else {
                self.overflow_pending = false;
                return;
            };
            let marker = PanelOutput::EventQueueOverflow {
                limit: EVENT_PENDING_LIMIT,
            };
            match channel.try_send(marker) {
                Ok(()) => {
                    self.overflow_pending = false;
                }
                Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Closed(_)) => {
                    self.overflow_pending = false;
                }
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn pending_len(&self) -> usize {
        self.pending.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::windows::panel::types::Visibility;

    fn sample_visibility(visibility: Visibility) -> PanelOutput {
        PanelOutput::VisibilityChanged {
            visibility,
            settled: visibility,
        }
    }

    fn critical(label: usize) -> PanelOutput {
        PanelOutput::UserMoveFinished {
            outer: crate::platform::windows::placement::Rect {
                left: label as i32,
                top: 0,
                right: label as i32 + 100,
                bottom: 100,
            },
            monitor: None,
        }
    }

    #[test]
    fn 容量一时消费旧事件后发新事件保持顺序() {
        let (tx, rx) = async_channel::bounded::<PanelOutput>(1);
        let mut sink = EventSink::new(Some(tx));
        let first = sample_visibility(Visibility::Hidden);
        let second = sample_visibility(Visibility::Indicator);
        let third = sample_visibility(Visibility::Expanded);
        assert!(!sink.enqueue_channel(first.clone()));
        assert!(!sink.enqueue_channel(second.clone()));
        assert_eq!(sink.pending_len(), 1);
        assert_eq!(rx.try_recv(), Ok(first));
        // 消费 A 后发 C：旧队列 B 必须先于 C。
        assert!(!sink.enqueue_channel(third.clone()));
        assert_eq!(rx.try_recv(), Ok(second));
        // 当前无新发送，flush 补发待发送的 C。
        sink.flush();
        assert_eq!(rx.try_recv(), Ok(third));
        assert_eq!(sink.pending_len(), 0);
    }

    #[test]
    fn 有界通道拥塞时冗余事件合并且关键事件保序() {
        let (tx, rx) = async_channel::bounded::<PanelOutput>(1);
        let mut sink = EventSink::new(Some(tx));
        let first = sample_visibility(Visibility::Hidden);
        let key_move = critical(1);
        assert!(!sink.enqueue_channel(first.clone()));
        assert!(!sink.enqueue_channel(key_move.clone()));
        let clip_a = PanelOutput::ApplyClip {
            rect: Some(crate::platform::windows::placement::Rect {
                left: 0,
                top: 0,
                right: 10,
                bottom: 10,
            }),
        };
        let clip_b = PanelOutput::ApplyClip {
            rect: Some(crate::platform::windows::placement::Rect {
                left: 0,
                top: 0,
                right: 20,
                bottom: 20,
            }),
        };
        assert!(!sink.enqueue_channel(clip_a));
        assert!(!sink.enqueue_channel(clip_b.clone()));
        assert_eq!(sink.pending_len(), 2);
        assert_eq!(rx.try_recv(), Ok(first));
        sink.flush();
        assert_eq!(rx.try_recv(), Ok(key_move));
        sink.flush();
        assert_eq!(rx.try_recv(), Ok(clip_b));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn 待发送队列达到上限时保留关键事件并显式报溢出() {
        let (tx, rx) = async_channel::bounded::<PanelOutput>(1);
        let mut sink = EventSink::new(Some(tx));
        let filler = sample_visibility(Visibility::Hidden);
        assert!(!sink.enqueue_channel(filler.clone()));
        let mut overflowed = false;
        for index in 0..(EVENT_PENDING_LIMIT + 5) {
            overflowed |= sink.enqueue_channel(critical(index));
        }
        assert!(overflowed);
        assert!(sink.pending_len() <= EVENT_PENDING_LIMIT);
        assert_eq!(sink.pending_len(), EVENT_PENDING_LIMIT);
        // 排空后按序收到保留下来的最后 EVENT_PENDING_LIMIT 条关键事件与溢出错误。
        assert_eq!(rx.try_recv(), Ok(filler));
        let mut received = Vec::new();
        while received.len() < EVENT_PENDING_LIMIT {
            sink.flush();
            match rx.try_recv() {
                Ok(event) => received.push(event),
                Err(_) => {
                    // 通道容量 1：读取后队列已前移，再 flush 即可继续。
                    continue;
                }
            }
        }
        assert_eq!(received.first(), Some(&critical(5)));
        assert_eq!(received.last(), Some(&critical(EVENT_PENDING_LIMIT + 4)));
        sink.flush();
        assert_eq!(
            rx.try_recv(),
            Ok(PanelOutput::EventQueueOverflow {
                limit: EVENT_PENDING_LIMIT
            })
        );
        assert_eq!(sink.pending_len(), 0);
    }

    #[test]
    fn 通道关闭后丢弃事件不增长且回调仍可接收并可在恢复后发送() {
        let (tx, rx) = async_channel::bounded::<PanelOutput>(1);
        drop(rx);
        let mut sink = EventSink::new(Some(tx));
        let received = Rc::new(std::cell::RefCell::new(Vec::new()));
        let captured = received.clone();
        sink.set_callback(Some(Rc::new(move |event| {
            captured.borrow_mut().push(event);
        })));
        let event = sample_visibility(Visibility::Expanded);
        assert!(!sink.enqueue_channel(event.clone()));
        // 宿主负责在借用之外调用回调；直接调用 sink 的 callback 验证互不干扰。
        if let Some(callback) = sink.callback() {
            callback(event.clone());
        }
        assert_eq!(sink.pending_len(), 0);
        assert_eq!(*received.borrow(), vec![event.clone()]);
        // 替换回有活通道后恢复发送。
        let (tx2, rx2) = async_channel::bounded::<PanelOutput>(4);
        sink.set_channel(Some(tx2));
        let next = sample_visibility(Visibility::Hidden);
        assert!(!sink.enqueue_channel(next.clone()));
        assert_eq!(rx2.try_recv(), Ok(next));
    }

    #[test]
    fn 已拥塞队列在通道关闭时清空不泄漏溢出状态() {
        let (tx, rx) = async_channel::bounded::<PanelOutput>(1);
        let mut sink = EventSink::new(Some(tx));
        assert!(!sink.enqueue_channel(sample_visibility(Visibility::Hidden)));
        assert!(!sink.enqueue_channel(sample_visibility(Visibility::Expanded)));
        assert_eq!(sink.pending_len(), 1);
        drop(rx);
        sink.flush();
        assert_eq!(sink.pending_len(), 0);
        let (tx2, rx2) = async_channel::bounded::<PanelOutput>(2);
        sink.set_channel(Some(tx2));
        let next = critical(9);
        assert!(!sink.enqueue_channel(next.clone()));
        assert_eq!(rx2.try_recv(), Ok(next));
        assert_eq!(sink.pending_len(), 0);
    }

    #[test]
    fn 关闭的旧通道遗留队列不会转投恢复的新通道() {
        let (tx, rx) = async_channel::bounded::<PanelOutput>(1);
        let mut sink = EventSink::new(Some(tx));
        assert!(!sink.enqueue_channel(sample_visibility(Visibility::Hidden)));
        assert!(!sink.enqueue_channel(sample_visibility(Visibility::Expanded)));
        assert_eq!(sink.pending_len(), 1);
        drop(rx);
        let (tx2, rx2) = async_channel::bounded::<PanelOutput>(2);
        sink.set_channel(Some(tx2));
        assert_eq!(sink.pending_len(), 0);
        // 旧事件被丢弃，恢复通道只收到后续新事件。
        let next = critical(11);
        assert!(!sink.enqueue_channel(next.clone()));
        assert_eq!(rx2.try_recv(), Ok(next));
        assert!(rx2.try_recv().is_err());
    }
}
