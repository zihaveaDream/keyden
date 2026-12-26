//! 面板原生交互状态机：纯逻辑、可注入时间、无 Win32 调用。
//!
//! 状态机不计算吸附阈值、不换算归一化位置、不写盘；它接收停靠边与目标物理
//! 外框，输出原生窗口/指示线指令与供 runtime 消费的事件。

use std::collections::BTreeSet;

use super::geometry::{self, reveal_clip};
use super::types::{
    DockEdge, DockTarget, HideCause, IndicatorLayout, InteractionProtection, MonitorId, PanelInput,
    PanelOutput, PanelTimer, ShowActivation, ShowSource, Visibility,
};
use crate::platform::windows::placement::Rect;

/// 指示线悬停展开延迟（毫秒）。
pub const HOVER_DELAY_MS: u64 = 150;
/// 离开展开面板后自动收起延迟（毫秒）。
pub const LEAVE_DELAY_MS: u64 = 300;
/// 贴边悬停展开时长；主动唤起直接展示完整内容。
pub const TRANSITION_MS: u64 = 120;
const COLLAPSE_MS: u64 = 80;
/// 过渡动画帧间隔上限（毫秒）。
pub const ANIMATION_FRAME_MS: u64 = 16;
/// 指示线待机时前台全屏复查间隔（毫秒）；完全隐藏或展开时停止。
pub const FULLSCREEN_GUARD_MS: u64 = 750;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransitionDirection {
    Reveal,
    Collapse,
}

#[derive(Clone, Copy, Debug)]
struct Transition {
    generation: u64,
    direction: TransitionDirection,
    edge: DockEdge,
    outer: Rect,
    monitor_bounds: Rect,
    from_progress: f32,
    to_progress: f32,
    start_ms: u64,
    duration_ms: u64,
    target_visibility: Visibility,
    collapse_cause: Option<HideCause>,
}

impl Transition {
    fn progress_at(&self, now_ms: u64) -> f32 {
        if self.duration_ms == 0 {
            return self.to_progress;
        }
        let elapsed = now_ms.saturating_sub(self.start_ms) as f32;
        let ratio = (elapsed / self.duration_ms as f32).clamp(0.0, 1.0);
        // 展开快速响应后减速，收起在两端平滑过渡。反向操作从当前可见比例续接。
        let eased = match self.direction {
            TransitionDirection::Reveal => ratio * (2.0 - ratio),
            TransitionDirection::Collapse => ratio * ratio * (3.0 - 2.0 * ratio),
        };
        self.from_progress + (self.to_progress - self.from_progress) * eased
    }

    fn clip_at_progress(&self, progress: f32) -> Rect {
        reveal_clip(self.edge, self.outer, self.monitor_bounds, progress)
    }

    fn remaining_ms(&self, now_ms: u64) -> u64 {
        let elapsed = now_ms.saturating_sub(self.start_ms);
        self.duration_ms.saturating_sub(elapsed)
    }
}

fn transition_duration(from_progress: f32, to_progress: f32) -> u64 {
    let distance = (to_progress - from_progress).abs().clamp(0.0, 1.0);
    let duration = if to_progress < from_progress {
        COLLAPSE_MS
    } else {
        TRANSITION_MS
    };
    ((duration as f32 * distance).round() as u64).max(1)
}

/// 可测试的面板显隐/停靠/置顶/全屏状态机。
#[derive(Clone, Debug)]
pub struct PanelStateMachine {
    target_visibility: Visibility,
    animating: Option<Transition>,
    pin: bool,
    dock: Option<DockTarget>,
    current_outer: Option<Rect>,
    protection: InteractionProtection,
    reduced_motion: bool,
    fullscreen: BTreeSet<MonitorId>,
    indicator_thickness_logical: u32,
    indicator_shown: bool,
    indicator_current: Option<IndicatorLayout>,
    indicator_hovered: bool,
    pointer_inside_trigger: bool,
    panel_pointer_inside: bool,
    focus_lost: bool,
    suppress_reveal_until_leave: bool,
    manual_collapse_pinned: bool,
    timers: [Option<u64>; 4],
    timer_deadlines: [Option<u64>; 4],
    next_generation: u64,
    now_ms: u64,
}

impl Default for PanelStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl PanelStateMachine {
    pub fn new() -> Self {
        Self {
            target_visibility: Visibility::Hidden,
            animating: None,
            pin: false,
            dock: None,
            current_outer: None,
            protection: InteractionProtection::default(),
            reduced_motion: false,
            fullscreen: BTreeSet::new(),
            indicator_thickness_logical:
                crate::platform::windows::placement::INDICATOR_LOGICAL_PIXELS,
            indicator_shown: false,
            indicator_current: None,
            indicator_hovered: false,
            pointer_inside_trigger: false,
            panel_pointer_inside: false,
            focus_lost: false,
            suppress_reveal_until_leave: false,
            manual_collapse_pinned: false,
            timers: [None; 4],
            timer_deadlines: [None; 4],
            next_generation: 1,
            now_ms: 0,
        }
    }

    fn next_generation(&mut self) -> u64 {
        let generation = self.next_generation;
        self.next_generation = self.next_generation.wrapping_add(1).max(1);
        generation
    }

    /// 对外可见性：动画进行中返回 `Transitioning`。
    pub fn visibility(&self) -> Visibility {
        if self.animating.is_some() {
            Visibility::Transitioning
        } else {
            self.target_visibility
        }
    }

    /// 动画完成后的目标可见性。
    pub fn settled_visibility(&self) -> Visibility {
        self.target_visibility
    }

    pub fn is_animating(&self) -> bool {
        self.animating.is_some()
    }

    pub fn is_pinned(&self) -> bool {
        self.pin
    }

    pub fn dock(&self) -> Option<&DockTarget> {
        self.dock.as_ref()
    }

    pub fn current_outer(&self) -> Option<Rect> {
        self.current_outer
    }

    pub fn indicator_visible(&self) -> bool {
        self.indicator_shown
    }

    pub fn indicator_layout(&self) -> Option<&IndicatorLayout> {
        self.indicator_current.as_ref()
    }

    /// 状态机认为指针当前是否位于展开面板内（由原生跟踪与锚点同步维护）。
    pub fn panel_pointer_inside(&self) -> bool {
        self.panel_pointer_inside
    }

    pub fn protection(&self) -> InteractionProtection {
        self.protection
    }

    pub fn reduced_motion(&self) -> bool {
        self.reduced_motion
    }

    pub fn fullscreen_suppressed(&self) -> bool {
        self.dock
            .as_ref()
            .is_some_and(|dock| self.fullscreen.contains(&dock.monitor.id))
    }

    /// 指示线待机时是否需要复查前台全屏（完全隐藏或展开时不复查）。
    pub fn guard_active(&self) -> bool {
        self.dock.is_some() && self.target_visibility == Visibility::Indicator
    }

    pub fn active_timer(&self, timer: PanelTimer) -> Option<u64> {
        self.timers[timer.index()]
    }

    fn schedule_timer(&mut self, timer: PanelTimer, delay_ms: u64, outs: &mut Vec<PanelOutput>) {
        let idx = timer.index();
        if self.timers[idx].is_some() {
            outs.push(PanelOutput::CancelTimer { timer });
        }
        let generation = self.next_generation();
        let delay = delay_ms.max(1);
        self.timers[idx] = Some(generation);
        self.timer_deadlines[idx] = Some(self.now_ms.saturating_add(delay));
        outs.push(PanelOutput::StartTimer {
            timer,
            delay_ms: delay,
            generation,
        });
    }

    fn cancel_timer(&mut self, timer: PanelTimer, outs: &mut Vec<PanelOutput>) {
        let idx = timer.index();
        self.timer_deadlines[idx] = None;
        if self.timers[idx].take().is_some() {
            outs.push(PanelOutput::CancelTimer { timer });
        }
    }

    fn set_hovered(&mut self, hovered: bool, outs: &mut Vec<PanelOutput>) {
        if self.indicator_hovered != hovered {
            self.indicator_hovered = hovered;
            if self.indicator_shown {
                outs.push(PanelOutput::SetIndicatorHover { hovered });
            }
        }
    }

    fn update_indicator(&mut self, outs: &mut Vec<PanelOutput>) {
        let desired_layout = if self.target_visibility == Visibility::Indicator
            && self.animating.is_none()
            && self.dock.is_some()
            && !self.fullscreen_suppressed()
        {
            let dock = self.dock.as_ref().expect("indicator requires dock target");
            geometry::indicator_layout(
                dock.edge,
                dock.outer,
                &dock.monitor,
                self.indicator_thickness_logical,
            )
        } else {
            None
        };
        let desired_shown = desired_layout.is_some();
        if self.indicator_shown != desired_shown {
            self.indicator_shown = desired_shown;
            self.indicator_current = desired_layout.clone();
            if let Some(layout) = desired_layout {
                outs.push(PanelOutput::ShowIndicator {
                    layout,
                    hovered: self.indicator_hovered,
                    generation: self.next_generation(),
                });
            } else {
                self.indicator_hovered = false;
                outs.push(PanelOutput::HideIndicator {
                    generation: self.next_generation(),
                });
            }
        } else if desired_shown {
            if self.indicator_current != desired_layout {
                self.indicator_current = desired_layout.clone();
                if let Some(layout) = desired_layout {
                    outs.push(PanelOutput::ShowIndicator {
                        layout,
                        hovered: self.indicator_hovered,
                        generation: self.next_generation(),
                    });
                }
            }
        } else {
            self.indicator_hovered = false;
        }
    }

    fn update_guard_timer(&mut self, outs: &mut Vec<PanelOutput>) {
        let needed = self.guard_active();
        if needed {
            if self.timers[PanelTimer::FullscreenGuard.index()].is_none() {
                self.schedule_timer(PanelTimer::FullscreenGuard, FULLSCREEN_GUARD_MS, outs);
            }
        } else {
            self.cancel_timer(PanelTimer::FullscreenGuard, outs);
        }
    }

    fn emit_visibility(&self, outs: &mut Vec<PanelOutput>) {
        outs.push(PanelOutput::VisibilityChanged {
            visibility: self.visibility(),
            settled: self.target_visibility,
        });
    }

    fn hover_reveal_allowed(&self) -> bool {
        !self.suppress_reveal_until_leave
            && !self.manual_collapse_pinned
            && !self.fullscreen_suppressed()
            && self.dock.is_some()
    }

    fn start_hover_timer_if_allowed(&mut self, outs: &mut Vec<PanelOutput>) {
        if self.target_visibility != Visibility::Indicator
            || self.animating.is_some()
            || !self.indicator_shown
            || !self.hover_reveal_allowed()
            || self.timers[PanelTimer::HoverReveal.index()].is_some()
        {
            return;
        }
        self.schedule_timer(PanelTimer::HoverReveal, HOVER_DELAY_MS, outs);
    }

