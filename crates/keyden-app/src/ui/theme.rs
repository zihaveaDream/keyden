//! 主题调色板、字体缩放、头像色相与毛玻璃启用条件。

/// 所有可见文字统一使用的字体族。
/// 验证码、倒计时、搜索框、粘贴区、编辑预览、版本号、热键与命令示例均引用此常量。
pub const TEXT_FONT_FAMILY: &str = "Microsoft YaHei";
/// 图标字形保留的 Segoe 字体族；不得用于排正文或数字。
pub const ICON_FONT_FAMILY: &str = "Segoe MDL2 Assets";
/// 图标停留后显示本地化工具提示的延迟毫秒数。
pub const TOOLTIP_DELAY_MS: u64 = 500;

/// 页内交互保护条件快照；运行时在任一条件为真时暂停自动收起。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InteractionGuard {
    /// 热键录制中。
    pub recording: bool,
    /// 滑块或选区等拖动中。
    pub dragging: bool,
    /// 输入框或草稿编辑中。
    pub editing: bool,
    /// 输入法组合中。
    pub composing: bool,
    /// 确认框等模态打开。
    pub modal: bool,
    /// 扫描、保存、同步或提交忙碌。
    pub busy: bool,
}

impl InteractionGuard {
    /// 任一保护条件成立即暂停自动收起。
    pub fn protected(self) -> bool {
        self.recording || self.dragging || self.editing || self.composing || self.modal || self.busy
    }

    /// 返回/切页等导航是否应被录制、拖动、输入法组合、模态或忙碌拦截。
    pub fn blocks_navigation(self) -> bool {
        self.recording || self.dragging || self.composing || self.modal || self.busy
    }
}

/// 颜色均以 0xRRGGBBAA 编码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    pub panel: u32,
    pub card: u32,
    pub input: u32,
    pub text: u32,
    pub code: u32,
    pub accent: u32,
}

/// 生成浅色或深色调色板；glass 为真时仅调整面板与卡片透明度。
pub fn palette(dark: bool, glass: bool) -> Theme {
    if dark {
        let (panel_a, card_a) = if glass { (219u32, 230u32) } else { (255, 255) };
        Theme {
            panel: 0x1c1d26_00 | panel_a,
            card: 0x262735_00 | card_a,
            input: 0x2b2d3d_ff,
            text: 0xf2f3f8_ff,
            code: 0x1f2130_ff,
            accent: 0x7c7af0_ff,
        }
    } else {
        let (panel_a, card_a) = if glass { (209u32, 214u32) } else { (255, 255) };
        Theme {
            panel: 0xf2f3f7_00 | panel_a,
            card: 0xffffff_00 | card_a,
            input: 0xf4f5fa_ff,
            text: 0x1d1d2b_ff,
            code: 0xf0f1f8_ff,
            accent: 0x5856d6_ff,
        }
    }
}

