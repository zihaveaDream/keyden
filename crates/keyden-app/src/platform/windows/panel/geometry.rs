//! 面板原生几何：指示线投影、裁剪过渡与外框校正，仅做整数物理像素运算。

use super::types::{DockEdge, IndicatorLayout, MonitorInfo};
use crate::platform::windows::placement::Rect;

/// 支持旧细线样式，默认采用完整手柄。
pub const MIN_INDICATOR_LOGICAL_THICKNESS: u32 = 2;
pub const MAX_INDICATOR_LOGICAL_THICKNESS: u32 =
    crate::platform::windows::placement::INDICATOR_LOGICAL_PIXELS;

/// 按显示器 DPI 将逻辑厚度换算为物理像素。
pub fn indicator_thickness_px(dpi: u32, logical_px: u32) -> i32 {
    let logical = logical_px.clamp(
        MIN_INDICATOR_LOGICAL_THICKNESS,
        MAX_INDICATOR_LOGICAL_THICKNESS,
    );
    if dpi == 0 {
        return logical as i32;
    }
    let physical = (u64::from(logical) * u64::from(dpi) + 48) / 96;
    i32::try_from(physical.max(1)).unwrap_or(i32::MAX)
}

/// 计算指示线物理矩形：仅沿原窗口外框在停靠边的投影范围，并裁剪到工作区内。
///
/// 返回 `(rect, thickness_px)`；投影退化或完全在工作区之外时返回 `None`。
pub fn indicator_rect(
    edge: DockEdge,
    outer: Rect,
    monitor: &MonitorInfo,
    logical_thickness: u32,
) -> Option<(Rect, i32)> {
    if monitor.dpi == 0 {
        return None;
    }
    let work = monitor.work;
    if work.right <= work.left || work.bottom <= work.top {
        return None;
    }
    if outer.right <= outer.left || outer.bottom <= outer.top {
        return None;
    }
    let thickness = indicator_thickness_px(monitor.dpi, logical_thickness);
    if thickness <= 0 {
        return None;
    }

    let (left, top, right, bottom) = match edge {
        DockEdge::Top => {
            let left = outer.left.max(work.left);
            let right = outer.right.min(work.right);
            if right <= left {
                return None;
            }
            let strip_top = outer.top;
            let strip_bottom = strip_top.saturating_add(thickness);
            let top = strip_top.max(work.top);
            let bottom = strip_bottom.min(work.bottom);
            if bottom <= top {
                return None;
            }
            (left, top, right, bottom)
        }
        DockEdge::Left => {
            let top = outer.top.max(work.top);
            let bottom = outer.bottom.min(work.bottom);
            if bottom <= top {
                return None;
            }
            let strip_left = outer.left;
            let strip_right = strip_left.saturating_add(thickness);
            let left = strip_left.max(work.left);
            let right = strip_right.min(work.right);
            if right <= left {
                return None;
            }
            (left, top, right, bottom)
        }
        DockEdge::Right => {
            let top = outer.top.max(work.top);
            let bottom = outer.bottom.min(work.bottom);
            if bottom <= top {
                return None;
            }
            let strip_right = outer.right;
            let strip_left = strip_right.saturating_sub(thickness);
            let left = strip_left.max(work.left);
            let right = strip_right.min(work.right);
            if right <= left {
                return None;
            }
            (left, top, right, bottom)
        }
    };

    Some((
        Rect {
            left,
            top,
            right,
            bottom,
        },
        thickness,
    ))
}

/// 移动预览和最终松手复用同一吸附算法，预览不限制跨屏拖动。
pub(super) fn snap_preview(
    outer: Rect,
    monitor: &MonitorInfo,
    dock: Option<DockEdge>,
    thickness: u32,
) -> Option<IndicatorLayout> {
    let target = crate::platform::windows::placement::resolve_drag(
        monitor.work,
        outer,
        dock.map(Into::into),
        monitor.dpi,
    )?;
    indicator_layout(target.dock?.into(), target.rect, monitor, thickness)
}

