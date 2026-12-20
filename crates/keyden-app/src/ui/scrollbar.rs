//! 独立滚动条绘制与拖动交互。
//!
//! 轨道与列表并列放在右侧，滑块由 canvas 按轨道实际 bounds 与已测量滚动量绘制。
//! 拖动状态通过 `window.use_keyed_state` 跨渲染保留，其余帧内共享状态使用
//! `Rc<Cell<_>>`，只在鼠标事件发生时请求刷新。

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    canvas, div, fill, point, prelude::*, px, rgba, size, App, Bounds, DispatchPhase, EntityId,
    ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Window,
};

use super::theme::Theme;

/// 轨道与滑块宽度（像素）。
const TRACK_WIDTH: f32 = 6.0;
/// 滑块圆角半径（像素）。
const THUMB_RADIUS: f32 = 2.0;
/// 滑块左右内缩量（像素），轨道命中宽度保持不变。
const THUMB_INSET_X: f32 = 1.0;
/// 滑块最小高度（像素）。
const MIN_THUMB_HEIGHT: f32 = 24.0;
/// 拖动终点判定容差（像素）。
const DRAG_END_TOLERANCE: f32 = 0.5;
/// 浅色滑块颜色。
const THUMB_LIGHT: u32 = 0xB4B8CBFF;
/// 浅色滑块拖动中颜色。
const THUMB_LIGHT_ACTIVE: u32 = 0x8E92ABFF;
/// 深色滑块颜色。
const THUMB_DARK: u32 = 0x5E627CFF;
/// 深色滑块拖动中颜色。
const THUMB_DARK_ACTIVE: u32 = 0x777C9EFF;
/// 滚动条元素 ID；同一窗口只挂载一个列表滚动条。
const SCROLLBAR_ID: &str = "keyden-scrollbar";
/// 跨渲染拖动状态键。
const DRAG_STATE_ID: &str = "keyden-scrollbar-drag";

/// 跨渲染保留的拖动状态。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct DragState {
    /// 是否正在拖动滑块。
    active: bool,
    /// 按下点相对滑块顶部的抓取偏移。
    grab_offset: f32,
    /// 本次拖动的最新目标是否到达底部端点。
    at_end: bool,
}

/// 滑块度量结果。
#[derive(Clone, Copy, Debug, PartialEq)]
struct ThumbMetrics {
    /// 滑块高度。
    thumb_height: f32,
    /// 滑块顶部相对轨道顶部的偏移。
    thumb_top: f32,
}

/// 计算滑块颜色：高对比度使用主题文字色，拖动中加深提高可见性。
fn thumb_color(theme: Theme, dark: bool, high_contrast: bool, active: bool) -> u32 {
    if high_contrast {
        theme.text
    } else if dark {
        if active {
            THUMB_DARK_ACTIVE
        } else {
            THUMB_DARK
        }
    } else if active {
        THUMB_LIGHT_ACTIVE
    } else {
        THUMB_LIGHT
    }
}

/// 滑块实际绘制宽度，保持左右内缩但不变更 6px 轨道宽度。
fn thumb_draw_width() -> f32 {
    (TRACK_WIDTH - 2.0 * THUMB_INSET_X).max(1.0)
}

/// 计算滑块高度与顶部偏移；无滚动空间或轨道高度无效时返回 `None`。
fn thumb_metrics(track_height: f32, max_scroll: f32, scroll_offset: f32) -> Option<ThumbMetrics> {
    if !(track_height > 0.0) || !(max_scroll > 0.0) {
        return None;
    }
    let viewport = track_height;
    let proportional = viewport * viewport / (viewport + max_scroll);
    let thumb_height = proportional.max(MIN_THUMB_HEIGHT).min(viewport);
    let track_space = (viewport - thumb_height).max(0.0);
    let offset = scroll_offset.clamp(0.0, max_scroll);
    let fraction = (offset / max_scroll).clamp(0.0, 1.0);
    let thumb_top = (track_space * fraction).clamp(0.0, track_space);
    Some(ThumbMetrics {
        thumb_height,
        thumb_top,
    })
}

