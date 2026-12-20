//! 多屏窗口位置、停靠吸附与边缘指示线的纯几何计算。
//!
//! 所有输入输出均为物理像素（允许负坐标），右、下边界为开区间；逻辑阈值按
//! 目标屏 DPI 换算。模块不调用任何 Win32 API，显示器工作区、指针、最终外框
//! 与触发点均由原生边界采集。

use crate::services::preferences::{DockEdge, WindowPositionRecord};

use super::{place, Rect};

/// 拖动进入边缘并触发吸附的逻辑像素距离。
pub const SNAP_LOGICAL_PIXELS: u32 = 10;
/// 已停靠窗口拖离原边并解除吸附的逻辑像素回差。
pub const DETACH_LOGICAL_PIXELS: u32 = 16;
/// 手柄厚度和最大长度均按目标屏 DPI 换算。
pub const INDICATOR_LOGICAL_PIXELS: u32 = 12;
const HANDLE_LENGTH: u32 = 144;

/// 在已裁剪到工作区的窗口投影内居中，短边投影不再扩展。
pub(crate) fn center_indicator(mut rect: Rect, horizontal: bool, dpi: u32) -> Rect {
    let (start, end) = if horizontal {
        (&mut rect.left, &mut rect.right)
    } else {
        (&mut rect.top, &mut rect.bottom)
    };
    let available = i64::from(*end) - i64::from(*start);
    let length = i64::from(scale_length(HANDLE_LENGTH, dpi).unwrap_or(1));
    if available > length {
        *start = (i64::from(*start) + (available - length) / 2) as i32;
        *end = (i64::from(*start) + length) as i32;
    }
    rect
}

/// 物理像素点。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

/// 原生边界提供的单个显示器工作区输入。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorWorkArea {
    /// Windows 显示器设备标识，用于跨进程恢复与断开检测。
    pub device_id: String,
    /// 排除任务栏后的可用工作区。
    pub work: Rect,
    /// 目标显示器有效 DPI。
    pub dpi: u32,
    /// 是否主显示器。
    pub primary: bool,
}

/// 默认定位结果：目标外框（沿用既有 `place` 语义）与命中的显示器索引。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorPlacement {
    pub rect: Rect,
    pub monitor_index: usize,
}

/// 相对目标工作区的归一化位置，取值限制在 0–1。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NormalizedPosition {
    pub x: f64,
    pub y: f64,
}

/// 恢复位置结果；`used_fallback` 为真时原显示器已断开，调用方不得回写记录。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestoredPlacement {
    pub rect: Rect,
    pub monitor_index: usize,
    pub used_fallback: bool,
}

/// 停靠吸附结果：吸附边、吸附后的最终外框与到该边的物理像素距离。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DockSnap {
    pub edge: DockEdge,
    pub rect: Rect,
    pub distance: i64,
}

/// 拖动过程或松手后的落点结果；`dock` 为 `None` 表示自由位置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DragOutcome {
    pub dock: Option<DockEdge>,
    pub rect: Rect,
}

/// 隐藏停靠面板时的指示线与命中区域；触发区严格限制在指示线线段内。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DockIndicator {
    pub edge: DockEdge,
    pub indicator: Rect,
    pub trigger: Rect,
}

fn rect_width(rect: Rect) -> i64 {
    rect.right as i64 - rect.left as i64
}

fn rect_height(rect: Rect) -> i64 {
    rect.bottom as i64 - rect.top as i64
}

fn valid_rect(rect: Rect) -> bool {
    rect_width(rect) > 0 && rect_height(rect) > 0
}

/// 按与默认定位一致的四舍五入规则把逻辑长度换算为物理像素，至少为 1。
/// DPI 为 0 时返回 `None`。
pub fn scale_length(logical: u32, dpi: u32) -> Option<u32> {
    if dpi == 0 {
        return None;
    }
    let scaled = (logical as u64 * dpi as u64 + 48) / 96;
    Some(scaled.max(1) as u32)
}

fn valid_icon(icon: Option<Rect>) -> Option<Rect> {
    icon.filter(|rect| valid_rect(*rect))
}

/// 返回包含指针的工作区索引；不在任何工作区时取最近工作区。
pub fn monitor_at_point(monitors: &[MonitorWorkArea], point: Point) -> Option<usize> {
    if monitors.is_empty() {
        return None;
    }
    let px = point.x as i64;
    let py = point.y as i64;
    if let Some(index) = monitors.iter().position(|monitor| {
        px >= monitor.work.left as i64
            && px < monitor.work.right as i64
            && py >= monitor.work.top as i64
            && py < monitor.work.bottom as i64
    }) {
        return Some(index);
    }
    let mut best: Option<(usize, i128)> = None;
    for (index, monitor) in monitors.iter().enumerate() {
        let left = monitor.work.left as i64;
        let top = monitor.work.top as i64;
        let right = monitor.work.right as i64;
        let bottom = monitor.work.bottom as i64;
        let dx = if px < left {
            left - px
        } else if px >= right {
            px - (right - 1)
        } else {
            0
        };
        let dy = if py < top {
            top - py
        } else if py >= bottom {
            py - (bottom - 1)
        } else {
            0
        };
        let distance = dx as i128 * dx as i128 + dy as i128 * dy as i128;
        if best.is_none_or(|(_, best_distance)| distance < best_distance) {
            best = Some((index, distance));
        }
    }
    best.map(|(index, _)| index)
}