/// 构造指示线完整布局。
pub fn indicator_layout(
    edge: DockEdge,
    outer: Rect,
    monitor: &MonitorInfo,
    logical_thickness: u32,
) -> Option<IndicatorLayout> {
    let (rect, thickness_px) = indicator_rect(edge, outer, monitor, logical_thickness)?;
    let rect = crate::platform::windows::placement::center_indicator(
        rect,
        edge == DockEdge::Top,
        monitor.dpi,
    );
    Some(IndicatorLayout {
        edge,
        rect,
        thickness_px,
        dpi: monitor.dpi,
        monitor_id: monitor.id.clone(),
    })
}

/// 把矩形夹紧到 bounds 内；退化时返回位于边界上的零面积矩形而非 None。
pub fn clamp_rect_within(rect: Rect, bounds: Rect) -> Rect {
    let left = rect.left.clamp(bounds.left, bounds.right);
    let right = rect.right.clamp(bounds.left, bounds.right).max(left);
    let top = rect.top.clamp(bounds.top, bounds.bottom);
    let bottom = rect.bottom.clamp(bounds.top, bounds.bottom).max(top);
    Rect {
        left,
        top,
        right,
        bottom,
    }
}

/// 过渡裁剪矩形：progress 在 0..=1，0 为沿停靠边零面积，1 为目标外框。
///
/// 结果始终裁剪到目标显示器完整外框内，避免邻屏露出窗口内容。
pub fn reveal_clip(edge: DockEdge, outer: Rect, monitor_bounds: Rect, progress: f32) -> Rect {
    let p = if progress.is_nan() {
        0.0
    } else {
        progress.clamp(0.0, 1.0)
    };
    let width = i64::from(outer.right) - i64::from(outer.left);
    let height = i64::from(outer.bottom) - i64::from(outer.top);
    if width <= 0 || height <= 0 {
        return clamp_rect_within(
            Rect {
                left: outer.left,
                top: outer.top,
                right: outer.left,
                bottom: outer.top,
            },
            monitor_bounds,
        );
    }
    let scaled_w = ((width as f64) * f64::from(p)).round() as i64;
    let scaled_h = ((height as f64) * f64::from(p)).round() as i64;
    let mut raw = match edge {
        DockEdge::Top => Rect {
            left: outer.left,
            top: outer.top,
            right: outer.right,
            bottom: i32::try_from(i64::from(outer.top) + scaled_h).unwrap_or(outer.bottom),
        },
        DockEdge::Left => Rect {
            left: outer.left,
            top: outer.top,
            right: i32::try_from(i64::from(outer.left) + scaled_w).unwrap_or(outer.right),
            bottom: outer.bottom,
        },
        DockEdge::Right => Rect {
            left: i32::try_from(i64::from(outer.right) - scaled_w).unwrap_or(outer.left),
            top: outer.top,
            right: outer.right,
            bottom: outer.bottom,
        },
    };
    raw = clamp_rect_within(raw, monitor_bounds);
    raw
}