/// 按比例混合两个 0xRRGGBBAA 颜色的 RGB，保留 base 的 alpha；非有限比例按 0 处理。
pub fn mix(base: u32, target: u32, amount: f32) -> u32 {
    let t = if amount.is_finite() {
        amount.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let channel = |shift: u32| {
        let a = ((base >> shift) & 0xff) as f32;
        let b = ((target >> shift) & 0xff) as f32;
        (a + (b - a) * t).round().clamp(0.0, 255.0) as u32
    };
    (channel(24) << 24) | (channel(16) << 16) | (channel(8) << 8) | (base & 0xff)
}

/// 保留颜色 RGB，仅替换 alpha 通道（0..=255）。
pub fn with_alpha(color: u32, alpha: u32) -> u32 {
    (color & 0xffffff00) | (alpha & 0xff)
}

/// 填充强调色：深色主题向面板压暗约 18%，保证白色文字可读。
pub fn filled_accent(theme: Theme, dark: bool) -> u32 {
    if dark {
        mix(theme.accent, theme.panel | 0xff, 0.18)
    } else {
        theme.accent
    }
}

/// 填充强调色上的前景色。
pub fn on_accent_color() -> u32 {
    0xffff_ffff
}

/// 禁用态底色：浅色 #f0f1f6、深色 #2b2d3d。
pub fn disabled_bg_color(dark: bool) -> u32 {
    if dark {
        0x2b2d3dff
    } else {
        0xf0f1f6ff
    }
}

/// 弱化正文与禁用态文字色：浅色 #5f6172、深色 #a8aabd，对比度不低于 4.5。
pub fn muted_color(dark: bool) -> u32 {
    if dark {
        0xa8aabdff
    } else {
        0x5f6172ff
    }
}

/// 禁用态描边。
pub fn disabled_border_color(dark: bool) -> u32 {
    if dark {
        0x3a3c50ff
    } else {
        0xd3d6e2ff
    }
}

/// 面板上的次要文字色，对比度高于白底系统次要文字。
pub fn panel_muted_color(dark: bool) -> u32 {
    if dark {
        0xc2c4d8ff
    } else {
        0x4d4f5eff
    }
}

/// 普通控件描边（按钮、输入框）。
pub fn button_border_color(dark: bool) -> u32 {
    if dark {
        0x3a3c50ff
    } else {
        0xd9dbe8ff
    }
}

/// 普通次按钮悬停底色。
pub fn button_hover_bg(dark: bool) -> u32 {
    if dark {
        0x33354bff
    } else {
        0xe9ebf3ff
    }
}

/// 整行/图标悬停的半透明叠加色。
pub fn hover_color(dark: bool) -> u32 {
    if dark {
        0xffffff0d
    } else {
        0x0000000d
    }
}

/// 卡片/面板分隔线，同时用于半透明玻璃卡片的细描边。
pub fn separator_color(dark: bool) -> u32 {
    if dark {
        0x2e3042ff
    } else {
        0xeef0f6ff
    }
}

/// 分段控件轨道底色。
pub fn track_color(dark: bool) -> u32 {
    if dark {
        0x343648ff
    } else {
        0xe5e7f0ff
    }
}

/// 开关关闭时的轨道底色。
pub fn switch_track_color(dark: bool) -> u32 {
    if dark {
        0x4b4e66ff
    } else {
        0xb0b4c6ff
    }
}

/// 风险提示文字色：深色 #ffb340，浅色 #874600。
pub fn warning_color(dark: bool) -> u32 {
    if dark {
        0xffb340ff
    } else {
        0x874600ff
    }
}

/// 风险提示底色：浅色暖米色，深色深棕。
pub fn warning_bg_color(dark: bool) -> u32 {
    if dark {
        0x3a2f22ff
    } else {
        0xfff4e5ff
    }
}

/// 风险提示描边：与提示底色同色系。
pub fn warning_border_color(dark: bool) -> u32 {
    if dark {
        0x6b4d22ff
    } else {
        0xf0d3a6ff
    }
}

/// 危险操作文字色：浅色 #b42318，深色 #ff908c。
pub fn danger_color(dark: bool) -> u32 {
    if dark {
        0xff908cff
    } else {
        0xb42318ff
    }
}

/// 危险描边：危险色约 40% 透明。
pub fn danger_border_color(dark: bool) -> u32 {
    with_alpha(danger_color(dark), 0x66)
}

/// 危险区块底色：浅色淡红，深色暗红。
pub fn danger_zone_bg_color(dark: bool) -> u32 {
    if dark {
        0x3a282bff
    } else {
        0xfff2f0ff
    }
}

/// 危险区块描边。
pub fn danger_zone_border_color(dark: bool) -> u32 {
    if dark {
        0x7a4442ff
    } else {
        0xe9b8b3ff
    }
}

/// 危险按钮悬停底色。
pub fn danger_hover_bg(dark: bool) -> u32 {
    if dark {
        0x453033ff
    } else {
        0xfdeceaff
    }
}

/// 500 ms 图标提示的本地化文本视图与延迟；仅 Windows GPUI 构建可用。
#[cfg(windows)]
pub mod tooltip {
    use std::time::Duration;

    use gpui::{div, prelude::*, px, rgba, AnyView, App, Context, Render, Window};

    use super::{button_border_color, Theme, TEXT_FONT_FAMILY, TOOLTIP_DELAY_MS};

    struct TooltipText {
        text: &'static str,
        theme: Theme,
        dark: bool,
    }

    impl Render for TooltipText {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .px(px(8.))
                .py(px(4.))
                .rounded(px(6.))
                .border_1()
                .border_color(rgba(button_border_color(self.dark)))
                .bg(rgba(self.theme.card))
                .font_family(TEXT_FONT_FAMILY)
                .text_size(px(11.))
                .line_height(px(16.))
                .text_color(rgba(self.theme.text))
                .whitespace_nowrap()
                .child(self.text)
        }
    }

    /// 图标提示显示延迟。
    pub fn delay() -> Duration {
        Duration::from_millis(TOOLTIP_DELAY_MS)
    }

    /// 构造本地化图标提示视图；文本限定为静态本地化文案。
    pub fn new_view(text: &'static str, theme: Theme, dark: bool, cx: &mut App) -> AnyView {
        cx.new(|_| TooltipText { text, theme, dark }).into()
    }
}