    fn start_leave_timer_if_needed(&mut self, outs: &mut Vec<PanelOutput>) {
        if self.target_visibility != Visibility::Expanded
            || self.pin
            || self.protection.is_protected()
            || self.dock.is_none()
            || self.panel_pointer_inside
            || self.timers[PanelTimer::LeaveCollapse.index()].is_some()
        {
            return;
        }
        if self
            .animating
            .as_ref()
            .is_some_and(|tr| tr.direction == TransitionDirection::Collapse)
        {
            return;
        }
        self.schedule_timer(PanelTimer::LeaveCollapse, LEAVE_DELAY_MS, outs);
    }

    fn start_reveal(
        &mut self,
        now_ms: u64,
        activation: ShowActivation,
        source: ShowSource,
        outs: &mut Vec<PanelOutput>,
    ) {
        let already_visible =
            self.target_visibility == Visibility::Expanded || self.animating.is_some();
        self.suppress_reveal_until_leave = false;
        self.manual_collapse_pinned = false;
        self.focus_lost = false;
        self.pointer_inside_trigger = false;
        // 显示/展开为新的可见周期：主窗指针基准清零，由原生锚点重新同步。
        self.panel_pointer_inside = false;
        self.cancel_timer(PanelTimer::HoverReveal, outs);
        self.cancel_timer(PanelTimer::LeaveCollapse, outs);
        self.set_hovered(false, outs);

        let dock = self.dock.clone();
        let outer = dock.as_ref().map(|d| d.outer).or(self.current_outer);
        self.target_visibility = Visibility::Expanded;

        // 取消旧动画；若正在收起则从当前进度反向接续。
        let from_progress = if let Some(tr) = self.animating.take() {
            self.cancel_timer(PanelTimer::Animation, outs);
            Some(tr.progress_at(now_ms).clamp(0.0, 1.0))
        } else {
            None
        };

        let mut animation_started = false;
        if let (Some(edge), Some(monitor), Some(target_outer)) = (
            dock.as_ref().map(|d| d.edge),
            dock.as_ref().map(|d| d.monitor.clone()),
            outer,
        ) {
            // 原生 expand_from_edge 也走 ExplicitShow，但使用非激活显示。
            let immediate =
                source == ShowSource::Explicit && activation == ShowActivation::Activate;
            if !self.reduced_motion && !immediate {
                let from_p = from_progress.unwrap_or(0.0);
                if from_p < 1.0 {
                    let clip = reveal_clip(edge, target_outer, monitor.bounds, from_p);
                    outs.push(PanelOutput::ApplyClip { rect: Some(clip) });
                    animation_started = true;
                }
            }
        }
        if !animation_started {
            outs.push(PanelOutput::ApplyClip { rect: None });
        }

        outs.push(PanelOutput::RequestShow {
            activation,
            outer,
            source,
            already_visible,
            generation: self.next_generation(),
        });

        if animation_started {
            if let (Some(edge), Some(monitor), Some(target_outer)) = (
                dock.as_ref().map(|d| d.edge),
                dock.as_ref().map(|d| d.monitor.clone()),
                outer,
            ) {
                let from_p = from_progress.unwrap_or(0.0).clamp(0.0, 1.0);
                let duration = transition_duration(from_p, 1.0);
                let generation = self.next_generation();
                let transition = Transition {
                    generation,
                    direction: TransitionDirection::Reveal,
                    edge,
                    outer: target_outer,
                    monitor_bounds: monitor.bounds,
                    from_progress: from_p,
                    to_progress: 1.0,
                    start_ms: now_ms,
                    duration_ms: duration,
                    target_visibility: Visibility::Expanded,
                    collapse_cause: None,
                };
                let delay = ANIMATION_FRAME_MS.min(duration).max(1);
                self.timers[PanelTimer::Animation.index()] = Some(generation);
                self.timer_deadlines[PanelTimer::Animation.index()] =
                    Some(now_ms.saturating_add(delay));
                self.animating = Some(transition);
                outs.push(PanelOutput::StartTimer {
                    timer: PanelTimer::Animation,
                    delay_ms: delay,
                    generation,
                });
            }
        }

        if !animation_started {
            // 减少动态效果或无裁剪过渡时展开即时完成：若指针基准为外部，
            // 在完成点布防一次 300ms 移离计时；随后原生同步进入会立即取消。
            self.start_leave_timer_if_needed(outs);
        }
        self.update_indicator(outs);
        self.update_guard_timer(outs);
        self.emit_visibility(outs);
    }

    /// 指针返回、图钉和交互保护共用反向过渡，主动隐藏保持原有目标。
    fn interrupt_auto_collapse(&mut self, now_ms: u64, outs: &mut Vec<PanelOutput>) {
        if self.animating.as_ref().is_some_and(|tr| {
            tr.direction == TransitionDirection::Collapse
                && tr.collapse_cause == Some(HideCause::Auto)
        }) {
            self.start_reveal(
                now_ms,
                ShowActivation::NoActivate,
                ShowSource::PointerReturn,
                outs,
            );
        }
    }

    fn start_collapse(
        &mut self,
        now_ms: u64,
        target: Visibility,
        cause: HideCause,
        pointer_inside_trigger: bool,
        outs: &mut Vec<PanelOutput>,
    ) {
        let target = if self.dock.is_some() && target == Visibility::Indicator {
            Visibility::Indicator
        } else {
            Visibility::Hidden
        };
        let was_hidden = self.target_visibility == Visibility::Hidden && self.animating.is_none();
        let already_indicator =
            self.target_visibility == Visibility::Indicator && self.animating.is_none();

        self.cancel_timer(PanelTimer::HoverReveal, outs);
        self.cancel_timer(PanelTimer::LeaveCollapse, outs);
        self.set_hovered(false, outs);
        // 收起期间主窗即将隐藏：清除旧指针基准，避免再次显示时沿用过期状态。
        self.panel_pointer_inside = false;

        if cause == HideCause::Explicit {
            self.suppress_reveal_until_leave =
                pointer_inside_trigger && target == Visibility::Indicator;
            self.manual_collapse_pinned = self.pin && target == Visibility::Indicator;
            self.pointer_inside_trigger = pointer_inside_trigger;
        } else {
            self.suppress_reveal_until_leave = false;
            self.manual_collapse_pinned = false;
            self.pointer_inside_trigger = false;
        }

        if was_hidden {
            // 完全隐藏状态下不因主动收起而露出指示线。
            return;
        }
        if already_indicator && target == Visibility::Indicator {
            // 已处于边缘指示：只更新防回弹锁存并取消悬停计时。
            self.update_indicator(outs);
            return;
        }

        let previous_anim = self.animating.take();
        if let Some(tr) = previous_anim {
            self.cancel_timer(PanelTimer::Animation, outs);
            if tr.direction == TransitionDirection::Collapse
                && cause == HideCause::Explicit
                && self.target_visibility == target
            {
                // 已经在向上次目标收起，只刷新锁存与计时，从当前进度继续。
                let from_p = tr.progress_at(now_ms).clamp(0.0, 1.0);
                if from_p > 0.0 {
                    let duration = transition_duration(from_p, 0.0);
                    let generation = self.next_generation();
                    let mut updated = tr;
                    updated.generation = generation;
                    updated.from_progress = from_p;
                    updated.to_progress = 0.0;
                    updated.start_ms = now_ms;
                    updated.duration_ms = duration;
                    updated.target_visibility = target;
                    updated.collapse_cause = Some(cause);
                    let clip = updated.clip_at_progress(from_p);
                    let delay = ANIMATION_FRAME_MS.min(duration).max(1);
                    self.timers[PanelTimer::Animation.index()] = Some(generation);
                    self.timer_deadlines[PanelTimer::Animation.index()] =
                        Some(now_ms.saturating_add(delay));
                    self.animating = Some(updated);
                    outs.push(PanelOutput::ApplyClip { rect: Some(clip) });
                    outs.push(PanelOutput::StartTimer {
                        timer: PanelTimer::Animation,
                        delay_ms: delay,
                        generation,
                    });
                    self.update_indicator(outs);
                    self.update_guard_timer(outs);
                    self.emit_visibility(outs);
                    return;
                }
            }
        }
        let from_progress = previous_anim
            .map(|tr| tr.progress_at(now_ms).clamp(0.0, 1.0))
            .unwrap_or(1.0);
        self.target_visibility = target;

        let dock = self.dock.clone();
        let can_animate = dock.is_some()
            && !self.reduced_motion
            && matches!(target, Visibility::Indicator | Visibility::Hidden)
            && from_progress > 0.0;
        if can_animate {
            if let Some(dock) = dock {
                let edge = dock.edge;
                let outer = dock.outer;
                let monitor_bounds = dock.monitor.bounds;
                let duration = transition_duration(from_progress, 0.0);
                let generation = self.next_generation();
                let transition = Transition {
                    generation,
                    direction: TransitionDirection::Collapse,
                    edge,
                    outer,
                    monitor_bounds,
                    from_progress,
                    to_progress: 0.0,
                    start_ms: now_ms,
                    duration_ms: duration,
                    target_visibility: target,
                    collapse_cause: Some(cause),
                };
                let clip = transition.clip_at_progress(from_progress);
                let delay = ANIMATION_FRAME_MS.min(duration).max(1);
                self.timers[PanelTimer::Animation.index()] = Some(generation);
                self.timer_deadlines[PanelTimer::Animation.index()] =
                    Some(now_ms.saturating_add(delay));
                self.animating = Some(transition);
                outs.push(PanelOutput::ApplyClip { rect: Some(clip) });
                outs.push(PanelOutput::StartTimer {
                    timer: PanelTimer::Animation,
                    delay_ms: delay,
                    generation,
                });
                self.update_indicator(outs);
                self.update_guard_timer(outs);
                self.emit_visibility(outs);
                return;
            }
        }

        // 无动画立即切换。
        outs.push(PanelOutput::ApplyClip { rect: None });
        outs.push(PanelOutput::RequestHide {
            target,
            edge: dock.as_ref().map(|d| d.edge),
            generation: self.next_generation(),
        });
        self.update_indicator(outs);
        self.update_guard_timer(outs);
        self.emit_visibility(outs);
    }

    fn complete_transition(&mut self, now_ms: u64, outs: &mut Vec<PanelOutput>) {
        let Some(tr) = self.animating.take() else {
            return;
        };
        let _ = now_ms;
        self.cancel_timer(PanelTimer::Animation, outs);
        match tr.direction {
            TransitionDirection::Reveal => {
                self.target_visibility = Visibility::Expanded;
                outs.push(PanelOutput::ApplyClip { rect: None });
                outs.push(PanelOutput::TransitionFinished {
                    visibility: Visibility::Expanded,
                });
                self.update_indicator(outs);
                self.update_guard_timer(outs);
                // 展开完成作为锚点：指针在最终面板外、未置顶且无保护时布防一次
                // 300ms 收起；若已在计时则不重置同一截止时间。
                self.start_leave_timer_if_needed(outs);
                self.emit_visibility(outs);
            }
            TransitionDirection::Collapse => {
                self.target_visibility = tr.target_visibility;
                outs.push(PanelOutput::ApplyClip { rect: None });
                outs.push(PanelOutput::RequestHide {
                    target: tr.target_visibility,
                    edge: Some(tr.edge),
                    generation: self.next_generation(),
                });
                self.update_indicator(outs);
                self.update_guard_timer(outs);
                outs.push(PanelOutput::TransitionFinished {
                    visibility: tr.target_visibility,
                });
                self.emit_visibility(outs);
            }
        }
    }