/// 图标有效时取图标中心最近工作区；否则取触发点所在工作区；再回退主屏，
/// 最后回退列表首项。空列表返回 `None`。
fn fallback_monitor_index(
    monitors: &[MonitorWorkArea],
    icon: Option<Rect>,
    trigger: Option<Point>,
) -> Option<usize> {
    if monitors.is_empty() {
        return None;
    }
    if let Some(icon) = valid_icon(icon) {
        let center = Point {
            x: ((icon.left as i64 + icon.right as i64) / 2) as i32,
            y: ((icon.top as i64 + icon.bottom as i64) / 2) as i32,
        };
        if let Some(index) = monitor_at_point(monitors, center) {
            return Some(index);
        }
    }
    if let Some(trigger) = trigger {
        if let Some(index) = monitor_at_point(monitors, trigger) {
            return Some(index);
        }
    }
    monitors
        .iter()
        .position(|monitor| monitor.primary)
        .or(if monitors.is_empty() { None } else { Some(0) })
}

/// 默认定位：保留既有 `place` 行为，仅补充显示器选择。
///
/// 图标矩形可用时选择其所在（最近）工作区；图标矩形不可用时优先选择触发点
/// 附近工作区，再回退主屏。无可用显示器或输入无效时返回 `None`。
pub fn place_default(
    monitors: &[MonitorWorkArea],
    icon: Option<Rect>,
    trigger: Option<Point>,
    logical: (u32, u32),
) -> Option<MonitorPlacement> {
    let monitor_index = fallback_monitor_index(monitors, icon, trigger)?;
    let monitor = &monitors[monitor_index];
    let rect = place(monitor.work, icon, logical, monitor.dpi)?;
    Some(MonitorPlacement {
        rect,
        monitor_index,
    })
}

/// 把最终外框按目标工作区的剩余可移动范围归一化为 0–1 比例。
///
/// 可移动宽度/高度下限为零；分母为零时比例取零。工作区或外框无效返回 `None`。
pub fn normalize_outer(work: Rect, outer: Rect) -> Option<NormalizedPosition> {
    if !valid_rect(work) || !valid_rect(outer) {
        return None;
    }
    let movable_w = (rect_width(work) - rect_width(outer)).max(0);
    let movable_h = (rect_height(work) - rect_height(outer)).max(0);
    let x = if movable_w == 0 {
        0.0
    } else {
        ((outer.left as i64 - work.left as i64) as f64 / movable_w as f64).clamp(0.0, 1.0)
    };
    let y = if movable_h == 0 {
        0.0
    } else {
        ((outer.top as i64 - work.top as i64) as f64 / movable_h as f64).clamp(0.0, 1.0)
    };
    Some(NormalizedPosition { x, y })
}

fn scaled_offset(ratio: f64, range: i64) -> i64 {
    if range <= 0 {
        return 0;
    }
    let ratio = if ratio.is_finite() {
        ratio.clamp(0.0, 1.0)
    } else {
        0.0
    };
    ((ratio * range as f64).round() as i64).clamp(0, range)
}

/// 把外框尺寸限制在工作区内并夹紧左上角，超出工作区的尺寸收缩到工作区。
pub fn clamp_to_work(work: Rect, outer: Rect) -> Option<Rect> {
    if !valid_rect(work) || !valid_rect(outer) {
        return None;
    }
    let width = rect_width(outer).min(rect_width(work));
    let height = rect_height(outer).min(rect_height(work));
    let max_left = work.right as i64 - width;
    let max_top = work.bottom as i64 - height;
    let left = (outer.left as i64).clamp(work.left as i64, max_left);
    let top = (outer.top as i64).clamp(work.top as i64, max_top);
    Some(Rect {
        left: left as i32,
        top: top as i32,
        right: (left + width) as i32,
        bottom: (top + height) as i32,
    })
}

fn docked_rect(work: Rect, outer: Rect, edge: DockEdge) -> Option<Rect> {
    if !valid_rect(work) || !valid_rect(outer) {
        return None;
    }
    let width = rect_width(outer).min(rect_width(work));
    let height = rect_height(outer).min(rect_height(work));
    let max_left = work.right as i64 - width;
    let max_top = work.bottom as i64 - height;
    let (left, top) = match edge {
        DockEdge::Top => (
            (outer.left as i64).clamp(work.left as i64, max_left),
            work.top as i64,
        ),
        DockEdge::Left => (
            work.left as i64,
            (outer.top as i64).clamp(work.top as i64, max_top),
        ),
        DockEdge::Right => (
            work.right as i64 - width,
            (outer.top as i64).clamp(work.top as i64, max_top),
        ),
    };
    Some(Rect {
        left: left as i32,
        top: top as i32,
        right: (left + width) as i32,
        bottom: (top + height) as i32,
    })
}

