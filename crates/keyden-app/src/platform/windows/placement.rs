//! 面板定位计算：仅做整数几何换算，不触碰系统 API。

mod dock;
pub(crate) use dock::center_indicator;

#[allow(unused_imports)]
pub use dock::{
    capture_position, clamp_to_work, dock_indicator, monitor_at_point, normalize_outer,
    place_default, resolve_drag, restore_outer, restore_position, scale_length, snap_to_dock,
    DockIndicator, DockSnap, DragOutcome, MonitorPlacement, MonitorWorkArea, NormalizedPosition,
    Point, RestoredPlacement, DETACH_LOGICAL_PIXELS, INDICATOR_LOGICAL_PIXELS, SNAP_LOGICAL_PIXELS,
};

/// 物理像素矩形，右、下边界为开区间。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// 任务栏所在边。
#[derive(Clone, Copy)]
enum Edge {
    Bottom,
    Top,
    Right,
    Left,
}

/// 依据工作区、图标矩形、逻辑尺寸与 DPI 计算面板位置。
/// 无效工作区、逻辑零尺寸或零 DPI 返回 `None`。
pub fn place(work: Rect, icon: Option<Rect>, logical: (u32, u32), dpi: u32) -> Option<Rect> {
    let work_w = work.right as i64 - work.left as i64;
    let work_h = work.bottom as i64 - work.top as i64;
    if work_w <= 0 || work_h <= 0 || logical.0 == 0 || logical.1 == 0 || dpi == 0 {
        return None;
    }

    // 按 (logical * dpi + 48) / 96 四舍五入，至少 1，至多工作区尺寸。
    let scaled_w = ((logical.0 as u64 * dpi as u64 + 48) / 96) as i64;
    let scaled_h = ((logical.1 as u64 * dpi as u64 + 48) / 96) as i64;
    let w = scaled_w.clamp(1, work_w);
    let h = scaled_h.clamp(1, work_h);

    // 图标宽高非正视为无图标。
    let valid_icon = icon.filter(|r| r.right > r.left && r.bottom > r.top);

    let (mut left, mut top) = if let Some(ic) = valid_icon {
        // 用二倍中心坐标避免小数。
        let center2x = ic.left as i64 + ic.right as i64;
        let center2y = ic.top as i64 + ic.bottom as i64;

        let d_bottom = (center2y - 2 * work.bottom as i64).abs();
        let d_top = (center2y - 2 * work.top as i64).abs();
        let d_right = (center2x - 2 * work.right as i64).abs();
        let d_left = (center2x - 2 * work.left as i64).abs();

        // 绝对距离最小者为任务栏边，平局按 下、上、右、左。
        let mut edge = Edge::Bottom;
        let mut best = d_bottom;
        if d_top < best {
            best = d_top;
            edge = Edge::Top;
        }
        if d_right < best {
            best = d_right;
            edge = Edge::Right;
        }
        if d_left < best {
            edge = Edge::Left;
        }

        let center_x = center2x / 2;
        let center_y = center2y / 2;

        match edge {
            Edge::Bottom => (center_x - w / 2, work.bottom as i64 - 8 - h),
            Edge::Top => (center_x - w / 2, work.top as i64 + 8),
            Edge::Right => (work.right as i64 - 8 - w, center_y - h / 2),
            Edge::Left => (work.left as i64 + 8, center_y - h / 2),
        }
    } else {
        // 回退：工作区右下角内侧 12px。
        (work.right as i64 - 12 - w, work.bottom as i64 - 12 - h)
    };

    // 最后夹紧到工作区内。
    let max_left = work.right as i64 - w;
    let max_top = work.bottom as i64 - h;
    left = left.clamp(work.left as i64, max_left);
    top = top.clamp(work.top as i64, max_top);

    Some(Rect {
        left: left as i32,
        top: top as i32,
        right: (left + w) as i32,
        bottom: (top + h) as i32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Rect = Rect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };

    #[test]
    fn 默认尺寸与三种缩放() {
        // 100% -> 96 DPI，340x560 原样。
        let icon = Rect {
            left: 900,
            top: 980,
            right: 940,
            bottom: 1020,
        };
        assert_eq!(
            place(WORK, Some(icon), (340, 560), 96),
            Some(Rect {
                left: 750,
                top: 472,
                right: 1090,
                bottom: 1032,
            })
        );
        // 150% -> 144 DPI，510x840。
        assert_eq!(
            place(WORK, Some(icon), (340, 560), 144),
            Some(Rect {
                left: 665,
                top: 192,
                right: 1175,
                bottom: 1032,
            })
        );
        // 200% -> 192 DPI，680x1120，超出工作区高度后被夹紧到 1040。
        let rect_200 = place(WORK, Some(icon), (340, 560), 192);
        assert_eq!(
            rect_200,
            Some(Rect {
                left: 580,
                top: 0,
                right: 1260,
                bottom: 1040,
            })
        );
        let rect_200 = rect_200.expect("200% 用例应返回矩形");
        // 显式断言：高度等于工作区高度，且矩形完全位于工作区内。
        assert_eq!(rect_200.bottom - rect_200.top, WORK.bottom - WORK.top);
        assert!(
            rect_200.left >= WORK.left
                && rect_200.top >= WORK.top
                && rect_200.right <= WORK.right
                && rect_200.bottom <= WORK.bottom
        );
    }

    #[test]
    fn 大屏不裁剪时高度为缩放高度() {
        let work = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1440,
        };
        let icon = Rect {
            left: 900,
            top: 1400,
            right: 940,
            bottom: 1440,
        };
        // 逻辑 340x560 在 192 DPI 下为 680x1120；工作区足够高，未裁剪，高 1432 - 312 = 1120。
        assert_eq!(
            place(work, Some(icon), (340, 560), 192),
            Some(Rect {
                left: 580,
                top: 312,
                right: 1260,
                bottom: 1432,
            })
        );
    }

    #[test]
    fn 四边定位() {
        // 下边。
        let bottom = Rect {
            left: 900,
            top: 980,
            right: 940,
            bottom: 1020,
        };
        assert_eq!(
            place(WORK, Some(bottom), (340, 560), 96),
            Some(Rect {
                left: 750,
                top: 472,
                right: 1090,
                bottom: 1032,
            })
        );
        // 上边。
        let top = Rect {
            left: 100,
            top: 2,
            right: 140,
            bottom: 42,
        };
        assert_eq!(
            place(WORK, Some(top), (340, 560), 96),
            Some(Rect {
                left: 0,
                top: 8,
                right: 340,
                bottom: 568,
            })
        );
        // 右边。
        let right = Rect {
            left: 1880,
            top: 500,
            right: 1920,
            bottom: 540,
        };
        assert_eq!(
            place(WORK, Some(right), (340, 560), 96),
            Some(Rect {
                left: 1572,
                top: 240,
                right: 1912,
                bottom: 800,
            })
        );
        // 左边。
        let left = Rect {
            left: 0,
            top: 500,
            right: 40,
            bottom: 540,
        };
        assert_eq!(
            place(WORK, Some(left), (340, 560), 96),
            Some(Rect {
                left: 8,
                top: 240,
                right: 348,
                bottom: 800,
            })
        );
    }

    #[test]
    fn 平局优先顺序() {
        // 中心到四边等距时选下边。
        let work = Rect {
            left: 0,
            top: 0,
            right: 1000,
            bottom: 1000,
        };
        let icon = Rect {
            left: 480,
            top: 480,
            right: 520,
            bottom: 520,
        };
        assert_eq!(
            place(work, Some(icon), (340, 560), 96),
            Some(Rect {
                left: 330,
                top: 432,
                right: 670,
                bottom: 992,
            })
        );
    }

    #[test]
    fn 负原点工作区() {
        let work = Rect {
            left: -1920,
            top: -1080,
            right: 0,
            bottom: 0,
        };
        let icon = Rect {
            left: -500,
            top: -100,
            right: -460,
            bottom: -60,
        };
        assert_eq!(
            place(work, Some(icon), (340, 560), 96),
            Some(Rect {
                left: -650,
                top: -568,
                right: -310,
                bottom: -8,
            })
        );
    }

    #[test]
    fn 超大面板夹紧工作区() {
        assert_eq!(
            place(WORK, None, (4000, 3000), 192),
            Some(Rect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            })
        );
        let icon = Rect {
            left: 900,
            top: 980,
            right: 940,
            bottom: 1020,
        };
        assert_eq!(
            place(WORK, Some(icon), (4000, 3000), 192),
            Some(Rect {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            })
        );
    }

    #[test]
    fn 无效输入返回空() {
        let bad_zero_width = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 1040,
        };
        let bad_zero_height = Rect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 0,
        };
        let bad_reversed = Rect {
            left: 100,
            top: 100,
            right: 100,
            bottom: 50,
        };
        assert_eq!(place(bad_zero_width, None, (340, 560), 96), None);
        assert_eq!(place(bad_zero_height, None, (340, 560), 96), None);
        assert_eq!(place(bad_reversed, None, (340, 560), 96), None);
        assert_eq!(place(WORK, None, (0, 560), 96), None);
        assert_eq!(place(WORK, None, (340, 0), 96), None);
        assert_eq!(place(WORK, None, (340, 560), 0), None);
    }

    #[test]
    fn 无图标回退右下角() {
        assert_eq!(
            place(WORK, None, (340, 560), 96),
            Some(Rect {
                left: 1568,
                top: 468,
                right: 1908,
                bottom: 1028,
            })
        );
        // 图标宽为 0 时同样回退。
        let flat = Rect {
            left: 500,
            top: 500,
            right: 500,
            bottom: 540,
        };
        assert_eq!(
            place(WORK, Some(flat), (340, 560), 96),
            Some(Rect {
                left: 1568,
                top: 468,
                right: 1908,
                bottom: 1028,
            })
        );
        // 图标高为 0 时同样回退。
        let flat_h = Rect {
            left: 500,
            top: 500,
            right: 540,
            bottom: 500,
        };
        assert_eq!(
            place(WORK, Some(flat_h), (340, 560), 96),
            Some(Rect {
                left: 1568,
                top: 468,
                right: 1908,
                bottom: 1028,
            })
        );
    }

    #[test]
    fn 极小尺寸至少一物理像素() {
        // 逻辑 1x1 在 1 DPI 下换算为 0，按至少 1 处理。
        let work = Rect {
            left: 0,
            top: 0,
            right: 100,
            bottom: 100,
        };
        assert_eq!(
            place(work, None, (1, 1), 1),
            Some(Rect {
                left: 87,
                top: 87,
                right: 88,
                bottom: 88,
            })
        );
    }
}