    fn transition_tick(&mut self, now_ms: u64, generation: u64, outs: &mut Vec<PanelOutput>) {
        let Some(tr) = self.animating.as_ref() else {
            return;
        };
        if tr.generation != generation {
            return;
        }
        // 定时器每次到期后由状态机重新布防。
        if self.timers[PanelTimer::Animation.index()] == Some(generation) {
            self.timers[PanelTimer::Animation.index()] = None;
            self.timer_deadlines[PanelTimer::Animation.index()] = None;
        }
        let progress = tr.progress_at(now_ms);
        let finished = if tr.to_progress >= tr.from_progress {
            progress >= tr.to_progress - f32::EPSILON
        } else {
            progress <= tr.to_progress + f32::EPSILON
        };
        if finished || now_ms.saturating_sub(tr.start_ms) >= tr.duration_ms {
            self.complete_transition(now_ms, outs);
            return;
        }
        let clip = tr.clip_at_progress(progress);
        let delay = ANIMATION_FRAME_MS
            .min(tr.remaining_ms(now_ms).max(1))
            .max(1);
        outs.push(PanelOutput::ApplyClip { rect: Some(clip) });
        self.timers[PanelTimer::Animation.index()] = Some(generation);
        self.timer_deadlines[PanelTimer::Animation.index()] = Some(now_ms.saturating_add(delay));
        outs.push(PanelOutput::StartTimer {
            timer: PanelTimer::Animation,
            delay_ms: delay,
            generation,
        });
    }

    fn restart_transition_for_current_dock(&mut self, now_ms: u64, outs: &mut Vec<PanelOutput>) {
        let Some(tr) = self.animating.take() else {
            return;
        };
        self.cancel_timer(PanelTimer::Animation, outs);
        let Some(dock) = self.dock.clone() else {
            match tr.direction {
                TransitionDirection::Reveal => {
                    self.target_visibility = Visibility::Expanded;
                    outs.push(PanelOutput::ApplyClip { rect: None });
                    outs.push(PanelOutput::TransitionFinished {
                        visibility: Visibility::Expanded,
                    });
                    outs.push(PanelOutput::VisibilityChanged {
                        visibility: Visibility::Expanded,
                        settled: Visibility::Expanded,
                    });
                }
                TransitionDirection::Collapse => {
                    self.target_visibility = Visibility::Hidden;
                    outs.push(PanelOutput::ApplyClip { rect: None });
                    outs.push(PanelOutput::RequestHide {
                        target: Visibility::Hidden,
                        edge: None,
                        generation: self.next_generation(),
                    });
                    outs.push(PanelOutput::TransitionFinished {
                        visibility: Visibility::Hidden,
                    });
                    outs.push(PanelOutput::VisibilityChanged {
                        visibility: Visibility::Hidden,
                        settled: Visibility::Hidden,
                    });
                }
            }
            return;
        };
        let from_p = tr.progress_at(now_ms).clamp(0.0, 1.0);
        let (to_p, direction, target_visibility) = match tr.direction {
            TransitionDirection::Reveal => (1.0, TransitionDirection::Reveal, Visibility::Expanded),
            TransitionDirection::Collapse => {
                let target = if tr.target_visibility == Visibility::Indicator {
                    Visibility::Indicator
                } else {
                    Visibility::Hidden
                };
                self.target_visibility = target;
                (0.0, TransitionDirection::Collapse, target)
            }
        };
        if (to_p - from_p).abs() <= f32::EPSILON {
            self.animating = Some(tr);
            self.complete_transition(now_ms, outs);
            return;
        }
        let duration = transition_duration(from_p, to_p);
        let generation = self.next_generation();
        let transition = Transition {
            generation,
            direction,
            edge: dock.edge,
            outer: dock.outer,
            monitor_bounds: dock.monitor.bounds,
            from_progress: from_p,
            to_progress: to_p,
            start_ms: now_ms,
            duration_ms: duration,
            target_visibility,
            collapse_cause: tr.collapse_cause,
        };
        let clip = transition.clip_at_progress(from_p);
        let delay = ANIMATION_FRAME_MS.min(duration).max(1);
        self.timers[PanelTimer::Animation.index()] = Some(generation);
        self.timer_deadlines[PanelTimer::Animation.index()] = Some(now_ms.saturating_add(delay));
        self.animating = Some(transition);
        outs.push(PanelOutput::ApplyClip { rect: Some(clip) });
        outs.push(PanelOutput::StartTimer {
            timer: PanelTimer::Animation,
            delay_ms: delay,
            generation,
        });
    }