/// 根据目标客户区、当前外框/客户区与实际客户区原点，校正外框位置与尺寸。
///
/// 等价于原 `show` 中的一次有界外框校正，便于纯函数测试与复用。
pub fn correct_outer_for_client(
    target_client: Rect,
    outer: Rect,
    client: Rect,
    client_origin: (i32, i32),
) -> Option<Rect> {
    let target_width = i64::from(target_client.right) - i64::from(target_client.left);
    let target_height = i64::from(target_client.bottom) - i64::from(target_client.top);
    let actual_width = i64::from(client.right) - i64::from(client.left);
    let actual_height = i64::from(client.bottom) - i64::from(client.top);
    let current_width = i64::from(outer.right) - i64::from(outer.left);
    let current_height = i64::from(outer.bottom) - i64::from(outer.top);
    if target_width <= 0
        || target_height <= 0
        || actual_width <= 0
        || actual_height <= 0
        || current_width <= 0
        || current_height <= 0
    {
        return None;
    }

    let width_error = target_width - actual_width;
    let height_error = target_height - actual_height;
    let left_error = i64::from(target_client.left) - i64::from(client_origin.0);
    let top_error = i64::from(target_client.top) - i64::from(client_origin.1);

    let new_left = i64::from(outer.left) + left_error;
    let new_top = i64::from(outer.top) + top_error;
    let new_width = current_width + width_error;
    let new_height = current_height + height_error;
    if new_width <= 0 || new_height <= 0 {
        return None;
    }
    Some(Rect {
        left: i32::try_from(new_left).ok()?,
        top: i32::try_from(new_top).ok()?,
        right: i32::try_from(new_left.checked_add(new_width)?).ok()?,
        bottom: i32::try_from(new_top.checked_add(new_height)?).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::windows::panel::types::MonitorId;

    fn monitor() -> MonitorInfo {
        MonitorInfo {
            id: MonitorId(r"\\.\DISPLAY1".to_owned()),
            bounds: Rect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            work: Rect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            },
            dpi: 96,
            primary: true,
        }
    }

    #[test]
    fn 手柄厚度随目标屏缩放并兼容旧细线() {
        assert_eq!(indicator_thickness_px(96, 2), 2);
        assert_eq!(indicator_thickness_px(96, 3), 3);
        assert_eq!(indicator_thickness_px(144, 2), 3);
        assert_eq!(indicator_thickness_px(192, 2), 4);
        assert_eq!(indicator_thickness_px(0, 2), 2);
        // 旧细线可继续使用，最大厚度为手柄默认尺寸。
        assert_eq!(indicator_thickness_px(96, 1), 2);
        assert_eq!(indicator_thickness_px(96, 13), 12);
        assert_eq!(indicator_thickness_px(144, 12), 18);
        assert_eq!(indicator_thickness_px(192, 12), 24);
    }

    #[test]
    fn preview_is_centered_and_respects_snap_detach_and_bottom() {
        let mut mon = monitor();
        let mut outer = Rect {
            left: 10,
            top: 120,
            right: 350,
            bottom: 680,
        };
        let preview = snap_preview(outer, &mon, None, 12).unwrap();
        assert_eq!(preview.edge, DockEdge::Left);
        assert_eq!(
            preview.rect,
            Rect {
                left: 0,
                top: 328,
                right: 12,
                bottom: 472
            }
        );
        outer.left += 5;
        outer.right += 5;
        assert!(snap_preview(outer, &mon, None, 12).is_none());
        assert_eq!(
            snap_preview(outer, &mon, Some(DockEdge::Left), 12),
            Some(preview)
        );
        mon.dpi = 144;
        let top = snap_preview(
            Rect {
                left: 300,
                top: 4,
                right: 810,
                bottom: 844,
            },
            &mon,
            None,
            12,
        )
        .unwrap();
        assert_eq!(
            top.rect,
            Rect {
                left: 447,
                top: 0,
                right: 663,
                bottom: 18
            }
        );
        assert!(snap_preview(
            Rect {
                left: 300,
                top: 502,
                right: 810,
                bottom: 1062
            },
            &mon,
            None,
            12
        )
        .is_none());
    }

    #[test]
    fn 指示线仅覆盖原窗口沿边投影并避开任务栏() {
        let mon = monitor();
        let outer = Rect {
            left: 100,
            top: 0,
            right: 500,
            bottom: 560,
        };
        let (rect, thickness) = indicator_rect(DockEdge::Top, outer, &mon, 2).expect("top");
        assert_eq!(thickness, 2);
        assert_eq!(
            rect,
            Rect {
                left: 100,
                top: 0,
                right: 500,
                bottom: 2
            }
        );

        let outer_left = Rect {
            left: 0,
            top: 120,
            right: 340,
            bottom: 680,
        };
        let (rect, _) = indicator_rect(DockEdge::Left, outer_left, &mon, 2).expect("left");
        assert_eq!(
            rect,
            Rect {
                left: 0,
                top: 120,
                right: 2,
                bottom: 680
            }
        );

        let outer_right = Rect {
            left: 1580,
            top: 120,
            right: 1920,
            bottom: 680,
        };
        let (rect, _) = indicator_rect(DockEdge::Right, outer_right, &mon, 2).expect("right");
        assert_eq!(
            rect,
            Rect {
                left: 1918,
                top: 120,
                right: 1920,
                bottom: 680
            }
        );
    }

    #[test]
    fn 指示线裁剪到工作区并避开底部任务栏与邻屏() {
        let mon = monitor();
        // 窗口下半部超出工作区底边，指示线仍必须留在工作区。
        let outer = Rect {
            left: 1580,
            top: 700,
            right: 1920,
            bottom: 1300,
        };
        let (rect, _) = indicator_rect(DockEdge::Right, outer, &mon, 2).expect("right");
        assert_eq!(
            rect,
            Rect {
                left: 1918,
                top: 700,
                right: 1920,
                bottom: 1040
            }
        );
        // 完全位于工作区外的投影返回 None，不生成悬停命中区域。
        let outside = Rect {
            left: 2000,
            top: 0,
            right: 2300,
            bottom: 560,
        };
        assert_eq!(indicator_rect(DockEdge::Top, outside, &mon, 2), None);
        assert_eq!(indicator_rect(DockEdge::Left, outside, &mon, 2), None);
        // 无效显示器或外框。
        let bad_monitor = MonitorInfo { dpi: 0, ..mon };
        assert_eq!(indicator_rect(DockEdge::Top, outer, &bad_monitor, 2), None);
    }

    #[test]
    fn 过渡裁剪从边缘展开并限制在目标显示器内() {
        let bounds = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let outer = Rect {
            left: 100,
            top: 100,
            right: 440,
            bottom: 660,
        };
        assert_eq!(reveal_clip(DockEdge::Top, outer, bounds, 0.0).bottom, 100);
        assert_eq!(reveal_clip(DockEdge::Top, outer, bounds, 0.5).bottom, 380);
        assert_eq!(reveal_clip(DockEdge::Top, outer, bounds, 1.0), outer);

        assert_eq!(reveal_clip(DockEdge::Left, outer, bounds, 0.0).right, 100);
        assert_eq!(reveal_clip(DockEdge::Left, outer, bounds, 0.5).right, 270);
        assert_eq!(reveal_clip(DockEdge::Left, outer, bounds, 1.0), outer);

        assert_eq!(reveal_clip(DockEdge::Right, outer, bounds, 0.0).left, 440);
        assert_eq!(reveal_clip(DockEdge::Right, outer, bounds, 0.5).left, 270);
        assert_eq!(reveal_clip(DockEdge::Right, outer, bounds, 1.0), outer);

        // 外框部分跨到邻屏时，过渡裁剪必须截在目标显示器边界内。
        let crossing = Rect {
            left: 1700,
            top: 100,
            right: 2100,
            bottom: 600,
        };
        let clipped = reveal_clip(DockEdge::Left, crossing, bounds, 1.0);
        assert_eq!(clipped.right, 1920);
        let zero = reveal_clip(DockEdge::Left, crossing, bounds, 0.0);
        assert_eq!(zero.right, zero.left);
    }

    #[test]
    fn 外框校正等价于原显示逻辑() {
        let target = Rect {
            left: 100,
            top: 100,
            right: 440,
            bottom: 660,
        };
        let outer = Rect {
            left: 90,
            top: 80,
            right: 444,
            bottom: 654,
        };
        let client = Rect {
            left: 0,
            top: 0,
            right: 340,
            bottom: 560,
        };
        let corrected =
            correct_outer_for_client(target, outer, client, (98, 93)).expect("corrected");
        assert_eq!(
            corrected,
            Rect {
                left: 92,
                top: 87,
                right: 446,
                bottom: 661
            }
        );
        // 已对齐时不改变外框。
        let aligned = correct_outer_for_client(target, target, client, (target.left, target.top))
            .expect("aligned");
        assert_eq!(aligned, target);
        // 无效输入。
        assert_eq!(
            correct_outer_for_client(
                Rect {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0
                },
                outer,
                client,
                (0, 0)
            ),
            None
        );
        assert_eq!(
            correct_outer_for_client(
                target,
                outer,
                Rect {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0
                },
                (0, 0)
            ),
            None
        );
        assert_eq!(
            correct_outer_for_client(target, outer, client, (i32::MIN, i32::MIN)),
            None
        );
    }
}