/// 按新工作区反算最终外框；停靠边固定法向坐标，只恢复沿边偏移。
///
/// 外框尺寸先按工作区裁剪，比例舍入到最近物理像素后夹紧可用范围。
/// 工作区或尺寸无效返回 `None`。
pub fn restore_outer(
    work: Rect,
    outer_size: (u32, u32),
    position: &NormalizedPosition,
    dock: Option<DockEdge>,
) -> Option<Rect> {
    if !valid_rect(work) || outer_size.0 == 0 || outer_size.1 == 0 {
        return None;
    }
    let requested = Rect {
        left: work.left,
        top: work.top,
        right: (work.left as i64 + outer_size.0 as i64).min(i32::MAX as i64) as i32,
        bottom: (work.top as i64 + outer_size.1 as i64).min(i32::MAX as i64) as i32,
    };
    let clamped = clamp_to_work(work, requested)?;
    let width = rect_width(clamped);
    let height = rect_height(clamped);
    let movable_w = (rect_width(work) - width).max(0);
    let movable_h = (rect_height(work) - height).max(0);
    let offset_x = scaled_offset(position.x, movable_w);
    let offset_y = scaled_offset(position.y, movable_h);
    let (left, top) = match dock {
        None => (work.left as i64 + offset_x, work.top as i64 + offset_y),
        Some(DockEdge::Top) => (work.left as i64 + offset_x, work.top as i64),
        Some(DockEdge::Left) => (work.left as i64, work.top as i64 + offset_y),
        Some(DockEdge::Right) => (work.right as i64 - width, work.top as i64 + offset_y),
    };
    let max_left = work.right as i64 - width;
    let max_top = work.bottom as i64 - height;
    let left = left.clamp(work.left as i64, max_left);
    let top = top.clamp(work.top as i64, max_top);
    Some(Rect {
        left: left as i32,
        top: top as i32,
        right: (left + width) as i32,
        bottom: (top + height) as i32,
    })
}

/// 恢复私有位置记录。原显示器仍在时按记录恢复；已断开时临时回退到托盘屏、
/// 触发点所在屏或主屏，并标记 `used_fallback` 供调用方保留原记录。
pub fn restore_position(
    monitors: &[MonitorWorkArea],
    record: &WindowPositionRecord,
    icon: Option<Rect>,
    trigger: Option<Point>,
    outer_size: (u32, u32),
) -> Option<RestoredPlacement> {
    if monitors.is_empty() {
        return None;
    }
    let position = NormalizedPosition {
        x: record.x,
        y: record.y,
    };
    if let Some(monitor_index) = monitors
        .iter()
        .position(|monitor| monitor.device_id == record.monitor)
    {
        let rect = restore_outer(
            monitors[monitor_index].work,
            outer_size,
            &position,
            record.dock,
        )?;
        return Some(RestoredPlacement {
            rect,
            monitor_index,
            used_fallback: false,
        });
    }
    let monitor_index = fallback_monitor_index(monitors, icon, trigger)?;
    let rect = restore_outer(
        monitors[monitor_index].work,
        outer_size,
        &position,
        record.dock,
    )?;
    Some(RestoredPlacement {
        rect,
        monitor_index,
        used_fallback: true,
    })
}

/// 由最终外框、目标显示器工作区与停靠边生成待持久化记录。
pub fn capture_position(
    monitor: &MonitorWorkArea,
    outer: Rect,
    dock: Option<DockEdge>,
) -> Option<WindowPositionRecord> {
    let normalized = normalize_outer(monitor.work, outer)?;
    WindowPositionRecord::new(monitor.device_id.clone(), normalized.x, normalized.y, dock).ok()
}

/// 计算拖动落点的边缘吸附。仅上、左、右可停靠，底边不参与。
///
/// 外框在工作区边内侧且距边不超过 10 逻辑像素，或已越过工作区上/左/右边
/// （有符号偏移 `<= 阈值`）时命中该边；松手时由调用方应用该结果，不得在
/// 中途用目标屏边界限制窗口穿过显示器接缝。角落同时命中多边时以绝对偏移
/// 取最近边；同距优先保留 `original` 原边，其次按上、左、右顺序。
pub fn snap_to_dock(
    work: Rect,
    outer: Rect,
    dpi: u32,
    original: Option<DockEdge>,
) -> Option<DockSnap> {
    if !valid_rect(work) || !valid_rect(outer) {
        return None;
    }
    let threshold = i64::from(scale_length(SNAP_LOGICAL_PIXELS, dpi)?);
    let delta_top = outer.top as i64 - work.top as i64;
    let delta_left = outer.left as i64 - work.left as i64;
    let delta_right = work.right as i64 - outer.right as i64;
    let mut candidates: [(Option<DockEdge>, i64); 3] =
        [(None, i64::MAX), (None, i64::MAX), (None, i64::MAX)];
    // 负偏移表示外框越过该边：高速拖动或跨屏落点松手时同样吸附到该边。
    if delta_top <= threshold {
        candidates[0] = (Some(DockEdge::Top), delta_top.abs());
    }
    if delta_left <= threshold {
        candidates[1] = (Some(DockEdge::Left), delta_left.abs());
    }
    if delta_right <= threshold {
        candidates[2] = (Some(DockEdge::Right), delta_right.abs());
    }
    let best_distance = candidates
        .iter()
        .filter_map(|(edge, distance)| edge.map(|_| *distance))
        .min()?;
    // 同距时先看原边，再按 上、左、右 的固定顺序。
    let mut chosen = None;
    if let Some(original) = original {
        if candidates
            .iter()
            .any(|(edge, distance)| *edge == Some(original) && *distance == best_distance)
        {
            chosen = Some(original);
        }
    }
    if chosen.is_none() {
        chosen = candidates
            .iter()
            .find(|(edge, distance)| edge.is_some() && *distance == best_distance)
            .and_then(|(edge, _)| *edge);
    }
    let edge = chosen?;
    let rect = docked_rect(work, outer, edge)?;
    Some(DockSnap {
        edge,
        rect,
        distance: best_distance,
    })
}