    /// 处理一次输入，返回按顺序执行的原生指令与运行时事件。
    pub fn input(&mut self, now_ms: u64, input: PanelInput) -> Vec<PanelOutput> {
        self.now_ms = now_ms;
        let mut outs = Vec::new();
        match input {
            PanelInput::ExplicitShow { activated } => {
                let activation = if activated {
                    ShowActivation::Activate
                } else {
                    ShowActivation::NoActivate
                };
                self.start_reveal(now_ms, activation, ShowSource::Explicit, &mut outs);
            }
            PanelInput::ExplicitHide {
                pointer_inside_trigger,
            } => {
                let target = if self.dock.is_some() {
                    Visibility::Indicator
                } else {
                    Visibility::Hidden
                };
                self.start_collapse(
                    now_ms,
                    target,
                    HideCause::Explicit,
                    pointer_inside_trigger,
                    &mut outs,
                );
            }
            PanelInput::ToggleRequested {
                pointer_inside_trigger,
            } => {
                let visible = self.target_visibility == Visibility::Expanded;
                if visible {
                    let target = if self.dock.is_some() {
                        Visibility::Indicator
                    } else {
                        Visibility::Hidden
                    };
                    self.start_collapse(
                        now_ms,
                        target,
                        HideCause::Explicit,
                        pointer_inside_trigger,
                        &mut outs,
                    );
                } else {
                    self.start_reveal(
                        now_ms,
                        ShowActivation::Activate,
                        ShowSource::Explicit,
                        &mut outs,
                    );
                }
            }
            PanelInput::HardHide | PanelInput::Shutdown => {
                self.cancel_timer(PanelTimer::HoverReveal, &mut outs);
                self.cancel_timer(PanelTimer::LeaveCollapse, &mut outs);
                self.cancel_timer(PanelTimer::Animation, &mut outs);
                self.cancel_timer(PanelTimer::FullscreenGuard, &mut outs);
                self.animating = None;
                self.target_visibility = Visibility::Hidden;
                self.pointer_inside_trigger = false;
                self.panel_pointer_inside = false;
                self.suppress_reveal_until_leave = false;
                self.manual_collapse_pinned = false;
                self.set_hovered(false, &mut outs);
                outs.push(PanelOutput::ApplyClip { rect: None });
                outs.push(PanelOutput::RequestHide {
                    target: Visibility::Hidden,
                    edge: self.dock.as_ref().map(|d| d.edge),
                    generation: self.next_generation(),
                });
                self.update_indicator(&mut outs);
                self.emit_visibility(&mut outs);
            }
            PanelInput::PointerEnter => {
                self.pointer_inside_trigger = true;
                if self.target_visibility == Visibility::Indicator
                    && self.indicator_shown
                    && !self.fullscreen_suppressed()
                {
                    self.set_hovered(true, &mut outs);
                    if !self.suppress_reveal_until_leave && !self.manual_collapse_pinned {
                        self.start_hover_timer_if_allowed(&mut outs);
                    }
                }
            }
            PanelInput::PointerLeave => {
                self.pointer_inside_trigger = false;
                self.cancel_timer(PanelTimer::HoverReveal, &mut outs);
                self.set_hovered(false, &mut outs);
                if self.suppress_reveal_until_leave {
                    self.suppress_reveal_until_leave = false;
                }
            }
            PanelInput::PanelPointerEnter => {
                self.panel_pointer_inside = true;
                self.cancel_timer(PanelTimer::LeaveCollapse, &mut outs);
                self.interrupt_auto_collapse(now_ms, &mut outs);
            }
            PanelInput::PanelPointerLeave => {
                self.panel_pointer_inside = false;
                self.start_leave_timer_if_needed(&mut outs);
            }
            PanelInput::FocusLost => {
                self.focus_lost = true;
                if self.target_visibility != Visibility::Expanded
                    || self.pin
                    || self.protection.is_protected()
                {
                    return outs;
                }
                if self.dock.is_some() {
                    if !self.panel_pointer_inside {
                        self.start_leave_timer_if_needed(&mut outs);
                    }
                } else {
                    self.start_collapse(
                        now_ms,
                        Visibility::Hidden,
                        HideCause::Auto,
                        false,
                        &mut outs,
                    );
                }
            }
            PanelInput::PanelFocusGained => {
                self.focus_lost = false;
            }
            PanelInput::TimerFired { timer, generation } => {
                let idx = timer.index();
                if self.timers[idx] != Some(generation) {
                    return outs;
                }
                if timer != PanelTimer::Animation {
                    if let Some(deadline) = self.timer_deadlines[idx] {
                        if now_ms < deadline {
                            // 早到回调不改变状态，按剩余时间续排同一世代。
                            outs.push(PanelOutput::StartTimer {
                                timer,
                                delay_ms: (deadline - now_ms).max(1),
                                generation,
                            });
                            return outs;
                        }
                    }
                }
                self.timers[idx] = None;
                self.timer_deadlines[idx] = None;
                match timer {
                    PanelTimer::HoverReveal => {
                        if self.target_visibility == Visibility::Indicator
                            && self.pointer_inside_trigger
                            && self.indicator_shown
                            && self.hover_reveal_allowed()
                        {
                            self.start_reveal(
                                now_ms,
                                ShowActivation::NoActivate,
                                ShowSource::EdgeHover,
                                &mut outs,
                            );
                        }
                    }
                    PanelTimer::LeaveCollapse => {
                        if self.target_visibility == Visibility::Expanded
                            && !self.pin
                            && !self.protection.is_protected()
                            && !self.panel_pointer_inside
                            && self.dock.is_some()
                        {
                            self.start_collapse(
                                now_ms,
                                Visibility::Indicator,
                                HideCause::Auto,
                                false,
                                &mut outs,
                            );
                        }
                    }
                    PanelTimer::Animation => {
                        self.transition_tick(now_ms, generation, &mut outs);
                    }
                    PanelTimer::FullscreenGuard => {
                        if self.guard_active() {
                            self.schedule_timer(
                                PanelTimer::FullscreenGuard,
                                FULLSCREEN_GUARD_MS,
                                &mut outs,
                            );
                            let probe_generation = self.next_generation();
                            outs.push(PanelOutput::RequestFullscreenProbe {
                                generation: probe_generation,
                            });
                        }
                    }
                }
            }
            PanelInput::TransitionTick { generation } => {
                self.transition_tick(now_ms, generation, &mut outs);
            }
            PanelInput::SetPinned { pinned } => {
                let old = self.pin;
                if old == pinned {
                    return outs;
                }
                self.pin = pinned;
                self.cancel_timer(PanelTimer::LeaveCollapse, &mut outs);
                self.cancel_timer(PanelTimer::HoverReveal, &mut outs);
                self.pointer_inside_trigger = false;
                self.set_hovered(false, &mut outs);
                if !pinned {
                    self.manual_collapse_pinned = false;
                }
                outs.push(PanelOutput::PinChanged { pinned });
                if pinned {
                    self.interrupt_auto_collapse(now_ms, &mut outs);
                } else if self.target_visibility == Visibility::Expanded && self.animating.is_none()
                {
                    if self.dock.is_some() {
                        self.start_leave_timer_if_needed(&mut outs);
                    } else if self.focus_lost && !self.protection.is_protected() {
                        self.start_collapse(
                            now_ms,
                            Visibility::Hidden,
                            HideCause::Auto,
                            false,
                            &mut outs,
                        );
                    }
                }
                self.update_indicator(&mut outs);
            }
            PanelInput::SetProtection(protection) => {
                let was = self.protection.is_protected();
                let now = protection.is_protected();
                self.protection = protection;
                if now && !was {
                    self.cancel_timer(PanelTimer::LeaveCollapse, &mut outs);
                    self.interrupt_auto_collapse(now_ms, &mut outs);
                } else if !now && was {
                    if self.target_visibility == Visibility::Expanded && self.animating.is_none() {
                        if self.dock.is_some() {
                            if !self.pin && !self.panel_pointer_inside {
                                self.start_leave_timer_if_needed(&mut outs);
                            }
                        } else if self.focus_lost && !self.pin {
                            self.start_collapse(
                                now_ms,
                                Visibility::Hidden,
                                HideCause::Auto,
                                false,
                                &mut outs,
                            );
                        }
                    }
                }
            }
            PanelInput::SetDock { target } => {
                let old_dock = self.dock.clone();
                let changed = old_dock != target;
                if changed {
                    self.cancel_timer(PanelTimer::HoverReveal, &mut outs);
                    self.cancel_timer(PanelTimer::LeaveCollapse, &mut outs);
                    self.pointer_inside_trigger = false;
                    self.set_hovered(false, &mut outs);
                }
                if let Some(ref t) = target {
                    self.current_outer = Some(t.outer);
                }
                self.dock = target.clone();
                if target.is_none() {
                    if self.target_visibility == Visibility::Indicator {
                        self.target_visibility = Visibility::Hidden;
                        if self.animating.is_none() {
                            outs.push(PanelOutput::VisibilityChanged {
                                visibility: Visibility::Hidden,
                                settled: Visibility::Hidden,
                            });
                        }
                    }
                    if changed && self.animating.is_some() {
                        self.restart_transition_for_current_dock(now_ms, &mut outs);
                    }
                } else {
                    if changed && self.animating.is_some() {
                        self.restart_transition_for_current_dock(now_ms, &mut outs);
                    }
                    let suppressed = self.fullscreen_suppressed();
                    if suppressed
                        && old_dock.as_ref().map(|d| &d.monitor.id)
                            != target.as_ref().map(|d| &d.monitor.id)
                    {
                        if let Some(dock) = &self.dock {
                            outs.push(PanelOutput::FullscreenSuppressed {
                                monitor: dock.monitor.id.clone(),
                                suppressed: true,
                            });
                        }
                    }
                }
                self.update_indicator(&mut outs);
                self.update_guard_timer(&mut outs);
                if self.animating.is_none() {
                    // 停靠目标更新/重复同步后核对离场计时：已存在则保留同一截止时间。
                    self.start_leave_timer_if_needed(&mut outs);
                }
                if changed {
                    outs.push(PanelOutput::DockChanged {
                        edge: self.dock.as_ref().map(|d| d.edge),
                        outer: self.dock.as_ref().map(|d| d.outer),
                        monitor: self.dock.as_ref().map(|d| d.monitor.clone()),
                    });
                }
            }
            PanelInput::SetTargetOuter { outer } => {
                self.current_outer = Some(outer);
                if let Some(dock) = &mut self.dock {
                    dock.outer = outer;
                }
                if let Some(tr) = &mut self.animating {
                    tr.outer = outer;
                    let progress = tr.progress_at(now_ms);
                    let clip = tr.clip_at_progress(progress);
                    outs.push(PanelOutput::ApplyClip { rect: Some(clip) });
                }
                self.update_indicator(&mut outs);
            }
            PanelInput::SetFullscreen {
                monitor,
                fullscreen,
            } => {
                let changed = if fullscreen {
                    self.fullscreen.insert(monitor.clone())
                } else {
                    self.fullscreen.remove(&monitor)
                };
                if changed {
                    let affects_dock = self
                        .dock
                        .as_ref()
                        .is_some_and(|dock| dock.monitor.id == monitor);
                    if affects_dock {
                        if fullscreen {
                            self.cancel_timer(PanelTimer::HoverReveal, &mut outs);
                            self.pointer_inside_trigger = false;
                            self.set_hovered(false, &mut outs);
                        } else {
                            self.pointer_inside_trigger = false;
                        }
                        outs.push(PanelOutput::FullscreenSuppressed {
                            monitor,
                            suppressed: fullscreen,
                        });
                        self.update_indicator(&mut outs);
                    }
                }
            }
            PanelInput::SetIndicatorThickness { logical_px } => {
                let next = logical_px.clamp(
                    geometry::MIN_INDICATOR_LOGICAL_THICKNESS,
                    geometry::MAX_INDICATOR_LOGICAL_THICKNESS,
                );
                if next != self.indicator_thickness_logical {
                    self.indicator_thickness_logical = next;
                    self.update_indicator(&mut outs);
                }
            }
            PanelInput::SetReducedMotion(reduced) => {
                self.reduced_motion = reduced;
                if reduced && self.animating.is_some() {
                    self.complete_transition(now_ms, &mut outs);
                }
            }
            PanelInput::UserMoveFinished { outer, monitor } => {
                self.current_outer = Some(outer);
                outs.push(PanelOutput::UserMoveFinished { outer, monitor });
            }
            PanelInput::UserResizeFinished { outer, monitor } => {
                self.current_outer = Some(outer);
                if let Some(dock) = &mut self.dock {
                    dock.outer = outer;
                }
                self.update_indicator(&mut outs);
                outs.push(PanelOutput::UserResizeFinished { outer, monitor });
            }
            PanelInput::UserMoveCanceled { outer } => {
                self.current_outer = Some(outer);
                outs.push(PanelOutput::UserMoveCanceled { outer });
            }
            PanelInput::SyncEnvironment { outer, monitor } => {
                self.current_outer = Some(outer);
                if let Some(dock) = &mut self.dock {
                    dock.outer = outer;
                    if let Some(captured) = &monitor {
                        if captured.id == dock.monitor.id {
                            dock.monitor = captured.clone();
                        }
                    }
                }
                if self.animating.is_some() {
                    self.restart_transition_for_current_dock(now_ms, &mut outs);
                }
                self.update_indicator(&mut outs);
                let monitor = self
                    .dock
                    .as_ref()
                    .map(|dock| dock.monitor.clone())
                    .or(monitor);
                outs.push(PanelOutput::EnvironmentChanged { outer, monitor });
            }
        }
        outs
    }
}

