//! 服务商图标：本项目用 GPUI 路径绘制的识别图（猫、彩色 G、四色格、云）。
//! 路径源自下方 24 × 24 坐标绘图代码，随 keyden 采用根目录 LICENSE 的 MIT 许可。
//! 标识仅用于区分服务商，未嵌入第三方图片、字体或商标资源包。

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{
    canvas, div, linear_color_stop, linear_gradient, point, prelude::*, px, rgba, Background,
    Bounds, Div, FontWeight, Path, PathBuilder, Pixels, SharedString, TextAlign, TextRun,
};
use unicode_segmentation::UnicodeSegmentation;

use super::{avatar_palette, AvatarColors, Theme, FONT_REGULAR};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Brand {
    Github,
    Google,
    Microsoft,
    Cloudflare,
}

/// 同名服务的拼写大小写、换行和多余空白不改变图标与备用头像色相。
fn normalized(title: &str) -> String {
    let title = title.trim();
    if title.contains(char::is_whitespace) {
        title
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    } else {
        title.to_lowercase()
    }
}

fn brand(name: &str) -> Option<Brand> {
    // 完整别名匹配，账户、标签、URL 子串都不参与服务商识别。
    match name {
        "github" | "github.com" | "github enterprise" | "github enterprise cloud" => {
            Some(Brand::Github)
        }
        "google"
        | "google.com"
        | "google workspace"
        | "google accounts"
        | "accounts.google.com"
        | "gmail"
        | "gmail.com" => Some(Brand::Google),
        "microsoft" | "microsoft.com" | "microsoft account" | "microsoft 365" | "office 365"
        | "outlook" | "outlook.com" | "live.com" => Some(Brand::Microsoft),
        "cloudflare" | "cloudflare.com" => Some(Brand::Cloudflare),
        _ => None,
    }
}

#[derive(Clone)]
pub(super) struct Avatar {
    brand: Option<Brand>,
    initial: SharedString,
    colors: AvatarColors,
}

impl Avatar {
    pub(super) fn new(
        issuer: &str,
        fallback: &str,
        theme: Theme,
        dark: bool,
        contrast: bool,
    ) -> Self {
        let issuer = issuer.trim();
        let title = if issuer.is_empty() {
            fallback.trim()
        } else {
            issuer
        };
        let initial = title.graphemes(true).next().unwrap_or("?").to_uppercase();
        let key = normalized(title);
        Self {
            brand: if issuer.is_empty() { None } else { brand(&key) },
            initial: initial.into(),
            colors: avatar_palette(&key, dark, contrast, theme),
        }
    }

    pub(super) fn render(
        &self,
        size: f32,
        theme: Theme,
        contrast: bool,
        cache: Option<VectorCache>,
    ) -> Div {
        let mut tile = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(px(size))
            .rounded(px(size * 0.28))
            .overflow_hidden();
        if contrast {
            tile = tile.border_1().border_color(rgba(theme.text));
        }
        let colors = self.colors;
        if let Some(mark) = self.brand {
            let paint = Paint {
                mark,
                foreground: if contrast { theme.text } else { 0x20242cff },
                background: if contrast { theme.card } else { 0xffffffff },
                contrast,
            };
            let initial = self.initial.clone();
            return tile.bg(rgba(paint.background)).child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, cx| {
                        let key = (paint, bounds);
                        let mut storage = cache.as_ref().map(|entry| entry.0.borrow_mut());
                        let fresh;
                        let paths = match storage.as_deref_mut() {
                            Some(slot) => {
                                if slot.as_ref().is_some_and(|entry| entry.0 != key) {
                                    *slot = None;
                                }
                                &slot.get_or_insert_with(|| (key, paint.paths(bounds))).1
                            }
                            None => {
                                fresh = paint.paths(bounds);
                                &fresh
                            }
                        };
                        if let Some(paths) = paths {
                            for (path, color) in paths {
                                window.paint_path(path.clone(), rgba(*color));
                            }
                        } else {
                            // 仅在本地矢量路径构造失败时绘制备用头像，正常路径不叠加隐藏文字。
                            window.paint_quad(
                                gpui::fill(bounds, fallback_bg(colors, contrast))
                                    .corner_radii(px(size * 0.28)),
                            );
                            let run = TextRun {
                                len: initial.len(),
                                font: gpui::font(FONT_REGULAR).bold(),
                                color: rgba(colors.text).into(),
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            let line = window.text_system().shape_line(
                                initial,
                                px(size * 0.42),
                                &[run],
                                None,
                            );
                            if line
                                .paint(
                                    bounds.origin,
                                    bounds.size.height,
                                    TextAlign::Center,
                                    Some(bounds.size.width),
                                    window,
                                    cx,
                                )
                                .is_err()
                            {
                                eprintln!("keyden: 服务商备用头像绘制失败");
                            }
                        }
                    },
                )
                .size_full(),
            );
        }
        tile.bg(fallback_bg(colors, contrast))
            .font_family(FONT_REGULAR)
            .font_weight(FontWeight::BOLD)
            .text_size(px(size * 0.42))
            .line_height(px(size * 0.55))
            .text_color(rgba(colors.text))
            .child(self.initial.clone())
    }
}