/// 计算松手落点（也可用于同屏拖动预览）。
///
/// 已停靠窗口沿法向拖离原边不超过 16 逻辑像素时保持原停靠边并吸附；超过后
/// 解除吸附，再按 10 逻辑像素阈值或越界边判断新停靠边或自由位置。目标屏由
/// 指针选定，越界框在松手时吸附到对应上/左/右边；拖动中途不得用该结果阻止
/// 指针穿越显示器接缝。底边只做越界裁剪。工作区、外框无效或 DPI 为零时
/// 返回 `None`。
pub fn resolve_drag(
    work: Rect,
    outer: Rect,
    current_dock: Option<DockEdge>,
    dpi: u32,
) -> Option<DragOutcome> {
    if !valid_rect(work) || !valid_rect(outer) || dpi == 0 {
        return None;
    }
    if let Some(edge) = current_dock {
        let detach_limit = i64::from(scale_length(DETACH_LOGICAL_PIXELS, dpi)?);
        let displacement = match edge {
            DockEdge::Top => outer.top as i64 - work.top as i64,
            DockEdge::Left => outer.left as i64 - work.left as i64,
            DockEdge::Right => work.right as i64 - outer.right as i64,
        };
        if displacement <= detach_limit {
            let rect = docked_rect(work, outer, edge)?;
            return Some(DragOutcome {
                dock: Some(edge),
                rect,
            });
        }
    }
    if let Some(snap) = snap_to_dock(work, outer, dpi, current_dock) {
        return Some(DragOutcome {
            dock: Some(snap.edge),
            rect: snap.rect,
        });
    }
    let rect = clamp_to_work(work, outer)?;
    Some(DragOutcome { dock: None, rect })
}