/// 状态机纯逻辑测试：覆盖 150/300/120ms 时序、世代防抖、保护、置顶、
/// 全屏抑制、防回弹、停靠指示线与资源释放状态。
#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::windows::panel::types::{
        MonitorId, MonitorInfo, PanelInput, PanelOutput, PanelTimer, ShowActivation, Visibility,
    };
    use crate::platform::windows::placement::Rect;

    fn monitor(id: &str, left: i32, primary: bool) -> MonitorInfo {
        MonitorInfo {
            id: MonitorId(id.to_owned()),
            bounds: Rect {
                left,
                top: 0,
                right: left + 1920,
                bottom: 1080,
            },
            work: Rect {
                left,
                top: 0,
                right: left + 1920,
                bottom: 1040,
            },
            dpi: 96,
            primary,
        }
    }

    fn dock_target(edge: DockEdge, outer: Rect, mon: MonitorInfo) -> DockTarget {
        DockTarget {
            edge,
            outer,
            monitor: mon,
        }
    }

    fn top_dock() -> DockTarget {
        dock_target(
            DockEdge::Top,
            Rect {
                left: 100,
                top: 0,
                right: 440,
                bottom: 560,
            },
            monitor("A", 0, true),
        )
    }

    fn expanded_with_top_dock() -> (PanelStateMachine, Vec<PanelOutput>) {
        let mut state = PanelStateMachine::new();
        let mut outs = state.input(
            0,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        outs.extend(state.input(10, PanelInput::ExplicitShow { activated: true }));
        // 默认展开期间指针在面板内：给出真实进入边沿，避免把测试辅助场景误当在外。
        outs.extend(state.input(20, PanelInput::PanelPointerEnter));
        if let Some(generation) = state.active_timer(PanelTimer::Animation) {
            outs.extend(state.input(
                10 + TRANSITION_MS,
                PanelInput::TransitionTick { generation },
            ));
        }
        assert_eq!(state.settled_visibility(), Visibility::Expanded);
        assert!(!state.is_animating());
        (state, outs)
    }

    fn has_start_timer(outs: &[PanelOutput], timer: PanelTimer, delay: u64) -> Option<u64> {
        outs.iter().find_map(|out| match out {
            PanelOutput::StartTimer {
                timer: t,
                delay_ms,
                generation,
            } if *t == timer && *delay_ms == delay => Some(*generation),
            _ => None,
        })
    }

    fn has_output<F: Fn(&PanelOutput) -> bool>(outs: &[PanelOutput], f: F) -> bool {
        outs.iter().any(f)
    }

    #[test]
    fn 显式显示区分激活与非激活并遵守置顶层() {
        let mut state = PanelStateMachine::new();
        let outs = state.input(0, PanelInput::ExplicitShow { activated: true });
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestShow {
                activation: ShowActivation::Activate,
                source: ShowSource::Explicit,
                outer: None,
                already_visible: false,
                ..
            }
        )));

        let mut state2 = PanelStateMachine::new();
        let outs = state2.input(0, PanelInput::ExplicitShow { activated: false });
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestShow {
                activation: ShowActivation::NoActivate,
                source: ShowSource::Explicit,
                ..
            }
        )));
        // 无停靠边时不做裁剪动画。
        assert!(!state2.is_animating());
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::ApplyClip { rect: None }
        )));
    }

    #[test]
    fn 边缘悬停一百五十毫秒后非激活展开并约一百二十毫秒完成() {
        let mut state = PanelStateMachine::new();
        state.input(
            0,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        let outs = state.input(0, PanelInput::ExplicitShow { activated: true });
        assert!(!state.is_animating());
        assert!(has_output(&outs, |o| matches!(
            o,
            PanelOutput::ApplyClip { rect: None }
        )));
        let outs = state.input(
            TRANSITION_MS + 10,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            },
        );
        // 主动隐藏停靠面板保留指示线并启动收起动画。
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::Animation,
                ..
            }
        )));
        let gen = state
            .active_timer(PanelTimer::Animation)
            .expect("collapse animation timer");
        let mut t = TRANSITION_MS + 10 + TRANSITION_MS;
        let mut completed = false;
        while !completed && t < 1000 {
            let outs = state.input(t, PanelInput::TransitionTick { generation: gen });
            if has_output(&outs, |out| {
                matches!(
                    out,
                    PanelOutput::TransitionFinished {
                        visibility: Visibility::Indicator
                    }
                )
            }) {
                completed = true;
            }
            t += 20;
        }
        assert!(completed, "collapse transition should complete");
        assert_eq!(state.settled_visibility(), Visibility::Indicator);
        assert!(state.indicator_visible());

        // 悬停 150ms。
        let outs = state.input(1000, PanelInput::PointerEnter);
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::SetIndicatorHover { hovered: true }
        )));
        let hover_gen =
            has_start_timer(&outs, PanelTimer::HoverReveal, HOVER_DELAY_MS).expect("hover timer");
        // 提前离开取消计时并需要重新进入。
        let outs = state.input(1100, PanelInput::PointerLeave);
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::CancelTimer {
                timer: PanelTimer::HoverReveal
            }
        )));
        // 过期世代回调无效。
        assert!(state
            .input(
                1150,
                PanelInput::TimerFired {
                    timer: PanelTimer::HoverReveal,
                    generation: hover_gen
                }
            )
            .is_empty());

        let outs = state.input(1200, PanelInput::PointerEnter);
        let hover_gen = has_start_timer(&outs, PanelTimer::HoverReveal, HOVER_DELAY_MS)
            .expect("hover timer again");
        let early = state.input(
            1349,
            PanelInput::TimerFired {
                timer: PanelTimer::HoverReveal,
                generation: hover_gen,
            },
        );
        assert!(has_start_timer(&early, PanelTimer::HoverReveal, 1).is_some());
        assert!(!has_output(&early, |out| matches!(
            out,
            PanelOutput::RequestShow { .. }
        )));
        let outs = state.input(
            1350,
            PanelInput::TimerFired {
                timer: PanelTimer::HoverReveal,
                generation: hover_gen,
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestShow {
                activation: ShowActivation::NoActivate,
                source: ShowSource::EdgeHover,
                outer: Some(_),
                ..
            }
        )));
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::HideIndicator { .. }
        )));
        assert_eq!(state.visibility(), Visibility::Transitioning);
        let anim_gen = state
            .active_timer(PanelTimer::Animation)
            .expect("reveal animation timer");
        // 16ms 帧推进：裁剪高度单调增加。
        let outs = state.input(
            1366,
            PanelInput::TransitionTick {
                generation: anim_gen,
            },
        );
        let first_clip = outs.iter().find_map(|out| match out {
            PanelOutput::ApplyClip { rect: Some(rect) } => Some(*rect),
            _ => None,
        });
        assert!(first_clip.is_some());
        assert!(has_start_timer(&outs, PanelTimer::Animation, ANIMATION_FRAME_MS).is_some());
        // 到 1470（1350+120）完成。
        let outs = state.input(
            1470,
            PanelInput::TransitionTick {
                generation: anim_gen,
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::TransitionFinished {
                visibility: Visibility::Expanded
            }
        )));
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::ApplyClip { rect: None }
        )));
        assert_eq!(state.settled_visibility(), Visibility::Expanded);
    }

    #[test]
    fn 停靠移离三百毫秒后收起返回立即取消且保护暂停() {
        let (mut state, _) = expanded_with_top_dock();
        // 指针离开：300ms 计时。
        let outs = state.input(1000, PanelInput::PanelPointerLeave);
        let leave_gen =
            has_start_timer(&outs, PanelTimer::LeaveCollapse, LEAVE_DELAY_MS).expect("leave timer");
        // 返回立即取消。
        let outs = state.input(1100, PanelInput::PanelPointerEnter);
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::CancelTimer {
                timer: PanelTimer::LeaveCollapse
            }
        )));
        assert!(state
            .input(
                1400,
                PanelInput::TimerFired {
                    timer: PanelTimer::LeaveCollapse,
                    generation: leave_gen
                }
            )
            .is_empty());

        // 保护期间离开不启动计时；保护结束后重新计满 300ms。
        state.input(2000, PanelInput::PanelPointerLeave);
        let mut protection = InteractionProtection::default();
        protection.menu_open = true;
        let outs = state.input(2000, PanelInput::SetProtection(protection));
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::CancelTimer {
                timer: PanelTimer::LeaveCollapse
            }
        )));
        state.input(2100, PanelInput::PanelPointerEnter);
        state.input(2100, PanelInput::PanelPointerLeave);
        assert_eq!(state.active_timer(PanelTimer::LeaveCollapse), None);
        let outs = state.input(
            2200,
            PanelInput::SetProtection(InteractionProtection::default()),
        );
        let leave_gen = has_start_timer(&outs, PanelTimer::LeaveCollapse, LEAVE_DELAY_MS)
            .expect("protection end restarts leave timer");
        // 未满 300ms 的回调被拒绝并续排剩余 1ms；满了开始收起动画。
        let early = state.input(
            2499,
            PanelInput::TimerFired {
                timer: PanelTimer::LeaveCollapse,
                generation: leave_gen,
            },
        );
        assert!(has_start_timer(&early, PanelTimer::LeaveCollapse, 1).is_some());
        assert!(!has_output(&early, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::Animation,
                ..
            }
        )));
        let outs = state.input(
            2500,
            PanelInput::TimerFired {
                timer: PanelTimer::LeaveCollapse,
                generation: leave_gen,
            },
        );
        assert_eq!(state.visibility(), Visibility::Transitioning);
        assert_eq!(state.settled_visibility(), Visibility::Indicator);
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::Animation,
                ..
            }
        )));
    }

    #[test]
    fn pin_during_auto_collapse_invalidates_old_animation() {
        let (mut state, _) = expanded_with_top_dock();
        state.input(200, PanelInput::PanelPointerLeave);
        let generation = state.active_timer(PanelTimer::LeaveCollapse).unwrap();
        let start = 200 + LEAVE_DELAY_MS;
        state.input(
            start,
            PanelInput::TimerFired {
                timer: PanelTimer::LeaveCollapse,
                generation,
            },
        );
        let stale = state.active_timer(PanelTimer::Animation).unwrap();
        state.input(start + 30, PanelInput::SetPinned { pinned: true });
        state.input(start + 35, PanelInput::FocusLost);
        let outputs = state.input(
            start + TRANSITION_MS,
            PanelInput::TransitionTick { generation: stale },
        );
        assert!(!has_output(&outputs, |o| matches!(
            o,
            PanelOutput::RequestHide { .. }
        )));
        assert_eq!(state.settled_visibility(), Visibility::Expanded);
        assert_eq!(state.active_timer(PanelTimer::LeaveCollapse), None);
        state.input(
            start + 200,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            },
        );
        assert_eq!(state.settled_visibility(), Visibility::Indicator);
    }

    #[test]
    fn 置顶阻止自动收起与移离计时且取消后恢复() {
        let (mut state, _) = expanded_with_top_dock();
        let outs = state.input(100, PanelInput::SetPinned { pinned: true });
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::PinChanged { pinned: true }
        )));
        // 移离和失焦都不自动收起。
        state.input(200, PanelInput::PanelPointerLeave);
        assert_eq!(state.active_timer(PanelTimer::LeaveCollapse), None);
        state.input(250, PanelInput::FocusLost);
        assert_eq!(state.settled_visibility(), Visibility::Expanded);
        assert!(!state.is_animating());
        // 取消置顶后，指针仍在外面则重新开始 300ms 计时。
        let outs = state.input(300, PanelInput::SetPinned { pinned: false });
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::PinChanged { pinned: false }
        )));
        let leave_gen = has_start_timer(&outs, PanelTimer::LeaveCollapse, LEAVE_DELAY_MS)
            .expect("unpin restarts leave timer");
        let outs = state.input(
            600,
            PanelInput::TimerFired {
                timer: PanelTimer::LeaveCollapse,
                generation: leave_gen,
            },
        );
        assert_eq!(state.settled_visibility(), Visibility::Indicator);
        assert_eq!(state.visibility(), Visibility::Transitioning);
        let anim_gen = state.active_timer(PanelTimer::Animation).unwrap();
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::Animation,
                ..
            }
        )));
        let outs = state.input(
            720,
            PanelInput::TransitionTick {
                generation: anim_gen,
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestHide {
                target: Visibility::Indicator,
                ..
            }
        )));
        assert_eq!(state.settled_visibility(), Visibility::Indicator);
        assert!(state.indicator_visible());
    }

    #[test]
    fn 主动隐藏防回弹且置顶主动隐藏需显式恢复() {
        let (mut state, _) = expanded_with_top_dock();
        // 指针在触发区内主动隐藏：保留指示线并锁存，启动收起动画。
        let outs = state.input(
            500,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: true,
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::Animation,
                ..
            }
        )));
        // 加速完成收起动画。
        let anim_gen = state.active_timer(PanelTimer::Animation).unwrap();
        let outs = state.input(
            620,
            PanelInput::TransitionTick {
                generation: anim_gen,
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestHide {
                target: Visibility::Indicator,
                ..
            }
        )));
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::ShowIndicator { .. }
        )));
        assert!(state.indicator_visible());
        // 指针仍在内：进入不启动悬停计时。
        let outs = state.input(700, PanelInput::PointerEnter);
        assert_eq!(state.active_timer(PanelTimer::HoverReveal), None);
        assert!(!has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::HoverReveal,
                ..
            }
        )));
        // 离开后再进入，才允许重新计时。
        state.input(750, PanelInput::PointerLeave);
        let outs = state.input(800, PanelInput::PointerEnter);
        let hover_gen = has_start_timer(&outs, PanelTimer::HoverReveal, HOVER_DELAY_MS)
            .expect("hover after leave");
        let outs = state.input(
            950,
            PanelInput::TimerFired {
                timer: PanelTimer::HoverReveal,
                generation: hover_gen,
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestShow {
                activation: ShowActivation::NoActivate,
                ..
            }
        )));

        // 置顶期间主动隐藏：离开后悬停也不能展开，只能显式恢复。
        let (mut state, _) = expanded_with_top_dock();
        state.input(100, PanelInput::SetPinned { pinned: true });
        let outs = state.input(
            200,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::Animation,
                ..
            }
        )));
        let anim_gen = state.active_timer(PanelTimer::Animation).unwrap();
        state.input(
            320,
            PanelInput::TransitionTick {
                generation: anim_gen,
            },
        );
        state.input(400, PanelInput::PointerEnter);
        state.input(450, PanelInput::PointerLeave);
        let outs = state.input(500, PanelInput::PointerEnter);
        assert_eq!(state.active_timer(PanelTimer::HoverReveal), None);
        let _ = outs;
        // 显式唤出仍有效且清除置顶手动锁存。
        let outs = state.input(600, PanelInput::ExplicitShow { activated: true });
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestShow {
                activation: ShowActivation::Activate,
                ..
            }
        )));
        assert_eq!(state.settled_visibility(), Visibility::Expanded);
    }

    #[test]
    fn 指定显示器全屏抑制恢复且不影响其他显示器与显式唤出() {
        let mut state = PanelStateMachine::new();
        let mon_a = monitor("A", 0, true);
        let mon_b = monitor("B", 1920, false);
        state.input(
            0,
            PanelInput::SetDock {
                target: Some(dock_target(
                    DockEdge::Left,
                    Rect {
                        left: 0,
                        top: 120,
                        right: 340,
                        bottom: 680,
                    },
                    mon_a.clone(),
                )),
            },
        );
        state.input(0, PanelInput::ExplicitShow { activated: true });
        state.input(
            100,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            },
        );
        let anim_gen = state.active_timer(PanelTimer::Animation).unwrap();
        state.input(
            220,
            PanelInput::TransitionTick {
                generation: anim_gen,
            },
        );
        assert!(state.indicator_visible());

        // 另一屏全屏不影响 A 屏指示线。
        let outs = state.input(
            300,
            PanelInput::SetFullscreen {
                monitor: mon_b.id.clone(),
                fullscreen: true,
            },
        );
        assert!(!has_output(&outs, |out| matches!(
            out,
            PanelOutput::HideIndicator { .. }
        )));
        assert!(state.indicator_visible());

        // A 屏全屏：隐藏指示线、取消悬停、暂停唤出。
        let outs = state.input(
            400,
            PanelInput::SetFullscreen {
                monitor: mon_a.id.clone(),
                fullscreen: true,
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::HideIndicator { .. }
        )));
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::FullscreenSuppressed {
                suppressed: true,
                ..
            }
        )));
        assert!(!state.indicator_visible());
        assert!(state.fullscreen_suppressed());
        let outs = state.input(500, PanelInput::PointerEnter);
        assert_eq!(state.active_timer(PanelTimer::HoverReveal), None);
        assert!(!has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::HoverReveal,
                ..
            }
        )));
        // 显式唤出不受全屏抑制。
        let outs = state.input(550, PanelInput::ExplicitShow { activated: true });
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestShow {
                activation: ShowActivation::Activate,
                ..
            }
        )));

        // 回到指示线后退出全屏恢复指示线。
        state.input(
            600,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            },
        );
        let anim_gen = state.active_timer(PanelTimer::Animation).unwrap();
        state.input(
            720,
            PanelInput::TransitionTick {
                generation: anim_gen,
            },
        );
        assert!(!state.indicator_visible());
        let outs = state.input(
            800,
            PanelInput::SetFullscreen {
                monitor: mon_a.id.clone(),
                fullscreen: false,
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::ShowIndicator { .. }
        )));
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::FullscreenSuppressed {
                suppressed: false,
                ..
            }
        )));
        assert!(state.indicator_visible());
        assert!(!state.fullscreen_suppressed());
        // 恢复后重新进入可启动 150ms 悬停。
        let outs = state.input(900, PanelInput::PointerEnter);
        assert!(has_start_timer(&outs, PanelTimer::HoverReveal, HOVER_DELAY_MS).is_some());
    }

    #[test]
    fn docked_show_distinguishes_active_toggle_from_edge_and_cancels_stale_collapse() {
        let mut state = PanelStateMachine::new();
        state.input(
            0,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        state.input(1, PanelInput::ExplicitShow { activated: false });
        let hover = state.animating.as_ref().unwrap();
        assert_eq!(hover.duration_ms, 120);
        let gen = hover.generation;
        state.input(121, PanelInput::TransitionTick { generation: gen });
        state.input(
            122,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            },
        );
        let hide = state.animating.as_ref().unwrap();
        assert_eq!(hide.duration_ms, 80);
        let gen = hide.generation;
        let outputs = state.input(
            150,
            PanelInput::ToggleRequested {
                pointer_inside_trigger: false,
            },
        );
        assert!(has_output(&outputs, |o| matches!(
            o,
            PanelOutput::ApplyClip { rect: None }
        )));
        assert!(has_output(&outputs, |o| matches!(
            o,
            PanelOutput::RequestShow {
                activation: ShowActivation::Activate,
                ..
            }
        )));
        assert!(!state.is_animating());
        assert!(state
            .input(202, PanelInput::TransitionTick { generation: gen })
            .is_empty());
        assert_eq!(state.visibility(), Visibility::Expanded);
    }

    #[test]
    fn 减少动态效果时直接切换且快速反向从当前进度接续() {
        // 减少动态效果：直接显示/隐藏，不启动动画计时。
        let mut state = PanelStateMachine::new();
        state.input(
            0,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        state.input(0, PanelInput::SetReducedMotion(true));
        let outs = state.input(10, PanelInput::ExplicitShow { activated: false });
        assert!(!state.is_animating());
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::ApplyClip { rect: None }
        )));
        assert!(!has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::Animation,
                ..
            }
        )));
        let outs = state.input(
            20,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            },
        );
        assert!(!state.is_animating());
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestHide {
                target: Visibility::Indicator,
                ..
            }
        )));
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::ShowIndicator { .. }
        )));

        // 悬停动画中反向操作：取消旧世代，从当前进度接续。
        let mut state = PanelStateMachine::new();
        state.input(
            0,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        state.start_reveal(
            0,
            ShowActivation::NoActivate,
            ShowSource::EdgeHover,
            &mut Vec::new(),
        );
        let outs = state.input(
            100,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            },
        );
        let collapse_gen = state.active_timer(PanelTimer::Animation).unwrap();
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::CancelTimer {
                timer: PanelTimer::Animation
            }
        )));
        // 约一半时反向唤出，接续剩余进度。
        let outs = state.input(
            140,
            PanelInput::TransitionTick {
                generation: collapse_gen,
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::ApplyClip { rect: Some(_) }
        )));
        let mut outs = vec![];
        state.start_reveal(
            145,
            ShowActivation::NoActivate,
            ShowSource::PointerReturn,
            &mut outs,
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestShow {
                already_visible: true,
                ..
            }
        )));
        let reveal_gen = state.active_timer(PanelTimer::Animation).unwrap();
        assert_ne!(reveal_gen, collapse_gen);
        // 旧世代 tick 无效。
        assert!(state
            .input(
                180,
                PanelInput::TransitionTick {
                    generation: collapse_gen
                }
            )
            .is_empty());
        // 新动画应在剩余进度时间内完成。
        let mut t = 180;
        let mut finished = false;
        while t < 500 {
            let outs = state.input(
                t,
                PanelInput::TransitionTick {
                    generation: reveal_gen,
                },
            );
            if has_output(&outs, |out| {
                matches!(
                    out,
                    PanelOutput::TransitionFinished {
                        visibility: Visibility::Expanded
                    }
                )
            }) {
                finished = true;
                break;
            }
            t += 10;
        }
        assert!(finished);
        assert_eq!(state.settled_visibility(), Visibility::Expanded);
    }

    #[test]
    fn 用户拖动缩放与程序调整事件被区分并转发() {
        let (mut state, _) = expanded_with_top_dock();
        let moved = Rect {
            left: 100,
            top: 60,
            right: 440,
            bottom: 620,
        };
        let mon = monitor("A", 0, true);
        let outs = state.input(
            100,
            PanelInput::UserMoveFinished {
                outer: moved,
                monitor: Some(mon.clone()),
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::UserMoveFinished { outer, monitor: Some(_) } if *outer == moved
        )));
        // 状态机不自行修改停靠边，交由几何组通过 SetDock 输入。
        assert_eq!(state.dock().unwrap().edge, DockEdge::Top);

        let resized = Rect {
            left: 100,
            top: 60,
            right: 440,
            bottom: 460,
        };
        let outs = state.input(
            200,
            PanelInput::UserResizeFinished {
                outer: resized,
                monitor: Some(mon),
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::UserResizeFinished { outer, .. } if *outer == resized
        )));
        // 单纯缩放更新停靠外框但不产生 UserMoveFinished。
        assert!(state.dock().unwrap().outer == resized);

        let outs = state.input(300, PanelInput::UserMoveCanceled { outer: resized });
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::UserMoveCanceled { outer } if *outer == resized
        )));
    }

    #[test]
    fn 自由位置失焦自动隐藏与保护恢复重判() {
        let mut state = PanelStateMachine::new();
        state.input(
            0,
            PanelInput::SetTargetOuter {
                outer: Rect {
                    left: 200,
                    top: 120,
                    right: 540,
                    bottom: 680,
                },
            },
        );
        state.input(0, PanelInput::ExplicitShow { activated: true });
        let mut protection = InteractionProtection::default();
        protection.modal_open = true;
        state.input(100, PanelInput::SetProtection(protection));
        let outs = state.input(200, PanelInput::FocusLost);
        assert_eq!(state.settled_visibility(), Visibility::Expanded);
        assert!(outs.is_empty());
        // 保护结束后重新判断失焦并自动隐藏。
        let outs = state.input(
            300,
            PanelInput::SetProtection(InteractionProtection::default()),
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestHide {
                target: Visibility::Hidden,
                ..
            }
        )));
        assert_eq!(state.settled_visibility(), Visibility::Hidden);
    }

    #[test]
    fn 停靠变化更新指示线布局与全屏守卫计时() {
        let mut state = PanelStateMachine::new();
        let upper = top_dock();
        let outs = state.input(
            0,
            PanelInput::SetDock {
                target: Some(upper.clone()),
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::DockChanged {
                edge: Some(DockEdge::Top),
                ..
            }
        )));
        state.input(0, PanelInput::ExplicitShow { activated: true });
        state.input(
            10,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            },
        );
        let anim_gen = state.active_timer(PanelTimer::Animation).unwrap();
        let outs = state.input(
            130,
            PanelInput::TransitionTick {
                generation: anim_gen,
            },
        );
        let layout = outs.iter().find_map(|out| match out {
            PanelOutput::ShowIndicator { layout, .. } => Some(layout.clone()),
            _ => None,
        });
        let layout = layout.expect("indicator layout");
        assert_eq!(layout.edge, DockEdge::Top);
        assert_eq!(
            layout.rect,
            Rect {
                left: 198,
                top: 0,
                right: 342,
                bottom: 12
            }
        );
        // 指示线待机时布防地频率全屏守卫；完全隐藏时撤销所有计时。
        let guard_gen = state
            .active_timer(PanelTimer::FullscreenGuard)
            .expect("guard timer");
        let outs = state.input(
            900,
            PanelInput::TimerFired {
                timer: PanelTimer::FullscreenGuard,
                generation: guard_gen,
            },
        );
        assert!(has_start_timer(&outs, PanelTimer::FullscreenGuard, FULLSCREEN_GUARD_MS).is_some());
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestFullscreenProbe { .. }
        )));
        let outs = state.input(1000, PanelInput::HardHide);
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::HideIndicator { .. }
        )));
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::CancelTimer {
                timer: PanelTimer::FullscreenGuard
            }
        )));
        assert_eq!(state.active_timer(PanelTimer::FullscreenGuard), None);
        assert!(!state.indicator_visible());

        // 修改指示线厚度与停靠目标会刷新布局。
        state.input(
            1100,
            PanelInput::SetDock {
                target: Some(DockTarget {
                    edge: DockEdge::Right,
                    outer: Rect {
                        left: 1580,
                        top: 80,
                        right: 1920,
                        bottom: 640,
                    },
                    monitor: monitor("A", 0, true),
                }),
            },
        );
        state.input(1100, PanelInput::SetReducedMotion(true));
        state.input(1110, PanelInput::ExplicitShow { activated: true });
        let outs = state.input(
            1120,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            },
        );
        let layout = outs.iter().find_map(|out| match out {
            PanelOutput::ShowIndicator { layout, .. } => Some(layout.clone()),
            _ => None,
        });
        assert_eq!(layout.expect("right indicator").rect.left, 1908);
        assert!(state.indicator_visible());
    }

    #[test]
    fn 保护期间自动收起反向恢复且显式收起不受保护影响() {
        let (mut state, _) = expanded_with_top_dock();
        // 300ms 自动收起开始后，在 60ms 时打开菜单保护 -> 自动反向唤出。
        let outs = state.input(1000, PanelInput::PanelPointerLeave);
        let leave_gen = has_start_timer(&outs, PanelTimer::LeaveCollapse, LEAVE_DELAY_MS).unwrap();
        state.input(
            1300,
            PanelInput::TimerFired {
                timer: PanelTimer::LeaveCollapse,
                generation: leave_gen,
            },
        );
        let collapse_gen = state.active_timer(PanelTimer::Animation).unwrap();
        state.input(
            1360,
            PanelInput::TransitionTick {
                generation: collapse_gen,
            },
        );
        let mut protection = InteractionProtection::default();
        protection.menu_open = true;
        let outs = state.input(1370, PanelInput::SetProtection(protection));
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestShow {
                activation: ShowActivation::NoActivate,
                source: ShowSource::PointerReturn,
                ..
            }
        )));
        assert_eq!(state.target_visibility, Visibility::Expanded);
        // 完成后清除保护；显式收起仍生效且不会被保护阻止。
        let reveal_gen = state.active_timer(PanelTimer::Animation).unwrap();
        state.input(
            1500,
            PanelInput::TransitionTick {
                generation: reveal_gen,
            },
        );
        let outs = state.input(
            1600,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestHide { .. }
                | PanelOutput::StartTimer {
                    timer: PanelTimer::Animation,
                    ..
                }
        )));
        assert_eq!(state.settled_visibility(), Visibility::Indicator);
    }

    #[test]
    fn 托盘热键切换在展开与隐藏间可预期切换() {
        let (mut state, _) = expanded_with_top_dock();
        // 展开时 Toggle 主动收起，并因停靠保留指示线。
        let outs = state.input(
            1000,
            PanelInput::ToggleRequested {
                pointer_inside_trigger: false,
            },
        );
        assert_eq!(state.settled_visibility(), Visibility::Indicator);
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::Animation,
                ..
            }
        )));
        let anim_gen = state.active_timer(PanelTimer::Animation).unwrap();
        state.input(
            1120,
            PanelInput::TransitionTick {
                generation: anim_gen,
            },
        );
        // 隐藏时 Toggle 显式激活显示并请求前台。
        let outs = state.input(
            1200,
            PanelInput::ToggleRequested {
                pointer_inside_trigger: false,
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestShow {
                activation: ShowActivation::Activate,
                ..
            }
        )));
        assert_eq!(state.settled_visibility(), Visibility::Expanded);
        // 重复设置同一图钉层级不取消已有延迟计时。
        assert!(!state.is_animating());
        let leave_gen = has_start_timer(&outs, PanelTimer::LeaveCollapse, LEAVE_DELAY_MS).unwrap();
        state.input(1300, PanelInput::PanelPointerLeave);
        let outs = state.input(1310, PanelInput::SetPinned { pinned: false });
        assert!(outs.is_empty());
        assert_eq!(
            state.active_timer(PanelTimer::LeaveCollapse),
            Some(leave_gen)
        );
    }

    #[test]
    fn 环境与目标外框更新会刷新指示线与裁剪() {
        let mut state = PanelStateMachine::new();
        state.input(
            0,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        state.input(0, PanelInput::ExplicitShow { activated: true });
        state.input(TRANSITION_MS, PanelInput::SetReducedMotion(true));
        let outs = state.input(
            200,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            },
        );
        let layout = outs.iter().find_map(|out| match out {
            PanelOutput::ShowIndicator { layout, .. } => Some(layout.clone()),
            _ => None,
        });
        assert_eq!(layout.expect("indicator").rect.right, 342);

        // 程序调整外框会更新指示线投影范围且不产生用户移动事件。
        let moved = Rect {
            left: 300,
            top: 0,
            right: 640,
            bottom: 560,
        };
        let outs = state.input(300, PanelInput::SetTargetOuter { outer: moved });
        let layout = outs.iter().find_map(|out| match out {
            PanelOutput::ShowIndicator { layout, .. } => Some(layout.clone()),
            _ => None,
        });
        assert_eq!(layout.expect("moved indicator").rect.left, 398);
        assert!(!has_output(&outs, |out| matches!(
            out,
            PanelOutput::UserMoveFinished { .. }
        )));

        let mut new_monitor = monitor("A", 0, true);
        new_monitor.dpi = 144;
        new_monitor.work = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1000,
        };
        let outs = state.input(
            400,
            PanelInput::SyncEnvironment {
                outer: moved,
                monitor: Some(new_monitor.clone()),
            },
        );
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::EnvironmentChanged { .. }
        )));
        let layout = outs.iter().find_map(|out| match out {
            PanelOutput::ShowIndicator { layout, .. } => Some(layout.clone()),
            _ => None,
        });
        let layout = layout.expect("dpi layout");
        assert_eq!(layout.dpi, 144);
        assert_eq!(layout.thickness_px, 18);
        assert_eq!(state.dock().unwrap().monitor.dpi, 144);
    }

    #[test]
    fn 显示与收起重置主窗指针基准且拖动保护后保持回差() {
        let (mut state, _) = expanded_with_top_dock();
        state.input(2000, PanelInput::PanelPointerEnter);
        assert!(state.panel_pointer_inside());
        // 收起开始即清除旧指针基准。
        state.input(
            2010,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            },
        );
        assert!(!state.panel_pointer_inside());
        let anim = state.active_timer(PanelTimer::Animation).unwrap();
        state.input(2130, PanelInput::TransitionTick { generation: anim });
        // 再次显式显示同样从干净基准开始，由原生同步输入决定进入/离开。
        state.input(2200, PanelInput::ExplicitShow { activated: true });
        assert!(!state.panel_pointer_inside());
        assert!(!state.is_animating());

        // 跨窗口拖动保护：移动期间离场不开始计时，保护结束后重新计满 300ms。
        let mut drag = InteractionProtection::default();
        drag.window_move_resize = true;
        state.input(2400, PanelInput::SetProtection(drag));
        state.input(2410, PanelInput::PanelPointerLeave);
        assert_eq!(state.active_timer(PanelTimer::LeaveCollapse), None);
        assert!(!state.panel_pointer_inside());
        let outs = state.input(
            2420,
            PanelInput::SetProtection(InteractionProtection::default()),
        );
        let leave_gen = has_start_timer(&outs, PanelTimer::LeaveCollapse, LEAVE_DELAY_MS)
            .expect("protection clear restarts leave timer");
        // 指针重新进入立即取消计时并置为在内。
        let _ = state.input(2430, PanelInput::PanelPointerEnter);
        assert!(state.panel_pointer_inside());
        assert_eq!(state.active_timer(PanelTimer::LeaveCollapse), None);
        assert!(state
            .input(
                2720,
                PanelInput::TimerFired {
                    timer: PanelTimer::LeaveCollapse,
                    generation: leave_gen
                }
            )
            .is_empty());
    }

    #[test]
    fn 停靠显式唤出完成指针在外只布防一次收起且重复同步不重置() {
        let mut state = PanelStateMachine::new();
        state.input(
            0,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        let outs = state.input(TRANSITION_MS, PanelInput::ExplicitShow { activated: true });
        assert_eq!(state.active_timer(PanelTimer::Animation), None);
        // 指针在展开期间未被报告为在内：完成时应按“已在外部”布防 300ms 收起。
        let leave_gen = has_start_timer(&outs, PanelTimer::LeaveCollapse, LEAVE_DELAY_MS)
            .expect("reveal completion must arm leave timer when pointer outside");
        assert_eq!(
            state.active_timer(PanelTimer::LeaveCollapse),
            Some(leave_gen)
        );

        // 重复的真实离开边沿、同一停靠目标的同步与重复同步不重置同一截止时间。
        let outs = state.input(TRANSITION_MS + 10, PanelInput::PanelPointerLeave);
        assert!(!has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::LeaveCollapse,
                ..
            } | PanelOutput::CancelTimer {
                timer: PanelTimer::LeaveCollapse
            }
        )));
        assert_eq!(
            state.active_timer(PanelTimer::LeaveCollapse),
            Some(leave_gen)
        );
        let outs = state.input(
            TRANSITION_MS + 20,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        assert!(!has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::LeaveCollapse,
                ..
            } | PanelOutput::CancelTimer {
                timer: PanelTimer::LeaveCollapse
            }
        )));
        assert_eq!(
            state.active_timer(PanelTimer::LeaveCollapse),
            Some(leave_gen)
        );

        // 到期只触发一次自动收起。
        let outs = state.input(
            TRANSITION_MS + LEAVE_DELAY_MS,
            PanelInput::TimerFired {
                timer: PanelTimer::LeaveCollapse,
                generation: leave_gen,
            },
        );
        assert_eq!(state.settled_visibility(), Visibility::Indicator);
        assert_eq!(state.visibility(), Visibility::Transitioning);
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::Animation,
                ..
            }
        )));
        let collapse_gen = state.active_timer(PanelTimer::Animation).unwrap();
        // 收起动画中重复离开/相同停靠同步不得重新布防或回弹。
        let outs = state.input(
            TRANSITION_MS + LEAVE_DELAY_MS + 5,
            PanelInput::PanelPointerLeave,
        );
        assert!(!has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::LeaveCollapse,
                ..
            }
        )));
        let outs = state.input(
            TRANSITION_MS + LEAVE_DELAY_MS + 6,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        assert!(!has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::LeaveCollapse,
                ..
            }
        )));
        let outs = state.input(
            TRANSITION_MS + LEAVE_DELAY_MS + TRANSITION_MS,
            PanelInput::TransitionTick {
                generation: collapse_gen,
            },
        );
        assert_eq!(state.settled_visibility(), Visibility::Indicator);
        assert_eq!(state.visibility(), Visibility::Indicator);
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestHide {
                target: Visibility::Indicator,
                ..
            }
        )));
    }

    #[test]
    fn 悬停展开完成指针在外布防且同步进入取消() {
        let mut state = PanelStateMachine::new();
        state.input(
            0,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        state.input(0, PanelInput::SetReducedMotion(true));
        state.input(0, PanelInput::ExplicitShow { activated: true });
        state.input(10, PanelInput::PanelPointerEnter);
        state.input(
            20,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: false,
            },
        );
        let outs = state.input(30, PanelInput::PointerEnter);
        let hover_gen = has_start_timer(&outs, PanelTimer::HoverReveal, HOVER_DELAY_MS)
            .expect("indicator hover timer");
        let outs = state.input(
            30 + HOVER_DELAY_MS,
            PanelInput::TimerFired {
                timer: PanelTimer::HoverReveal,
                generation: hover_gen,
            },
        );
        let leave_gen = has_start_timer(&outs, PanelTimer::LeaveCollapse, LEAVE_DELAY_MS)
            .expect("hover reveal completion arms leave timer when pointer outside");
        assert_eq!(state.settled_visibility(), Visibility::Expanded);
        // 原生同步进入立即取消；旧计时回调不生效，不会误收。
        let outs = state.input(30 + HOVER_DELAY_MS + 1, PanelInput::PanelPointerEnter);
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::CancelTimer {
                timer: PanelTimer::LeaveCollapse
            }
        )));
        assert!(state
            .input(
                30 + HOVER_DELAY_MS + LEAVE_DELAY_MS + 5,
                PanelInput::TimerFired {
                    timer: PanelTimer::LeaveCollapse,
                    generation: leave_gen,
                }
            )
            .is_empty());
        assert_eq!(state.visibility(), Visibility::Expanded);
    }

    #[test]
    fn 停靠显式唤出完成指针在内不误收且真实离开边沿仍生效() {
        let mut state = PanelStateMachine::new();
        state.input(
            0,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        state.input(0, PanelInput::ExplicitShow { activated: true });
        // 主动展开后原生同步报告指针在内，立即撤销移离计时。
        let outs = state.input(20, PanelInput::PanelPointerEnter);
        assert!(state.panel_pointer_inside());
        assert!(!state.is_animating());
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::CancelTimer {
                timer: PanelTimer::LeaveCollapse
            }
        )));
        assert_eq!(state.active_timer(PanelTimer::LeaveCollapse), None);
        assert!(!has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::LeaveCollapse,
                ..
            }
        )));

        // 区别于初始同态：普通真实离开边沿仍启动一次 300ms 计时，重复边沿不重置。
        let outs = state.input(TRANSITION_MS + 5, PanelInput::PanelPointerLeave);
        let leave_gen = has_start_timer(&outs, PanelTimer::LeaveCollapse, LEAVE_DELAY_MS)
            .expect("real leave edge arms timer");
        let outs = state.input(TRANSITION_MS + 6, PanelInput::PanelPointerLeave);
        assert!(!has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::LeaveCollapse,
                ..
            } | PanelOutput::CancelTimer {
                timer: PanelTimer::LeaveCollapse
            }
        )));
        assert_eq!(
            state.active_timer(PanelTimer::LeaveCollapse),
            Some(leave_gen)
        );
    }

    #[test]
    fn 减少动态效果即时唤出完成指针在外布防且进入立即取消() {
        let mut state = PanelStateMachine::new();
        state.input(
            0,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        state.input(0, PanelInput::SetReducedMotion(true));
        let outs = state.input(0, PanelInput::ExplicitShow { activated: true });
        let leave_gen = has_start_timer(&outs, PanelTimer::LeaveCollapse, LEAVE_DELAY_MS)
            .expect("reduced motion immediate show must arm leave timer");
        assert_eq!(
            state.active_timer(PanelTimer::LeaveCollapse),
            Some(leave_gen)
        );
        // 指针实际在内时，进入边沿立即取消且旧计时回调无效、不会误收。
        let outs = state.input(10, PanelInput::PanelPointerEnter);
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::CancelTimer {
                timer: PanelTimer::LeaveCollapse
            }
        )));
        assert_eq!(state.active_timer(PanelTimer::LeaveCollapse), None);
        assert!(state
            .input(
                310,
                PanelInput::TimerFired {
                    timer: PanelTimer::LeaveCollapse,
                    generation: leave_gen
                }
            )
            .is_empty());
        assert_eq!(state.settled_visibility(), Visibility::Expanded);
        assert_eq!(state.visibility(), Visibility::Expanded);

        // 减少动态效果且实际在外：300ms 到期收起。
        let mut outside = PanelStateMachine::new();
        outside.input(
            0,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        outside.input(0, PanelInput::SetReducedMotion(true));
        let outs = outside.input(0, PanelInput::ExplicitShow { activated: true });
        let leave_gen = has_start_timer(&outs, PanelTimer::LeaveCollapse, LEAVE_DELAY_MS).unwrap();
        let outs = outside.input(
            300,
            PanelInput::TimerFired {
                timer: PanelTimer::LeaveCollapse,
                generation: leave_gen,
            },
        );
        assert_eq!(outside.settled_visibility(), Visibility::Indicator);
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestHide {
                target: Visibility::Indicator,
                ..
            }
        )));
    }

    #[test]
    fn 停靠后指针在外只布防一次收起且进入可取消() {
        let mut state = PanelStateMachine::new();
        state.input(0, PanelInput::SetReducedMotion(true));
        state.input(
            0,
            PanelInput::SetTargetOuter {
                outer: Rect {
                    left: 100,
                    top: 100,
                    right: 440,
                    bottom: 660,
                },
            },
        );
        state.input(0, PanelInput::ExplicitShow { activated: true });
        assert_eq!(state.active_timer(PanelTimer::LeaveCollapse), None);
        let outs = state.input(
            100,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        let leave_gen = has_start_timer(&outs, PanelTimer::LeaveCollapse, LEAVE_DELAY_MS)
            .expect("docking with pointer outside arms leave timer");
        assert_eq!(
            state.active_timer(PanelTimer::LeaveCollapse),
            Some(leave_gen)
        );
        // 同一目标重复停靠同步不重置截止时间。
        let outs = state.input(
            110,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        assert!(!has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::LeaveCollapse,
                ..
            } | PanelOutput::CancelTimer {
                timer: PanelTimer::LeaveCollapse
            }
        )));
        assert_eq!(
            state.active_timer(PanelTimer::LeaveCollapse),
            Some(leave_gen)
        );
        // 指针进入取消；收紧压/置顶取消后不再布防。
        let outs = state.input(120, PanelInput::PanelPointerEnter);
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::CancelTimer {
                timer: PanelTimer::LeaveCollapse
            }
        )));
        assert_eq!(state.active_timer(PanelTimer::LeaveCollapse), None);
    }

    #[test]
    fn 置顶或保护取消完成后的离场计时且解除后重新计满() {
        // 置顶：完成时不布防；取消置顶后若指针在外重新计满 300ms。
        let mut pinned = PanelStateMachine::new();
        pinned.input(
            0,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        pinned.input(0, PanelInput::SetPinned { pinned: true });
        pinned.input(0, PanelInput::SetReducedMotion(true));
        let outs = pinned.input(0, PanelInput::ExplicitShow { activated: true });
        assert_eq!(pinned.active_timer(PanelTimer::LeaveCollapse), None);
        assert!(!has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::LeaveCollapse,
                ..
            }
        )));
        let outs = pinned.input(10, PanelInput::SetPinned { pinned: false });
        let leave_gen = has_start_timer(&outs, PanelTimer::LeaveCollapse, LEAVE_DELAY_MS)
            .expect("unpin arms leave timer");
        let outs = pinned.input(20, PanelInput::SetPinned { pinned: true });
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::CancelTimer {
                timer: PanelTimer::LeaveCollapse
            }
        )));
        assert!(pinned
            .input(
                310,
                PanelInput::TimerFired {
                    timer: PanelTimer::LeaveCollapse,
                    generation: leave_gen
                }
            )
            .is_empty());
        assert_eq!(pinned.settled_visibility(), Visibility::Expanded);

        // 保护：完成时不布防；解除保护后重新计满 300ms。
        let mut protected = PanelStateMachine::new();
        protected.input(
            0,
            PanelInput::SetDock {
                target: Some(top_dock()),
            },
        );
        let mut guard = InteractionProtection::default();
        guard.menu_open = true;
        protected.input(0, PanelInput::SetProtection(guard));
        protected.input(0, PanelInput::SetReducedMotion(true));
        let outs = protected.input(0, PanelInput::ExplicitShow { activated: true });
        assert_eq!(protected.active_timer(PanelTimer::LeaveCollapse), None);
        assert!(!has_output(&outs, |out| matches!(
            out,
            PanelOutput::StartTimer {
                timer: PanelTimer::LeaveCollapse,
                ..
            }
        )));
        let outs = protected.input(
            10,
            PanelInput::SetProtection(InteractionProtection::default()),
        );
        let leave_gen = has_start_timer(&outs, PanelTimer::LeaveCollapse, LEAVE_DELAY_MS)
            .expect("protection clear arms leave timer");
        assert_eq!(
            protected.active_timer(PanelTimer::LeaveCollapse),
            Some(leave_gen)
        );
    }

    #[test]
    fn 关闭输入撤销全部计时与指示线() {
        let (mut state, _) = expanded_with_top_dock();
        state.input(
            100,
            PanelInput::ExplicitHide {
                pointer_inside_trigger: true,
            },
        );
        let anim_gen = state.active_timer(PanelTimer::Animation).unwrap();
        state.input(
            220,
            PanelInput::TransitionTick {
                generation: anim_gen,
            },
        );
        assert!(state.indicator_visible());
        let outs = state.input(300, PanelInput::Shutdown);
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::HideIndicator { .. }
        )));
        assert!(has_output(&outs, |out| matches!(
            out,
            PanelOutput::RequestHide {
                target: Visibility::Hidden,
                ..
            }
        )));
        assert_eq!(state.settled_visibility(), Visibility::Hidden);
        assert!(!state.indicator_visible());
        for timer in [
            PanelTimer::HoverReveal,
            PanelTimer::LeaveCollapse,
            PanelTimer::Animation,
            PanelTimer::FullscreenGuard,
        ] {
            assert_eq!(state.active_timer(timer), None);
        }
    }
}
