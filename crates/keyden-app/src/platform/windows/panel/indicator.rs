//! 贴边手柄：统一在“沿边、向内”坐标系绘制，顶部向下、左右朝屏内。
//! 仅在首次显示、DPI 或悬停状态改变时重绘。像素按 32 位 DIB 的 BGRX 排列。

use super::types::{DockEdge, IndicatorStyle};

fn blend(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0., 1.);
    let channel = |shift: u32| {
        let x = ((a >> shift) & 255) as f32;
        let y = ((b >> shift) & 255) as f32;
        (x + (y - x) * t).round() as u32
    };
    (channel(16) << 16) | (channel(8) << 8) | channel(0)
}

pub(super) fn raster(
    width: usize,
    height: usize,
    edge: DockEdge,
    style: IndicatorStyle,
    hovered: bool,
) -> Option<Vec<u32>> {
    let count = width.checked_mul(height)?;
    if count == 0 || count > 256 * 1024 {
        return None;
    }
    let horizontal = edge == DockEdge::Top;
    let (length, depth) = if horizontal {
        (width, height)
    } else {
        (height, width)
    };
    let mut pixels = vec![0; count];
    let half = length as f32 / 2.;
    let radius = depth as f32 / 2.;
    let scale = radius / 6.;
    let center = if hovered {
        style.hover_color
    } else {
        style.color
    };
    for i in 0..length {
        let along = i as f32 + 0.5 - half;
        let u = along.abs() / scale;
        let end = if along < 0. { 0x8b51f6 } else { 0x07b7d0 };
        let base = blend(center, end, (along.abs() / half).powi(2));
        let cap = (along.abs() - half + radius).max(0.);
        for j in 0..depth {
            let inward = j as f32 + 0.5 - radius;
            let v = inward / scale;
            let rim = radius - cap.hypot(inward);
            // 手柄中央为朝内的白色折角，悬停时两侧细线延长并提亮。
            let arrow = ((v - (2.1 - 0.82 * u)).abs() * 0.77).max(u - 3.7);
            let reach = if hovered && style.contrast.is_none() {
                43.
            } else {
                33.
            };
            let rail = v.abs().max(12. - u).max(u - reach);
            let color = if let Some((bg, fg)) = style.contrast {
                let (bg, fg) = if hovered { (fg, bg) } else { (bg, fg) };
                if rim < scale || arrow <= 1.2 || rail <= 1. {
                    fg
                } else {
                    bg
                }
            } else {
                let mut tone = blend(base, 0x151448, 0.10 + 0.018 * v);
                tone = blend(tone, 0xffffff, (1.9 - rim / scale).clamp(0., 1.) * 0.48);
                tone = blend(
                    tone,
                    0x161354,
                    (0.95 * scale + 0.5 - rim).clamp(0., 1.) * 0.78,
                );
                let mark = (0.5 + scale * (1.0 - arrow)).clamp(0., 1.);
                let lines = (0.5 + scale * (0.74 - rail)).clamp(0., 1.);
                blend(
                    tone,
                    0xffffff,
                    mark.max(lines * if hovered { 0.93 } else { 0.62 }),
                )
            };
            let index = match edge {
                DockEdge::Top => j * width + i,
                DockEdge::Left => i * width + j,
                DockEdge::Right => i * width + width - 1 - j,
            };
            pixels[index] = color;
        }
    }
    Some(pixels)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn directions_and_hover_follow_the_same_physical_grip() {
        let style = IndicatorStyle::default();
        for scale in [1, 2, 3] {
            let (w, h) = (144 * scale, 12 * scale);
            let top = raster(w, h, DockEdge::Top, style, false).unwrap();
            let left = raster(h, w, DockEdge::Left, style, false).unwrap();
            let right = raster(h, w, DockEdge::Right, style, false).unwrap();
            let hover = raster(w, h, DockEdge::Top, style, true).unwrap();
            assert_ne!(hover, top);
            assert!(top.contains(&0xffffff));
            for x in 0..w {
                for y in 0..h {
                    assert_eq!(top[y * w + x], left[x * h + y]);
                    assert_eq!(left[x * h + y], right[x * h + h - 1 - y]);
                }
            }
        }
        assert!(raster(usize::MAX, 4, DockEdge::Right, style, false).is_none());
    }

    #[test]
    fn high_contrast_uses_exact_system_colors() {
        let style = IndicatorStyle {
            contrast: Some((0, 0xffff00)),
            ..Default::default()
        };
        let normal = raster(144, 12, DockEdge::Top, style, false).unwrap();
        let hover = raster(144, 12, DockEdge::Top, style, true).unwrap();
        assert!(normal.contains(&0) && normal.contains(&0xffff00));
        assert!(normal.iter().zip(hover).all(|(a, b)| *a ^ b == 0xffff00));
    }
}