/// 计算隐藏停靠面板时的指示线与命中区域。
///
/// 触发区与手柄一致，居中显示在窗口沿边投影内。输入无效或 DPI 为零时返回 `None`。
pub fn dock_indicator(
    work: Rect,
    window_outer: Rect,
    edge: DockEdge,
    dpi: u32,
) -> Option<DockIndicator> {
    if !valid_rect(work) || !valid_rect(window_outer) {
        return None;
    }
    let thickness = i64::from(scale_length(INDICATOR_LOGICAL_PIXELS, dpi)?).max(1);
    let docked = docked_rect(work, window_outer, edge)?;
    let indicator = match edge {
        DockEdge::Top => {
            let left = docked.left.max(work.left);
            let right = docked.right.min(work.right);
            let bottom = (work.top as i64 + thickness).min(work.bottom as i64) as i32;
            if right <= left || bottom <= work.top {
                return None;
            }
            Rect {
                left,
                top: work.top,
                right,
                bottom,
            }
        }
        DockEdge::Left => {
            let top = docked.top.max(work.top);
            let bottom = docked.bottom.min(work.bottom);
            let right = (work.left as i64 + thickness).min(work.right as i64) as i32;
            if right <= work.left || bottom <= top {
                return None;
            }
            Rect {
                left: work.left,
                top,
                right,
                bottom,
            }
        }
        DockEdge::Right => {
            let top = docked.top.max(work.top);
            let bottom = docked.bottom.min(work.bottom);
            let left = (work.right as i64 - thickness).max(work.left as i64) as i32;
            if left >= work.right || bottom <= top {
                return None;
            }
            Rect {
                left,
                top,
                right: work.right,
                bottom,
            }
        }
    };
    let indicator = center_indicator(indicator, edge == DockEdge::Top, dpi);
    Some(DockIndicator {
        edge,
        indicator,
        trigger: indicator,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::preferences::DockEdge;

    const MONITOR_A: Rect = Rect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };
    const MONITOR_B: Rect = Rect {
        left: -1920,
        top: 0,
        right: 0,
        bottom: 1040,
    };

    fn monitors() -> Vec<MonitorWorkArea> {
        vec![
            MonitorWorkArea {
                device_id: r"\\.\DISPLAY1".to_owned(),
                work: MONITOR_A,
                dpi: 96,
                primary: true,
            },
            MonitorWorkArea {
                device_id: r"\\.\DISPLAY2".to_owned(),
                work: MONITOR_B,
                dpi: 144,
                primary: false,
            },
        ]
    }

    fn rect(left: i32, top: i32, width: i32, height: i32) -> Rect {
        Rect {
            left,
            top,
            right: left + width,
            bottom: top + height,
        }
    }

    #[test]
    fn default_place_keeps_tray_algorithm_and_trigger_fallback() {
        let list = monitors();
        let icon = rect(900, 980, 40, 40);
        // 与既有 place 结果一致。
        let placed = place_default(&list, Some(icon), None, (340, 560)).expect("默认定位应成功");
        assert_eq!(placed.monitor_index, 0);
        assert_eq!(
            placed.rect,
            place(MONITOR_A, Some(icon), (340, 560), 96).unwrap()
        );

        // 图标不可用：优先触发点所在（最近）工作区。
        let trigger_b = Point { x: -50, y: 500 };
        let placed = place_default(&list, None, Some(trigger_b), (340, 560)).unwrap();
        assert_eq!(placed.monitor_index, 1);
        assert_eq!(
            placed.rect,
            place(MONITOR_B, None, (340, 560), 144).unwrap()
        );
        // 图标矩形零宽同样视为不可用。
        let flat = rect(900, 980, 0, 40);
        let placed = place_default(&list, Some(flat), Some(trigger_b), (340, 560)).unwrap();
        assert_eq!(placed.monitor_index, 1);

        // 触发点也缺失时回退主屏。
        let placed = place_default(&list, None, None, (340, 560)).unwrap();
        assert_eq!(placed.monitor_index, 0);

        // 无主屏标记时回退首项。
        let mut no_primary = list.clone();
        for monitor in &mut no_primary {
            monitor.primary = false;
        }
        let placed = place_default(&no_primary, None, None, (340, 560)).unwrap();
        assert_eq!(placed.monitor_index, 0);

        assert!(place_default(&[], None, None, (340, 560)).is_none());
    }

    #[test]
    fn monitor_at_point_handles_negative_coords_and_seams() {
        let list = monitors();
        assert_eq!(monitor_at_point(&list, Point { x: 0, y: 0 }), Some(0));
        assert_eq!(monitor_at_point(&list, Point { x: -1, y: 10 }), Some(1));
        assert_eq!(monitor_at_point(&list, Point { x: -1920, y: 0 }), Some(1));
        assert_eq!(monitor_at_point(&list, Point { x: 0, y: 1040 }), Some(0));
        assert_eq!(monitor_at_point(&[], Point { x: 0, y: 0 }), None);
    }

    #[test]
    fn normalize_and_restore_cross_screen_negative_and_dock_axis() {
        let work = MONITOR_B;
        let outer = rect(-1130, 240, 340, 560);
        let normalized = normalize_outer(work, outer).unwrap();
        assert!((normalized.x - 0.5).abs() < 1e-12);
        assert!((normalized.y - 0.5).abs() < 1e-12);
        assert_eq!(
            restore_outer(work, (340, 560), &normalized, None),
            Some(outer)
        );

        // 停靠上边固定纵坐标，仅按 x 比例恢复沿边偏移。
        let top = restore_outer(
            work,
            (340, 560),
            &NormalizedPosition { x: 0.25, y: 0.9 },
            Some(DockEdge::Top),
        )
        .unwrap();
        assert_eq!(top.top, work.top);
        assert_eq!(
            top.left as i64,
            work.left as i64 + (0.25f64 * 1580.0).round() as i64
        );
        assert_eq!(top.bottom, work.top + 560);

        // 停靠左边固定横坐标，仅按 y 比例恢复沿边偏移。
        let left = restore_outer(
            work,
            (340, 560),
            &NormalizedPosition { x: 0.9, y: 0.5 },
            Some(DockEdge::Left),
        )
        .unwrap();
        assert_eq!(left.left, work.left);
        assert_eq!(left.top, work.top + 240);

        // 停靠右边固定右边贴齐工作区，底边不影响。
        let right = restore_outer(
            work,
            (340, 560),
            &NormalizedPosition { x: 0.1, y: 0.5 },
            Some(DockEdge::Right),
        )
        .unwrap();
        assert_eq!(right.right, work.right);
        assert_eq!(right.top, work.top + 240);

        // DPI 换算吸附阈值。
        assert_eq!(scale_length(10, 96), Some(10));
        assert_eq!(scale_length(10, 144), Some(15));
        assert_eq!(scale_length(10, 192), Some(20));
        assert_eq!(scale_length(3, 144), Some(5));
        assert_eq!(scale_length(10, 0), None);
    }

    #[test]
    fn zero_range_and_invalid_geometry_are_safe() {
        let work = rect(-100, -50, 340, 560);
        // 可用移动范围为零：比例取零，恢复铺满工作区。
        let outer = rect(-100, -50, 340, 560);
        assert_eq!(
            normalize_outer(work, outer),
            Some(NormalizedPosition { x: 0.0, y: 0.0 })
        );
        assert_eq!(
            restore_outer(
                work,
                (340, 560),
                &NormalizedPosition { x: 0.8, y: 0.7 },
                None
            ),
            Some(work)
        );
        // 外框比工作区大时收缩并夹紧。
        let huge = rect(-500, -500, 4000, 3000);
        assert_eq!(normalize_outer(work, huge).unwrap().x, 0.0);
        let clamped = clamp_to_work(work, huge).unwrap();
        assert_eq!(clamped, work);

        assert_eq!(normalize_outer(rect(0, 0, 0, 100), outer), None);
        assert_eq!(normalize_outer(work, rect(-100, -50, 0, 560)), None);
        assert_eq!(
            restore_outer(work, (0, 560), &NormalizedPosition { x: 0.5, y: 0.5 }, None),
            None
        );
        assert_eq!(
            restore_outer(work, (10, 10), &NormalizedPosition { x: 0.5, y: 0.5 }, None)
                .map(|r| (r.left, r.top, r.right, r.bottom)),
            Some((65, 225, 75, 235))
        );
        // 比例越界时按 0–1 限制。
        assert_eq!(
            restore_outer(
                MONITOR_A,
                (340, 560),
                &NormalizedPosition { x: 5.0, y: -3.0 },
                None
            )
            .map(|r| (r.left, r.top)),
            Some((1920 - 340, 0))
        );
    }

    #[test]
    fn restore_handles_disconnected_monitor_fallback_without_mutating_record() {
        let list = monitors();
        let record = WindowPositionRecord {
            monitor: r"\\.\DISPLAY-GONE".to_owned(),
            x: 0.5,
            y: 0.5,
            dock: None,
        };
        // 图标在副屏时回退到副屏。
        let icon_b = rect(-400, 200, 40, 40);
        let restored = restore_position(&list, &record, Some(icon_b), None, (340, 560)).unwrap();
        assert_eq!(restored.monitor_index, 1);
        assert!(restored.used_fallback);
        assert!(restored.rect.left >= MONITOR_B.left && restored.rect.right <= MONITOR_B.right);
        assert!(restored.rect.top >= MONITOR_B.top && restored.rect.bottom <= MONITOR_B.bottom);
        assert_eq!(record.monitor, r"\\.\DISPLAY-GONE");

        // 无图标与触发点时回退主屏。
        let restored = restore_position(&list, &record, None, None, (340, 560)).unwrap();
        assert_eq!(restored.monitor_index, 0);
        assert!(restored.used_fallback);

        // 原屏仍在时直接恢复并忽略图标所在屏。
        let record_ok = WindowPositionRecord {
            monitor: r"\\.\DISPLAY2".to_owned(),
            x: 0.5,
            y: 0.5,
            dock: Some(DockEdge::Left),
        };
        let restored = restore_position(&list, &record_ok, None, None, (340, 560)).unwrap();
        assert_eq!(restored.monitor_index, 1);
        assert!(!restored.used_fallback);
        assert_eq!(restored.rect.left, MONITOR_B.left);
    }

    #[test]
    fn capture_position_uses_final_outer_and_target_work_area() {
        let monitor = &monitors()[1];
        let outer = rect(-1130, 240, 340, 560);
        let record = capture_position(monitor, outer, Some(DockEdge::Top)).unwrap();
        assert_eq!(record.monitor, monitor.device_id);
        assert!((record.x - 0.5).abs() < 1e-12);
        assert!((record.y - 0.5).abs() < 1e-12);
        assert_eq!(record.dock, Some(DockEdge::Top));
        assert!(record.validate().is_ok());

        let invalid_monitor = MonitorWorkArea {
            device_id: String::new(),
            work: MONITOR_A,
            dpi: 96,
            primary: true,
        };
        assert!(capture_position(&invalid_monitor, outer, None).is_none());
    }

    #[test]
    fn snap_thresholds_corner_priority_and_bottom_limit() {
        let work = MONITOR_A;
        // 远离角落，9px 吸附，11px 不吸附。
        assert!(snap_to_dock(work, rect(600, 9, 340, 560), 96, None).is_some());
        assert!(snap_to_dock(work, rect(600, 11, 340, 560), 96, None).is_none());
        // DPI 144 时阈值变为 15px。
        let snap = snap_to_dock(work, rect(600, 15, 340, 560), 144, None).unwrap();
        assert_eq!(snap.edge, DockEdge::Top);
        assert_eq!(snap.rect.top, work.top);
        assert_eq!(snap.rect.left, 600);
        assert!(snap_to_dock(work, rect(600, 16, 340, 560), 144, None).is_none());

        // 底边不参与吸附，即使紧贴底边或越过底边。
        assert!(snap_to_dock(work, rect(600, 1040 - 560 - 5, 340, 560), 96, None).is_none());
        let outcome = resolve_drag(work, rect(600, 1040 - 560 + 40, 340, 560), None, 96).unwrap();
        assert_eq!(outcome.dock, None);
        assert_eq!(outcome.rect.bottom, work.bottom);

        // 角落择最近边：左边 4 < 上边 9。
        let snap = snap_to_dock(work, rect(4, 9, 340, 560), 96, None).unwrap();
        assert_eq!(snap.edge, DockEdge::Left);
        assert_eq!(snap.rect.left, work.left);
        assert_eq!(snap.rect.top, 9);
        // 上边 5 < 左边 8。
        let snap = snap_to_dock(work, rect(8, 5, 340, 560), 96, None).unwrap();
        assert_eq!(snap.edge, DockEdge::Top);

        // 同距无原边按 上、左、右。
        let snap = snap_to_dock(work, rect(5, 5, 340, 560), 96, None).unwrap();
        assert_eq!(snap.edge, DockEdge::Top);
        let snap = snap_to_dock(work, rect(work.right - 340 - 5, 5, 340, 560), 96, None).unwrap();
        assert_eq!(snap.edge, DockEdge::Top);
        // 同距保留原边。
        let snap = snap_to_dock(work, rect(5, 5, 340, 560), 96, Some(DockEdge::Left)).unwrap();
        assert_eq!(snap.edge, DockEdge::Left);
        // 原边不是最近边时不干扰。
        let snap = snap_to_dock(work, rect(4, 9, 340, 560), 96, Some(DockEdge::Top)).unwrap();
        assert_eq!(snap.edge, DockEdge::Left);

        // 无效输入。
        assert!(snap_to_dock(rect(0, 0, 0, 100), rect(0, 0, 10, 10), 96, None).is_none());
        assert!(snap_to_dock(work, rect(0, 0, 10, 10), 0, None).is_none());
    }

    #[test]
    fn dock_detach_hysteresis_and_cross_screen_drag() {
        let work = MONITOR_A;
        // 已停靠左边：法向拖离 16px 保持，17px 解除（DPI 96）。
        let kept = resolve_drag(work, rect(16, 200, 340, 560), Some(DockEdge::Left), 96).unwrap();
        assert_eq!(kept.dock, Some(DockEdge::Left));
        assert_eq!(kept.rect.left, work.left);
        assert_eq!(kept.rect.top, 200);
        let detached =
            resolve_drag(work, rect(17, 200, 340, 560), Some(DockEdge::Left), 96).unwrap();
        assert_eq!(detached.dock, None);
        assert_eq!(detached.rect.left, 17);

        // DPI 144 时回差为 24px。
        let kept = resolve_drag(work, rect(24, 200, 340, 560), Some(DockEdge::Left), 144).unwrap();
        assert_eq!(kept.dock, Some(DockEdge::Left));
        let detached =
            resolve_drag(work, rect(25, 200, 340, 560), Some(DockEdge::Left), 144).unwrap();
        assert_eq!(detached.dock, None);
        assert_eq!(detached.rect.left, 25);

        // 已停靠顶边时沿边移动保持原边并夹紧范围。
        let kept = resolve_drag(work, rect(-50, 8, 340, 560), Some(DockEdge::Top), 96).unwrap();
        assert_eq!(kept.dock, Some(DockEdge::Top));
        assert_eq!(kept.rect.left, work.left);
        assert_eq!(kept.rect.top, work.top);

        // 跨屏接缝：指针落点决定目标屏，按目标屏 DPI 吸附。
        let list = monitors();
        let pointer_b = Point { x: -10, y: 500 };
        let index = monitor_at_point(&list, pointer_b).unwrap();
        assert_eq!(index, 1);
        let monitor = &list[index];
        let snap = snap_to_dock(
            monitor.work,
            rect(monitor.work.left + 15, 300, 340, 560),
            monitor.dpi,
            None,
        )
        .unwrap();
        assert_eq!(snap.edge, DockEdge::Left);
        assert_eq!(snap.rect.left, monitor.work.left);
        assert!(snap.rect.left >= monitor.work.left && snap.rect.right <= monitor.work.right);

        // 松手后待保存记录来自最终外框与目标工作区。
        let record = capture_position(monitor, snap.rect, Some(snap.edge)).unwrap();
        assert_eq!(record.monitor, r"\\.\DISPLAY2");
        assert_eq!(record.dock, Some(DockEdge::Left));
        assert!((record.y - 300.0 / 480.0).abs() < 1e-12);

        // 无效输入。
        assert!(resolve_drag(rect(0, 0, 0, 100), rect(0, 0, 10, 10), None, 96).is_none());
        assert!(resolve_drag(work, rect(0, 0, 10, 10), None, 0).is_none());
    }

    #[test]
    fn dock_indicator_geometry_clamps_to_work_area() {
        let work = MONITOR_A;
        // 顶部手柄沿原窗口居中，144 × 12 逻辑像素。
        let top = dock_indicator(work, rect(600, 0, 340, 560), DockEdge::Top, 96).unwrap();
        assert_eq!(
            top.indicator,
            Rect {
                left: 698,
                top: 0,
                right: 842,
                bottom: 12,
            }
        );
        assert_eq!(top.trigger, top.indicator);
        // 144 DPI 为 216 × 18 物理像素。
        let top_144 = dock_indicator(work, rect(600, 0, 340, 560), DockEdge::Top, 144).unwrap();
        assert_eq!(top_144.indicator.bottom - top_144.indicator.top, 18);
        assert_eq!(top_144.indicator.right - top_144.indicator.left, 216);

        // 左右为竖线。
        let left = dock_indicator(work, rect(0, 200, 340, 560), DockEdge::Left, 96).unwrap();
        assert_eq!(
            left.indicator,
            Rect {
                left: 0,
                top: 408,
                right: 12,
                bottom: 552,
            }
        );
        let right =
            dock_indicator(work, rect(1920 - 340, 200, 340, 560), DockEdge::Right, 96).unwrap();
        assert_eq!(
            right.indicator,
            Rect {
                left: 1908,
                top: 408,
                right: 1920,
                bottom: 552,
            }
        );

        // 沿边投影超出工作区时裁剪，避开任务栏且不越过工作区边界。
        let work_with_taskbar = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let clipped = dock_indicator(
            work_with_taskbar,
            rect(1800, 1000, 340, 560),
            DockEdge::Right,
            96,
        )
        .unwrap();
        assert_eq!(clipped.indicator.right, work_with_taskbar.right);
        assert!(clipped.indicator.top >= work_with_taskbar.top);
        assert!(clipped.indicator.bottom <= work_with_taskbar.bottom);
        assert!(clipped.trigger.left >= work_with_taskbar.left);
        assert!(clipped.trigger.bottom <= work_with_taskbar.bottom);

        // 负坐标副屏：指示线仍严格落在该屏工作区内。
        let negative = dock_indicator(
            MONITOR_B,
            rect(MONITOR_B.right - 340, 100, 340, 560),
            DockEdge::Right,
            144,
        )
        .unwrap();
        assert_eq!(negative.indicator.right, MONITOR_B.right);
        assert!(negative.indicator.left >= MONITOR_B.left);
        assert!(negative.trigger.left >= MONITOR_B.left);
        assert!(negative.trigger.right <= MONITOR_B.right);

        assert!(dock_indicator(rect(0, 0, 0, 10), rect(0, 0, 10, 10), DockEdge::Top, 96).is_none());
        assert!(dock_indicator(work, rect(0, 0, 10, 10), DockEdge::Top, 0).is_none());
    }

    #[test]
    fn overshoot_snaps_at_release_while_bottom_only_clamps() {
        let work = MONITOR_A;
        // 越过左边缘 50px 仍应吸附左边而非只夹紧为自由位置。
        let outcome = resolve_drag(work, rect(-50, 200, 340, 560), None, 96).unwrap();
        assert_eq!(outcome.dock, Some(DockEdge::Left));
        assert_eq!(outcome.rect.left, work.left);
        assert_eq!(outcome.rect.top, 200);

        // 越过右边缘 50px 吸附右边。
        let outcome =
            resolve_drag(work, rect(work.right - 340 + 50, 200, 340, 560), None, 96).unwrap();
        assert_eq!(outcome.dock, Some(DockEdge::Right));
        assert_eq!(outcome.rect.right, work.right);
        assert_eq!(outcome.rect.top, 200);

        // 越过上边缘 100px 吸附上边。
        let outcome = resolve_drag(work, rect(600, -100, 340, 560), None, 96).unwrap();
        assert_eq!(outcome.dock, Some(DockEdge::Top));
        assert_eq!(outcome.rect.top, work.top);
        assert_eq!(outcome.rect.left, 600);

        // 高速越界到工作区外很远仍按越界边吸附。
        let outcome = resolve_drag(work, rect(-5000, 200, 340, 560), None, 192).unwrap();
        assert_eq!(outcome.dock, Some(DockEdge::Left));
        assert_eq!(outcome.rect.left, work.left);
        assert_eq!(outcome.rect.top, 200);

        // 底边只限制越界，不产生停靠边。
        let outcome = resolve_drag(work, rect(600, work.bottom - 100, 340, 560), None, 96).unwrap();
        assert_eq!(outcome.dock, None);
        assert_eq!(outcome.rect.bottom, work.bottom);
        assert_eq!(outcome.rect.top, work.bottom - 560);

        // 内侧超过 10px 仍为自由位置，10px 回差不变。
        let outcome = resolve_drag(work, rect(600, 11, 340, 560), None, 96).unwrap();
        assert_eq!(outcome.dock, None);
        assert_eq!(outcome.rect, rect(600, 11, 340, 560));
        let outcome = resolve_drag(work, rect(600, 10, 340, 560), None, 96).unwrap();
        assert_eq!(outcome.dock, Some(DockEdge::Top));

        // 越界角落择最近边；同距依次保留原边、上、左、右。
        let snap = snap_to_dock(work, rect(-50, 5, 340, 560), 96, None).unwrap();
        assert_eq!(snap.edge, DockEdge::Top);
        let snap = snap_to_dock(work, rect(-50, -50, 340, 560), 96, None).unwrap();
        assert_eq!(snap.edge, DockEdge::Top);
        let snap = snap_to_dock(work, rect(-50, -50, 340, 560), 96, Some(DockEdge::Left)).unwrap();
        assert_eq!(snap.edge, DockEdge::Left);
        let snap = snap_to_dock(work, rect(work.right - 340 + 20, 2, 340, 560), 96, None).unwrap();
        assert_eq!(snap.edge, DockEdge::Top);
    }

    #[test]
    fn high_speed_overshoot_uses_pointer_target_on_negative_monitor() {
        let list = monitors();
        // 指针位于副屏（负坐标工作区）时以副屏为松手目标屏。
        let pointer_b = Point { x: -10, y: 500 };
        let index = monitor_at_point(&list, pointer_b).unwrap();
        assert_eq!(index, 1);
        let monitor = &list[index];
        assert!(monitor.work.left < 0 && monitor.work.right == 0);

        // 越过左边缘 50px（DPI 144 阈值 15px 也大于阈值）。
        let outcome = resolve_drag(
            monitor.work,
            rect(monitor.work.left - 50, 300, 340, 560),
            None,
            monitor.dpi,
        )
        .unwrap();
        assert_eq!(outcome.dock, Some(DockEdge::Left));
        assert_eq!(outcome.rect.left, monitor.work.left);
        assert_eq!(outcome.rect.top, 300);
        assert!(outcome.rect.left >= monitor.work.left && outcome.rect.right <= monitor.work.right);

        // 高速越过左边缘 500px 仍吸附左边。
        let outcome = resolve_drag(
            monitor.work,
            rect(monitor.work.left - 500, 300, 340, 560),
            None,
            monitor.dpi,
        )
        .unwrap();
        assert_eq!(outcome.dock, Some(DockEdge::Left));
        assert_eq!(outcome.rect.left, monitor.work.left);

        // 越过靠主屏接缝的右边缘 50px 吸附右边。
        let outcome = resolve_drag(
            monitor.work,
            rect(monitor.work.right - 340 + 50, 300, 340, 560),
            None,
            monitor.dpi,
        )
        .unwrap();
        assert_eq!(outcome.dock, Some(DockEdge::Right));
        assert_eq!(outcome.rect.right, monitor.work.right);
        assert_eq!(outcome.rect.left, monitor.work.right - 340);

        // 越过上边缘 50px 吸附上边。
        let outcome = resolve_drag(
            monitor.work,
            rect(-1000, monitor.work.top - 50, 340, 560),
            None,
            monitor.dpi,
        )
        .unwrap();
        assert_eq!(outcome.dock, Some(DockEdge::Top));
        assert_eq!(outcome.rect.top, monitor.work.top);

        // 负坐标副屏底边同样只限位。
        let outcome = resolve_drag(
            monitor.work,
            rect(-1000, monitor.work.bottom - 100, 340, 560),
            None,
            monitor.dpi,
        )
        .unwrap();
        assert_eq!(outcome.dock, None);
        assert_eq!(outcome.rect.bottom, monitor.work.bottom);

        // 指针切回主屏时目标工作区随之切换，松手按新目标屏处理越界框。
        let pointer_a = Point { x: 10, y: 500 };
        let index_a = monitor_at_point(&list, pointer_a).unwrap();
        assert_eq!(index_a, 0);
        let monitor_a = &list[index_a];
        let outcome = resolve_drag(
            monitor_a.work,
            rect(monitor_a.work.left - 50, 300, 340, 560),
            None,
            monitor_a.dpi,
        )
        .unwrap();
        assert_eq!(outcome.dock, Some(DockEdge::Left));
        assert_eq!(outcome.rect.left, monitor_a.work.left);
    }
}