fn fallback_bg(colors: AvatarColors, contrast: bool) -> Background {
    if contrast {
        Background::from(rgba(colors.bg_a))
    } else {
        linear_gradient(
            135.,
            linear_color_stop(rgba(colors.bg_a), 0.),
            linear_color_stop(rgba(colors.bg_b), 1.),
        )
    }
}

/// 添加、编辑和迁移页沿用与列表一致的头像模型。
pub fn avatar(
    issuer: &str,
    fallback_title: &str,
    size: f32,
    theme: Theme,
    dark: bool,
    high_contrast: bool,
) -> Div {
    Avatar::new(issuer, fallback_title, theme, dark, high_contrast).render(
        size,
        theme,
        high_contrast,
        None,
    )
}

#[derive(Clone, Copy, PartialEq)]
struct Paint {
    mark: Brand,
    foreground: u32,
    background: u32,
    contrast: bool,
}

type Paths = Vec<(Path, u32)>;
type Entry = ((Paint, Bounds<Pixels>), Option<Paths>);

/// 路径带窗口坐标，只在虚拟列表当前挂载的行中保留最后一次绘图结果。
#[derive(Clone, Default)]
pub(super) struct VectorCache(Rc<RefCell<Option<Entry>>>);

impl Paint {
    fn paths(self, bounds: Bounds<Pixels>) -> Option<Paths> {
        let scale = bounds.size.width.as_f32().min(bounds.size.height.as_f32()) / 24.;
        let p = |x: f32, y: f32| bounds.origin + point(px(x * scale), px(y * scale));
        let ink = |color| {
            if self.contrast {
                self.foreground
            } else {
                color
            }
        };
        let mut out = Vec::with_capacity(5);
        let mut push = |builder: PathBuilder, color| {
            out.push((super::finish_path(builder)?, color));
            Some(())
        };
        match self.mark {
            Brand::Github => {
                let mut silhouette = PathBuilder::fill();
                silhouette.move_to(p(4., 9.));
                silhouette.curve_to(p(4.5, 3.), p(3.4, 5.8));
                silhouette.curve_to(p(9., 5.5), p(6.8, 3.5));
                silhouette.curve_to(p(15., 5.5), p(12., 4.8));
                silhouette.curve_to(p(19.5, 3.), p(17.5, 3.5));
                silhouette.curve_to(p(20., 9.), p(20.6, 5.8));
                silhouette.cubic_bezier_to(p(12., 20.), p(24., 16.), p(18., 20.));
                silhouette.cubic_bezier_to(p(4., 9.), p(6., 20.), p(0., 16.));
                silhouette.close();
                push(silhouette, self.foreground)?;
                let mut eyes = PathBuilder::fill();
                for x in [8.5, 15.5] {
                    eyes.move_to(p(x, 11.));
                    eyes.curve_to(p(x, 16.), p(x - 2.3, 13.5));
                    eyes.curve_to(p(x, 11.), p(x + 2.3, 13.5));
                    eyes.close();
                }
                push(eyes, self.background)?;
            }
            Brand::Google => {
                for (start, end, color) in [
                    (30_f32, 135_f32, 0x27a754ff),
                    (135., 205., 0xc48700ff),
                    (205., 315., 0xe84436ff),
                    (-14., 30., 0x3977e0ff),
                ] {
                    let polar = |angle: f32, r: f32| {
                        let (s, c) = angle.to_radians().sin_cos();
                        p(12. + r * c, 12. + r * s)
                    };
                    let radii = |r: f32| point(px(r * scale), px(r * scale));
                    let mut arc = PathBuilder::fill();
                    arc.move_to(polar(start, 9.));
                    arc.arc_to(radii(9.), px(0.), false, true, polar(end, 9.));
                    arc.line_to(polar(end, 5.5));
                    arc.arc_to(radii(5.5), px(0.), false, false, polar(start, 5.5));
                    arc.close();
                    push(arc, ink(color))?;
                }
                let mut bar = PathBuilder::fill();
                bar.add_polygon(
                    &[p(12., 10.), p(20., 10.), p(20., 13.5), p(12., 13.5)],
                    true,
                );
                push(bar, ink(0x3977e0ff))?;
            }
            Brand::Microsoft => {
                for (x, y, color) in [
                    (3., 3., 0xf35024ff),
                    (12.6, 3., 0x669e00ff),
                    (3., 12.6, 0x009ae6ff),
                    (12.6, 12.6, 0xc48700ff),
                ] {
                    let mut square = PathBuilder::fill();
                    square.add_polygon(
                        &[p(x, y), p(x + 8.4, y), p(x + 8.4, y + 8.4), p(x, y + 8.4)],
                        true,
                    );
                    push(square, ink(color))?;
                }
            }
            Brand::Cloudflare => {
                let mut cloud = PathBuilder::fill();
                cloud.move_to(p(2., 16.5));
                cloud.curve_to(p(6., 12.), p(2., 12.));
                cloud.cubic_bezier_to(p(18., 12.), p(6.5, 4.), p(17., 4.));
                cloud.curve_to(p(22., 16.5), p(22., 12.));
                cloud.close();
                push(cloud, ink(0xe3710eff))?;
                let mut ray = PathBuilder::fill();
                ray.add_polygon(&[p(3., 14.), p(20., 12.9), p(20., 14.7)], true);
                push(ray, self.background)?;
                let mut base = PathBuilder::fill();
                base.add_polygon(&[p(2., 17.5), p(22., 17.5), p(22., 19.), p(2., 19.)], true);
                push(base, ink(0xd97600ff))?;
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_match_only_complete_issuer_names() {
        assert_eq!(brand(&normalized("  GitHuB  ")), Some(Brand::Github));
        assert_eq!(
            brand(&normalized("Google   Workspace")),
            Some(Brand::Google)
        );
        assert_eq!(brand(&normalized("OFFICE 365")), Some(Brand::Microsoft));
        assert_eq!(
            brand(&normalized("cloudflare.COM")),
            Some(Brand::Cloudflare)
        );
        for name in [
            "",
            "github.com.example",
            "example@google.com",
            "Cloudflare test",
        ] {
            assert_eq!(brand(&normalized(name)), None);
        }
        let model = Avatar::new(
            "",
            "GitHub",
            crate::ui::theme::palette(false, false),
            false,
            false,
        );
        assert_eq!(model.brand, None);
        assert_eq!(model.initial.as_ref(), "G");
        let theme = crate::ui::theme::palette(false, false);
        let list = Avatar::new("Acme IdP", "", theme, false, false);
        let preview = Avatar::new(" ACME\r\n idp ", "", theme, false, false);
        assert_eq!(list.initial, preview.initial);
        assert_eq!(list.colors, preview.colors);
    }

    #[test]
    fn every_mark_builds_offline_at_both_densities() {
        for mark in [
            Brand::Github,
            Brand::Google,
            Brand::Microsoft,
            Brand::Cloudflare,
        ] {
            for size in [28., 36.] {
                let bounds = Bounds {
                    origin: point(px(0.), px(0.)),
                    size: gpui::size(px(size), px(size)),
                };
                let paint = Paint {
                    mark,
                    foreground: 0xffffffff,
                    background: 0x000000ff,
                    contrast: true,
                };
                let paths = paint.paths(bounds).expect("矢量路径应能构造");
                assert!(!paths.is_empty());
                assert!(paths
                    .iter()
                    .all(|(_, color)| [paint.foreground, paint.background].contains(color)));
                let colored = Paint {
                    mark,
                    foreground: 0x20242cff,
                    background: 0xffffffff,
                    contrast: false,
                };
                let paths = colored.paths(bounds).expect("常规图标路径应能构造");
                for (_, color) in paths {
                    if color != colored.background {
                        assert!(crate::ui::theme::contrast_ratio(color, colored.background) >= 3.);
                    }
                }
            }
        }
    }
}