/// 按目标滑块顶部位置换算滚动偏移，夹紧在合法范围内。
fn scroll_offset_for_thumb_top(
    track_height: f32,
    max_scroll: f32,
    thumb_height: f32,
    desired_top: f32,
) -> f32 {
    if !(track_height > 0.0) || !(max_scroll > 0.0) || !(thumb_height > 0.0) {
        return 0.0;
    }
    let track_space = (track_height - thumb_height).max(0.0);
    if track_space <= 0.0 {
        return 0.0;
    }
    let top = desired_top.clamp(0.0, track_space);
    (top / track_space * max_scroll).clamp(0.0, max_scroll)
}

/// 拖动中根据指针位置与抓取偏移换算滚动偏移。
fn scroll_offset_for_drag(
    track_top: f32,
    track_height: f32,
    max_scroll: f32,
    thumb_height: f32,
    pointer_y: f32,
    grab_offset: f32,
) -> f32 {
    scroll_offset_for_thumb_top(
        track_height,
        max_scroll,
        thumb_height,
        pointer_y - track_top - grab_offset,
    )
}

/// 点击轨道空白时让滑块中心跳到指针位置并换算滚动偏移。
fn scroll_offset_for_track_click(
    track_top: f32,
    track_height: f32,
    max_scroll: f32,
    thumb_height: f32,
    pointer_y: f32,
) -> f32 {
    scroll_offset_for_thumb_top(
        track_height,
        max_scroll,
        thumb_height,
        pointer_y - track_top - thumb_height * 0.5,
    )
}

/// 终点判定：存在滚动空间与可移动轨道，且目标偏移在最大偏移容差内。
fn is_at_scroll_end(target_offset: f32, max_scroll: f32, track_space: f32) -> bool {
    max_scroll > 0.0 && track_space > 0.0 && target_offset >= max_scroll - DRAG_END_TOLERANCE
}

/// 按新的滚动目标更新拖动状态中的终点标志，不读取实际已滚距离。
fn update_drag_at_end(
    drag: DragState,
    target_offset: f32,
    max_scroll: f32,
    track_space: f32,
) -> DragState {
    DragState {
        at_end: is_at_scroll_end(target_offset, max_scroll, track_space),
        ..drag
    }
}

/// 结束拖动，仅在处于拖动状态时释放列表冻结并刷新。
fn finish_drag(state: &ListState, drag_state: &Rc<Cell<DragState>>, view: EntityId, cx: &mut App) {
    let drag = drag_state.get();
    if !drag.active {
        return;
    }
    drag_state.set(DragState::default());
    // 先恢复实时内容高度，再按终点状态滚动到真实末尾以完整显示最后一项。
    state.scrollbar_drag_ended();
    if drag.at_end {
        state.scroll_to_end();
    }
    cx.notify(view);
}