/// 计算 0xRRGGBBAA 颜色的 WCAG 相对亮度对比度，仅用于测试可读性下限。
#[cfg(test)]
pub fn contrast_ratio(a: u32, b: u32) -> f32 {
    let lum = |color: u32| -> f32 {
        let channel = |shift: u32| -> f32 {
            let c = ((color >> shift) & 0xff) as f32 / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(24) + 0.7152 * channel(16) + 0.0722 * channel(8)
    };
    let la = lum(a);
    let lb = lum(b);
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// 按缩放系数计算字号像素，取整后夹在 11..17；非有限系数回退 13。
pub fn font_px(scale: f64) -> u32 {
    if !scale.is_finite() {
        return 13;
    }
    (13.0 * scale).round().clamp(11.0, 17.0) as u32
}

/// 由标题生成两个色相值：遍历 UTF-16 单元做 31 进制滚动哈希，第二个色相偏移 40。
pub fn avatar_hues(title: &str) -> (u32, u32) {
    let mut acc: i32 = 0;
    for unit in title.encode_utf16() {
        acc = acc.wrapping_mul(31).wrapping_add(unit as i32);
    }
    let first = acc.unsigned_abs() % 360;
    let second = (first + 40) % 360;
    (first, second)
}

/// 毛玻璃仅在 Win11 及以上、开启透明与合成、且非高对比非远程时允许。
pub fn glass_allowed(
    build: u32,
    transparency: bool,
    high_contrast: bool,
    remote: bool,
    composition: bool,
) -> bool {
    build >= 22000 && transparency && composition && !high_contrast && !remote
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_light_solid_values() {
        let t = palette(false, false);
        assert_eq!(t.panel, 0xf2f3f7ff);
        assert_eq!(t.card, 0xffffffff);
        assert_eq!(t.input, 0xf4f5faff);
        assert_eq!(t.text, 0x1d1d2bff);
        assert_eq!(t.code, 0xf0f1f8ff);
        assert_eq!(t.accent, 0x5856d6ff);
    }

    #[test]
    fn palette_dark_solid_values() {
        let t = palette(true, false);
        assert_eq!(t.panel, 0x1c1d26ff);
        assert_eq!(t.card, 0x262735ff);
        assert_eq!(t.input, 0x2b2d3dff);
        assert_eq!(t.text, 0xf2f3f8ff);
        assert_eq!(t.code, 0x1f2130ff);
        assert_eq!(t.accent, 0x7c7af0ff);
    }

    #[test]
    fn palette_glass_light_alpha() {
        let t = palette(false, true);
        assert_eq!(t.panel, 0xf2f3f7d1);
        assert_eq!(t.card, 0xffffffd6);
        assert_eq!(t.input, 0xf4f5faff);
        assert_eq!(t.text, 0x1d1d2bff);
        assert_eq!(t.code, 0xf0f1f8ff);
        assert_eq!(t.accent, 0x5856d6ff);
    }

    #[test]
    fn palette_glass_dark_alpha() {
        let t = palette(true, true);
        assert_eq!(t.panel, 0x1c1d26db);
        assert_eq!(t.card, 0x262735e6);
        assert_eq!(t.input, 0x2b2d3dff);
        assert_eq!(t.text, 0xf2f3f8ff);
        assert_eq!(t.code, 0x1f2130ff);
        assert_eq!(t.accent, 0x7c7af0ff);
    }

    #[test]
    fn color_mix_and_alpha_helpers() {
        assert_eq!(mix(0x102030ff, 0x405060ff, 0.0), 0x102030ff);
        assert_eq!(mix(0x102030ff, 0x405060ff, 1.0), 0x405060ff);
        assert_eq!(mix(0x000000ff, 0xffffff80, 0.5), 0x808080ff);
        // 保留 base alpha，不采用 target alpha。
        assert_eq!(mix(0xffffffd6, 0x000000ff, 1.0), 0x000000d6);
        assert_eq!(mix(0x112233ff, 0xffffff20, f32::NAN), 0x112233ff);
        assert_eq!(mix(0x112233ff, 0xffffff20, -1.0), 0x112233ff);
        assert_eq!(mix(0x112233ff, 0xffffff20, 2.0), 0xffffff20 | 0xff);
        assert_eq!(with_alpha(0x11223344, 0x7f), 0x1122337f);
        assert_eq!(with_alpha(0x11223344, 0x1ff), 0x112233ff);
        // 必须传入完整 0xRRGGBBAA；验收时同时检查 RGB 通道而非只看 alpha。
        assert_eq!(with_alpha(0x5856d6ff, 0x66), 0x5856d666);
        assert_eq!(with_alpha(0x7c7af0ff, 0x26), 0x7c7af026);
    }

    #[test]
    fn shared_action_risk_and_disabled_colors_are_readable() {
        for dark in [false, true] {
            let theme = palette(dark, false);
            assert!(contrast_ratio(filled_accent(theme, dark), on_accent_color()) >= 4.5);
            assert!(contrast_ratio(muted_color(dark), theme.card | 0xff) >= 4.5);
            assert!(contrast_ratio(muted_color(dark), disabled_bg_color(dark)) >= 4.5);
            assert!(contrast_ratio(panel_muted_color(dark), theme.panel | 0xff) >= 4.5);
            assert!(contrast_ratio(warning_bg_color(dark), warning_color(dark)) >= 4.5);
            assert!(contrast_ratio(danger_color(dark), theme.card | 0xff) >= 4.5);
            assert!(contrast_ratio(danger_zone_bg_color(dark), danger_color(dark)) >= 4.5);
            assert!(contrast_ratio(track_color(dark), theme.text) >= 4.5);
        }
        // 风险提示与危险操作使用不同底色/文字色，避免与普通操作混淆。
        assert_ne!(warning_bg_color(false), danger_zone_bg_color(false));
        assert_ne!(warning_color(false), danger_color(false));
        assert_ne!(warning_bg_color(true), danger_zone_bg_color(true));
        assert_ne!(warning_color(true), danger_color(true));
    }

    #[test]
    fn font_px_boundaries() {
        assert_eq!(font_px(0.0), 11);
        assert_eq!(font_px(0.5), 11);
        assert_eq!(font_px(1.0), 13);
        assert_eq!(font_px(1.5), 17);
        assert_eq!(font_px(10.0), 17);
        assert_eq!(font_px(f64::NAN), 13);
        assert_eq!(font_px(f64::INFINITY), 13);
        assert_eq!(font_px(f64::NEG_INFINITY), 13);
    }

    #[test]
    fn avatar_hues_basic_and_non_bmp() {
        assert_eq!(avatar_hues(""), (0, 40));
        // "A" = 65 -> 65 % 360
        assert_eq!(avatar_hues("A"), (65, 105));
        // 非 BMP 字符（代理对）按两个 UTF-16 单元参与哈希
        let title = "😀";
        let units: Vec<u16> = title.encode_utf16().collect();
        let mut acc: i32 = 0;
        for u in units {
            acc = acc.wrapping_mul(31).wrapping_add(u as i32);
        }
        let expected = acc.unsigned_abs() % 360;
        assert_eq!(avatar_hues(title), (expected, (expected + 40) % 360));
        // 长标题触发溢出时使用回绕算术
        let long = "测".repeat(64);
        let (a, b) = avatar_hues(&long);
        assert!(a < 360);
        assert_eq!(b, (a + 40) % 360);
    }

    #[test]
    fn text_and_icon_fonts_and_tooltip_delay_are_fixed() {
        assert_eq!(TEXT_FONT_FAMILY, "Microsoft YaHei");
        assert_eq!(ICON_FONT_FAMILY, "Segoe MDL2 Assets");
        assert_eq!(TOOLTIP_DELAY_MS, 500);
        // 图标字体只用于图标，不得与正文/数字字体混用。
        assert_ne!(TEXT_FONT_FAMILY, ICON_FONT_FAMILY);
    }

    #[test]
    fn interaction_guard_flags_protect_and_navigation_blocks() {
        let none = InteractionGuard::default();
        assert!(!none.protected());
        assert!(!none.blocks_navigation());
        let cases = [
            InteractionGuard {
                recording: true,
                ..Default::default()
            },
            InteractionGuard {
                dragging: true,
                ..Default::default()
            },
            InteractionGuard {
                editing: true,
                ..Default::default()
            },
            InteractionGuard {
                composing: true,
                ..Default::default()
            },
            InteractionGuard {
                modal: true,
                ..Default::default()
            },
            InteractionGuard {
                busy: true,
                ..Default::default()
            },
        ];
        for guard in cases {
            assert!(guard.protected(), "{guard:?} 应暂停自动收起");
        }
        // 编辑态保护自动收起，但普通草稿编辑不作为 Esc 导航的硬拦截条件。
        let editing = InteractionGuard {
            editing: true,
            ..Default::default()
        };
        assert!(editing.protected());
        assert!(!editing.blocks_navigation());
        for guard in [
            InteractionGuard {
                recording: true,
                ..Default::default()
            },
            InteractionGuard {
                dragging: true,
                ..Default::default()
            },
            InteractionGuard {
                composing: true,
                ..Default::default()
            },
            InteractionGuard {
                modal: true,
                ..Default::default()
            },
            InteractionGuard {
                busy: true,
                ..Default::default()
            },
        ] {
            assert!(guard.blocks_navigation(), "{guard:?} 应拦截导航");
        }
    }

    #[test]
    fn glass_allowed_fallbacks() {
        assert!(glass_allowed(22000, true, false, false, true));
        assert!(glass_allowed(22631, true, false, false, true));
        assert!(!glass_allowed(21999, true, false, false, true));
        assert!(!glass_allowed(19045, true, false, false, true));
        assert!(!glass_allowed(22000, false, false, false, true));
        assert!(!glass_allowed(22000, true, true, false, true));
        assert!(!glass_allowed(22000, true, false, true, true));
        assert!(!glass_allowed(22000, true, false, false, false));
    }
}