/// 构建与列表并列的滚动条轨道及滑块。
///
/// 末尾追加 `window`/`cx` 用于 `use_keyed_state` 保留跨渲染拖动状态。
pub fn scrollbar(
    state: &ListState,
    theme: super::theme::Theme,
    dark: bool,
    high_contrast: bool,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    let current_view = window.current_view();
    // 跨渲染拖动状态存放在 keyed state；每帧取出共享的 Rc<Cell>。
    let drag_entity = window.use_keyed_state(DRAG_STATE_ID, cx, |_, _| {
        Rc::new(Cell::new(DragState::default()))
    });
    let drag_state = Rc::clone(drag_entity.read(cx));
    // 本次元素绘制期间由 canvas 写入实际轨道 bounds，供元素事件闭包命中测试。
    let track_bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));

    let down_state = ListState::clone(state);
    let down_drag = Rc::clone(&drag_state);
    let down_track = Rc::clone(&track_bounds);

    let up_state = ListState::clone(state);
    let up_drag = Rc::clone(&drag_state);
    let up_out_state = ListState::clone(state);
    let up_out_drag = Rc::clone(&drag_state);

    let paint_state = ListState::clone(state);
    let paint_drag = Rc::clone(&drag_state);
    let paint_track = Rc::clone(&track_bounds);

    div()
        .id(SCROLLBAR_ID)
        .w(px(TRACK_WIDTH))
        .h_full()
        .flex_none()
        .relative()
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _cx| {
                    // 记录本帧轨道的实际 bounds；透明轨道本身不绘制背景。
                    paint_track.set(Some(bounds));
                    let track_height = bounds.size.height.as_f32();
                    let max_scroll = paint_state.max_offset_for_scrollbar().y.as_f32();
                    let scroll_offset = -paint_state.scroll_px_offset_for_scrollbar().y.as_f32();
                    if let Some(metrics) = thumb_metrics(track_height, max_scroll, scroll_offset) {
                        let active = paint_drag.get().active;
                        let thumb_bounds = Bounds::new(
                            point(
                                bounds.origin.x + px(THUMB_INSET_X),
                                bounds.origin.y + px(metrics.thumb_top),
                            ),
                            size(px(thumb_draw_width()), px(metrics.thumb_height)),
                        );
                        window.paint_quad(
                            fill(
                                thumb_bounds,
                                rgba(thumb_color(theme, dark, high_contrast, active)),
                            )
                            .corner_radii(px(THUMB_RADIUS)),
                        );
                    }

                    // 仅在当前帧有效的窗口级移动监听：拖出轨道后仍能更新，下一帧重绘时重新注册。
                    let move_state = paint_state.clone();
                    let move_drag = paint_drag.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
                        if phase != DispatchPhase::Capture || !event.dragging() {
                            return;
                        }
                        let drag = move_drag.get();
                        if !drag.active {
                            return;
                        }
                        let track_height = bounds.size.height.as_f32();
                        let max_scroll = move_state.max_offset_for_scrollbar().y.as_f32();
                        let scroll_offset = -move_state.scroll_px_offset_for_scrollbar().y.as_f32();
                        let Some(metrics) = thumb_metrics(track_height, max_scroll, scroll_offset)
                        else {
                            return;
                        };
                        let new_offset = scroll_offset_for_drag(
                            bounds.origin.y.as_f32(),
                            track_height,
                            max_scroll,
                            metrics.thumb_height,
                            event.position.y.as_f32(),
                            drag.grab_offset,
                        );
                        let drag = update_drag_at_end(
                            drag,
                            new_offset,
                            max_scroll,
                            track_height - metrics.thumb_height,
                        );
                        move_drag.set(drag);
                        // 终点由松开后的 scroll_to_end 处理，非终点才使用普通偏移设置。
                        if !drag.at_end {
                            move_state.set_offset_from_scrollbar(point(px(0.), px(-new_offset)));
                        }
                        cx.notify(current_view);
                    });
                },
            )
            .size_full(),
        )
        .on_mouse_down(
            MouseButton::Left,
            move |event: &MouseDownEvent, _window, cx| {
                let Some(track) = down_track.get() else {
                    return;
                };
                let track_height = track.size.height.as_f32();
                let max_scroll = down_state.max_offset_for_scrollbar().y.as_f32();
                let scroll_offset = -down_state.scroll_px_offset_for_scrollbar().y.as_f32();
                let Some(metrics) = thumb_metrics(track_height, max_scroll, scroll_offset) else {
                    return;
                };
                let pointer_y = event.position.y.as_f32();
                let thumb_top = track.origin.y.as_f32() + metrics.thumb_top;
                let thumb_bottom = thumb_top + metrics.thumb_height;
                if pointer_y >= thumb_top && pointer_y <= thumb_bottom {
                    // 按住滑块：保留抓取偏移并冻结拖动期间的滚动量测量。
                    down_drag.set(DragState {
                        active: true,
                        grab_offset: pointer_y - thumb_top,
                        at_end: false,
                    });
                    down_state.scrollbar_drag_started();
                    cx.notify(current_view);
                } else {
                    // 点击轨道空白：清理可能残留的拖动状态并让滑块中心跳到指针位置。
                    if down_drag.get().active {
                        down_drag.set(DragState::default());
                        down_state.scrollbar_drag_ended();
                    }
                    let new_offset = scroll_offset_for_track_click(
                        track.origin.y.as_f32(),
                        track_height,
                        max_scroll,
                        metrics.thumb_height,
                        pointer_y,
                    );
                    if is_at_scroll_end(new_offset, max_scroll, track_height - metrics.thumb_height)
                    {
                        down_state.scroll_to_end();
                    } else {
                        down_state.set_offset_from_scrollbar(point(px(0.), px(-new_offset)));
                    }
                    cx.notify(current_view);
                }
            },
        )
        .on_mouse_up(
            MouseButton::Left,
            move |_event: &MouseUpEvent, _window, cx| {
                finish_drag(&up_state, &up_drag, current_view, cx);
            },
        )
        .on_mouse_up_out(
            MouseButton::Left,
            move |_event: &MouseUpEvent, _window, cx| {
                finish_drag(&up_out_state, &up_out_drag, current_view, cx);
            },
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 1e-3,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn thumb_metrics_endpoints() {
        let top = thumb_metrics(200.0, 300.0, 0.0).unwrap();
        approx(top.thumb_height, 80.0);
        approx(top.thumb_top, 0.0);

        let bottom = thumb_metrics(200.0, 300.0, 300.0).unwrap();
        approx(bottom.thumb_height, 80.0);
        approx(bottom.thumb_top, 120.0);
        approx(bottom.thumb_top + bottom.thumb_height, 200.0);

        let clamped_high = thumb_metrics(200.0, 300.0, 900.0).unwrap();
        approx(clamped_high.thumb_top, 120.0);
        let clamped_low = thumb_metrics(200.0, 300.0, -50.0).unwrap();
        approx(clamped_low.thumb_top, 0.0);
    }

    #[test]
    fn thumb_metrics_no_scroll_space_or_zero_track() {
        assert!(thumb_metrics(200.0, 0.0, 0.0).is_none());
        assert!(thumb_metrics(200.0, -10.0, 0.0).is_none());
        assert!(thumb_metrics(0.0, 300.0, 0.0).is_none());
        assert!(thumb_metrics(-5.0, 300.0, 0.0).is_none());
    }

    #[test]
    fn thumb_metrics_min_height_and_small_track() {
        let min_thumb = thumb_metrics(100.0, 100_000.0, 0.0).unwrap();
        approx(min_thumb.thumb_height, 24.0);

        // 轨道不足 24px 时滑块不溢出轨道，覆盖整条轨道且顶部固定在 0。
        let tiny = thumb_metrics(10.0, 300.0, 100.0).unwrap();
        approx(tiny.thumb_height, 10.0);
        approx(tiny.thumb_top, 0.0);

        let exact = thumb_metrics(24.0, 100.0, 1.0).unwrap();
        approx(exact.thumb_height, 24.0);
        approx(exact.thumb_top, 0.0);
    }

    #[test]
    fn thumb_metrics_never_overflows_track() {
        let cases = [
            (200.0, 0.001),
            (200.0, 0.5),
            (100.0, 10.0),
            (50.0, 1_000_000.0),
            (7.0, 3.0),
        ];
        for &(track, max_scroll) in &cases {
            let offsets = [
                0.0,
                max_scroll * 0.25,
                max_scroll * 0.5,
                max_scroll,
                max_scroll * 2.0,
            ];
            for &offset in &offsets {
                let metrics = thumb_metrics(track, max_scroll, offset).unwrap();
                assert!(metrics.thumb_height > 0.0);
                assert!(metrics.thumb_height <= track + 1e-3);
                assert!(metrics.thumb_top >= 0.0);
                assert!(
                    metrics.thumb_top + metrics.thumb_height <= track + 1e-3,
                    "overflow: track={track}, offset={offset}, metrics={metrics:?}"
                );
            }
        }
    }

    #[test]
    fn drag_offset_clamps_and_keeps_grab_offset() {
        // 轨道 [0, 200]，滑块高 80，可移动范围 120，最大滚动 300。
        approx(
            scroll_offset_for_drag(0.0, 200.0, 300.0, 80.0, 10.0, 10.0),
            0.0,
        );
        approx(
            scroll_offset_for_drag(0.0, 200.0, 300.0, 80.0, 130.0, 10.0),
            300.0,
        );
        approx(
            scroll_offset_for_drag(0.0, 200.0, 300.0, 80.0, 70.0, 10.0),
            150.0,
        );

        // 抓取偏移 20：指针位于 y=50 时滑块顶部应为 30。
        approx(
            scroll_offset_for_drag(0.0, 200.0, 300.0, 80.0, 50.0, 20.0),
            75.0,
        );

        // 拖出轨道或越界时仍夹紧在端点。
        approx(
            scroll_offset_for_drag(0.0, 200.0, 300.0, 80.0, -500.0, 20.0),
            0.0,
        );
        approx(
            scroll_offset_for_drag(0.0, 200.0, 300.0, 80.0, 5_000.0, 20.0),
            300.0,
        );

        // 无滚动空间或滑块占满轨道时返回 0，避免除零与溢出。
        approx(
            scroll_offset_for_drag(0.0, 200.0, 0.0, 80.0, 50.0, 20.0),
            0.0,
        );
        approx(
            scroll_offset_for_drag(0.0, 20.0, 300.0, 20.0, 50.0, 20.0),
            0.0,
        );
    }

    #[test]
    fn track_click_centers_thumb_and_clamps() {
        approx(
            scroll_offset_for_track_click(0.0, 200.0, 300.0, 80.0, 40.0),
            0.0,
        );
        approx(
            scroll_offset_for_track_click(0.0, 200.0, 300.0, 80.0, 100.0),
            150.0,
        );
        approx(
            scroll_offset_for_track_click(0.0, 200.0, 300.0, 80.0, 199.0),
            300.0,
        );
        approx(
            scroll_offset_for_track_click(50.0, 200.0, 300.0, 80.0, 150.0),
            150.0,
        );
    }

    #[test]
    fn colors_follow_theme_and_contrast() {
        let theme = Theme {
            panel: 0,
            card: 0,
            input: 0,
            text: 0x11223344,
            code: 0,
            accent: 0,
        };
        assert_eq!(thumb_color(theme, false, false, false), THUMB_LIGHT);
        assert_eq!(thumb_color(theme, true, false, false), THUMB_DARK);
        assert_eq!(thumb_color(theme, false, false, true), THUMB_LIGHT_ACTIVE);
        assert_eq!(thumb_color(theme, true, false, true), THUMB_DARK_ACTIVE);
        assert_ne!(THUMB_LIGHT, THUMB_LIGHT_ACTIVE);
        assert_ne!(THUMB_DARK, THUMB_DARK_ACTIVE);
        assert_eq!(thumb_color(theme, false, true, false), theme.text);
        assert_eq!(thumb_color(theme, true, true, false), theme.text);
        assert_eq!(thumb_color(theme, true, true, true), theme.text);
        assert_eq!(THUMB_LIGHT, 0xB4B8CBFF);
        assert_eq!(THUMB_DARK, 0x5E627CFF);
        assert_eq!(TRACK_WIDTH, 6.0);
        approx(thumb_draw_width(), 4.0);
        assert!(thumb_draw_width() < TRACK_WIDTH);
        assert_eq!(THUMB_RADIUS, 2.0);
    }

    #[test]
    fn end_predicate_critical_values_and_no_space() {
        // 最大偏移 300px 时，容差边界为 299.5px。
        assert!(is_at_scroll_end(299.5, 300.0, 120.0));
        assert!(!is_at_scroll_end(299.49, 300.0, 120.0));
        assert!(is_at_scroll_end(300.0, 300.0, 120.0));
        assert!(is_at_scroll_end(450.0, 300.0, 120.0));

        // 零滚动空间或轨道无可移动空间时不得判定为终点。
        assert!(!is_at_scroll_end(0.0, 0.0, 120.0));
        assert!(!is_at_scroll_end(300.0, 300.0, 0.0));
        assert!(!is_at_scroll_end(300.0, 300.0, -1.0));
        assert!(!is_at_scroll_end(300.0, -5.0, 120.0));

        // 过小轨道下滑块零溢出，同时不会误触终点。
        let tiny = thumb_metrics(20.0, 300.0, 300.0).unwrap();
        assert!(tiny.thumb_top + tiny.thumb_height <= 20.0 + 1e-3);
        assert!(!is_at_scroll_end(300.0, 300.0, 20.0 - tiny.thumb_height));
    }

    #[test]
    fn drag_at_end_flag_sets_and_resets() {
        let dragging = DragState {
            active: true,
            grab_offset: 12.0,
            at_end: false,
        };
        let at_end = update_drag_at_end(dragging, 300.0, 300.0, 120.0);
        assert!(at_end.active);
        approx(at_end.grab_offset, 12.0);
        assert!(at_end.at_end);

        let boundary = update_drag_at_end(at_end, 299.5, 300.0, 120.0);
        assert!(boundary.at_end);
        let before_boundary = update_drag_at_end(boundary, 299.49, 300.0, 120.0);
        assert!(!before_boundary.at_end);

        // 离开底部后终点标志复位，拖动态与抓取偏移保持不变。
        let away = update_drag_at_end(boundary, 150.0, 300.0, 120.0);
        assert!(!away.at_end);
        assert!(away.active);
        approx(away.grab_offset, 12.0);

        // 无轨道空间时即使目标达到最大偏移也不置位。
        let no_space = update_drag_at_end(at_end, 300.0, 300.0, 0.0);
        assert!(!no_space.at_end);
    }
}
