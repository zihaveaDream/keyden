//! 行宽度与账户身份的测量缓存。只测固定数字样本和元数据，动态验证码不进入缓存。

use std::cell::RefCell;
use std::rc::Rc;

use gpui::{font, px, rgba, SharedString, TextRun, Window};
use unicode_segmentation::UnicodeSegmentation;

use super::{avatar::Avatar, row_scale, Row, Theme, FONT_REGULAR, PIN_SIZE};

/// 虚拟列表定位与实际绘制共用的高度，不随剩余秒数或复制状态改变。
pub fn row_height(base_size: f32, compact: bool) -> f32 {
    let height = if compact { 52. } else { 68. };
    height * row_scale(base_size)
}

/// 投影生命周期由 panel/layout 管理。每种投影至多保留最近一次显示配置。
pub struct Presentation {
    issuer: SharedString,
    title: SharedString,
    pub(super) text: SharedString,
    account_start: usize,
    measurement: RefCell<Option<(Key, Rc<MeasuredRow>)>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Key {
    width: f32,
    dpi: f32,
    base_size: f32,
    compact: bool,
    dark: bool,
    high_contrast: bool,
    theme: Theme,
    zh: bool,
    pinned: bool,
}

impl Presentation {
    pub(crate) fn new(issuer: &str, title: &str, text: String, account: &str) -> Self {
        let account_start = text
            .strip_suffix(account)
            .filter(|prefix| !account.is_empty() && (prefix.is_empty() || prefix.ends_with(" · ")))
            .map_or(0, str::len);
        let issuer: SharedString = issuer.to_owned().into();
        let title = if !issuer.is_empty() {
            issuer.clone()
        } else {
            title.to_owned().into()
        };
        Self {
            issuer,
            title,
            text: text.into(),
            account_start,
            measurement: RefCell::default(),
        }
    }

    pub(super) fn measure(
        &self,
        row: &Row,
        window: &Window,
        theme: Theme,
        dark: bool,
    ) -> Rc<MeasuredRow> {
        let key = Key {
            width: row.width,
            dpi: window.scale_factor(),
            base_size: row.base_size,
            compact: row.compact,
            high_contrast: row.high_contrast,
            theme,
            dark,
            zh: row.zh,
            pinned: row.pinned,
        };
        let mut cache = self.measurement.borrow_mut();
        if let Some((prev, view)) = cache.as_ref() {
            if key == *prev {
                return Rc::clone(view);
            }
        }
        let view = Rc::new(MeasuredRow::new(self, window, key));
        *cache = Some((key, Rc::clone(&view)));
        view
    }
}

pub(super) struct MeasuredRow {
    pub(super) avatar: Avatar,
    pub(super) columns: Columns,
    pub(super) secondary: SharedString,
    pub(super) detail: SharedString,
    pub(super) secondary_line: f32,
    pub(super) code_line: f32,
}

impl MeasuredRow {
    fn new(identity: &Presentation, window: &Window, key: Key) -> Self {
        let layout = |text: SharedString, size: f32, bold: bool| {
            let face = font(FONT_REGULAR);
            let run = TextRun {
                len: text.len(),
                font: if bold { face.bold() } else { face },
                color: rgba(key.theme.text).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .layout_line(text, px(size), &[run], None)
        };
        // 取最宽粗体数字而非平均字宽。秒数与验证码共用这组字形度量。
        let nominal = if key.compact { 18. } else { 22. } * row_scale(key.base_size);
        let sample = layout("0123456789 .hdy—".into(), nominal, true);
        let glyph =
            |index| (sample.x_for_index(index + 1) - sample.x_for_index(index)).as_f32() / nominal;
        let widths = Advances {
            digit: (0..10).map(glyph).fold(0., f32::max),
            space: glyph(10),
            dot: glyph(11),
            unit: glyph(12).max(glyph(13)).max(glyph(14)),
            dash: glyph(15),
        };
        let columns = Columns::new(key, widths);
        let code_line =
            ((sample.ascent + sample.descent).as_f32() * columns.code_size / nominal).ceil();
        let label = layout("账户Aa".into(), columns.secondary_size, false);
        let secondary_line = (label.ascent + label.descent).as_f32().ceil();
        let measure = |value: &str| {
            layout(value.to_owned().into(), columns.secondary_size, false)
                .width
                .as_f32()
        };
        let secondary = if identity.text.is_empty()
            || (identity.text.len() <= 4096
                && layout(identity.text.clone(), columns.secondary_size, false)
                    .width
                    .as_f32()
                    <= columns.secondary_width)
        {
            identity.text.clone()
        } else {
            let width = columns.secondary_width;
            ellipsize(&identity.text, identity.account_start, width, &measure).into()
        };
        let detail = if secondary != identity.text && identity.text.len() <= 4096 {
            detail_label(&identity.text, key.width - 20., measure)
        } else {
            identity.text.clone()
        };
        Self {
            avatar: Avatar::new(
                &identity.issuer,
                &identity.title,
                key.theme,
                key.dark,
                key.high_contrast,
            ),
            columns,
            secondary,
            detail,
            secondary_line,
            code_line,
        }
    }
}

#[derive(Clone, Copy)]
struct Advances {
    digit: f32,
    space: f32,
    dot: f32,
    unit: f32,
    dash: f32,
}

#[derive(Clone, Copy)]
pub(super) struct Columns {
    pub(super) padding: f32,
    pub(super) gap: f32,
    pub(super) avatar_size: f32,
    pub(super) ring: Ring,
    pub(super) code_size: f32,
    pub(super) secondary_size: f32,
    secondary_width: f32,
}

impl Columns {
    fn new(key: Key, widths: Advances) -> Self {
        let compact = key.compact;
        let scale = row_scale(key.base_size);
        let mut padding = if compact { 8. } else { 12. } * scale;
        let avatar_size = if compact { 28. } else { 36. } * scale;
        let mut code_size = if compact { 18. } else { 22. } * scale;
        let secondary_size = if compact { 12. } else { 13. } * scale;
        let ring = Ring::new(key.base_size, compact, widths);
        let border = if key.high_contrast { 2. } else { 0. };
        let content = key.width - border - avatar_size - ring.column;
        // 为像素取整多留 2px；先收紧两侧列间距，仍不足时标准模式降至 21px。
        let code_em = widths.digit * 8. + widths.space;
        let desired_gap = (content - 2. * padding - code_size * code_em - 2.) / 2.;
        let gap = desired_gap.clamp(4. * scale, padding);
        if !compact && gap > desired_gap {
            code_size = 21. * scale;
        }
        padding = ((content - 2. * gap - code_size * code_em - 2.) / 2.).clamp(4. * scale, padding);
        let pin = if key.pinned {
            (PIN_SIZE + 4.) * scale
        } else {
            0.
        };
        let secondary_width = content - 2. * (padding + gap) - pin - 2.;
        Self {
            padding,
            gap,
            avatar_size,
            ring,
            code_size,
            secondary_size,
            secondary_width,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Ring {
    pub(super) diameter: f32,
    pub(super) column: f32,
    pub(super) stroke: f32,
    padding: f32,
    normal: f32,
    widths: Advances,
}

impl Ring {
    fn new(base_size: f32, compact: bool, widths: Advances) -> Self {
        let scale = row_scale(base_size);
        // 小字号保留可容纳四位数字的最小直径。
        let diameter = if compact {
            28. * scale.max(1.)
        } else {
            (36. * scale).max(32.)
        };
        Self {
            diameter,
            column: (if compact { 32. } else { 40. } * scale).max(diameter + 2.),
            stroke: if compact { 1.5 } else { 2.2 } * scale,
            padding: if compact { 2. } else { 6. } * scale,
            normal: (if compact { 11. } else { 12.5 } * scale).clamp(9., 17.),
            widths,
        }
    }

    fn width_em(self, label: &str) -> f32 {
        label
            .chars()
            .map(|c| match c {
                '0'..='9' => self.widths.digit,
                '.' => self.widths.dot,
                '—' => self.widths.dash,
                _ => self.widths.unit,
            })
            .sum()
    }

    fn limit(self, font: f32) -> f32 {
        // 用字形上、下沿的弦宽，避免四位数字的外角碰到倒计时弧。
        let inner = self.diameter - 2. * self.stroke;
        ((inner * inner - (font * 0.84).powi(2)).max(0.).sqrt() - self.padding).max(0.)
    }

    pub(super) fn font_size(self, label: &str) -> f32 {
        let em = self.width_em(label);
        if self.normal * em <= self.limit(self.normal) {
            return self.normal;
        }
        let (mut lo, mut hi) = (0., self.normal);
        for _ in 0..12 {
            let mid = (lo + hi) / 2.;
            if mid * em <= self.limit(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        lo
    }
}

/// 只保留能在当前行显示的前后字素。二分按真实字宽选择最长可见内容。
fn longest_fit(
    max: usize,
    candidate: impl Fn(usize) -> String,
    fits: impl Fn(&str) -> bool,
) -> Option<String> {
    let (mut lo, mut hi) = (0, max);
    let mut best = None;
    while lo <= hi {
        let n = (lo + hi) / 2;
        let text = candidate(n);
        if fits(&text) {
            best = Some(text);
            lo = n + 1;
        } else if n == 0 {
            break;
        } else {
            hi = n - 1;
        }
    }
    best
}

/// 极长邮箱若会将域名末尾挤成孤行，先在邮箱分隔符处换行，保留完整文字。
fn detail_label(text: &SharedString, width: f32, measure: impl Fn(&str) -> f32) -> SharedString {
    if let Some((start, end)) = text.rsplit_once('@') {
        if !start.is_empty() && !end.is_empty() && measure(text) > width {
            return format!("{start}\n@{end}").into();
        }
    }
    text.clone()
}

fn ellipsize(
    text: &str,
    account_start: usize,
    max_width: f32,
    measure: impl Fn(&str) -> f32,
) -> String {
    const LIMIT: usize = 256;
    let fits = |candidate: &str| measure(candidate) <= max_width;
    let (metadata, account) = text.split_at(account_start);
    let prefix = |s: &str, count| s.graphemes(true).take(count).map(str::len).sum::<usize>();
    let suffix = |s: &str, count| {
        s.graphemes(true)
            .rev()
            .take(count)
            .map(str::len)
            .sum::<usize>()
    };
    let middle = |value: &str, lead: &str| {
        let count = value.graphemes(true).take(LIMIT + 1).count();
        longest_fit(
            count.saturating_sub(1),
            |n| {
                let start = &value[..prefix(value, n.div_ceil(2))];
                let end = &value[value.len() - suffix(value, n / 2)..];
                format!("{lead}{start}…{end}")
            },
            fits,
        )
    };

    // 标签较短时保持完整，并至少为邮箱开头留一个字素和完整域名。
    if let Some(at) = account
        .rfind('@')
        .filter(|&at| at > 0 && at + 1 < account.len())
    {
        let (local, domain) = account.split_at(at);
        let count = local.graphemes(true).take(LIMIT + 1).count();
        if domain.len() <= 1024 {
            let keep_domain = |lead: &str| {
                longest_fit(
                    count.saturating_sub(2),
                    |n| format!("{lead}{}…{domain}", &local[..prefix(local, n + 1)]),
                    fits,
                )
            };
            if metadata.len() <= 1024 {
                if let Some(result) = keep_domain(metadata) {
                    return result;
                }
                // 长子域名保留 @ 和末尾域名，避免只显示断开的首尾字符。
                if let Some((_, tail)) = domain[1..].split_once('.') {
                    if tail.contains('.') {
                        let short = longest_fit(
                            count.saturating_sub(2),
                            |n| format!("{metadata}{}…@…{tail}", &local[..prefix(local, n + 1)]),
                            fits,
                        );
                        if let Some(short) = short {
                            return short;
                        }
                    }
                }
            }
            // 极长标签先缩短，仍尽量保留账户开头和域名。
            let meta = metadata.trim_end_matches(" · ");
            // 平铺的服务商和标签都能放下时，优先保留完整字段，避免在三个字段中反复省略。
            if meta.contains(" · ") && meta.len() <= 256 && count >= 3 {
                if let Some(value) = longest_fit(
                    count - 3,
                    |n| {
                        let head = &local[..prefix(local, n + 3)];
                        format!("{metadata}{head}…")
                    },
                    fits,
                ) {
                    return value;
                }
            }
            let mut start = local[..prefix(local, 3)].to_owned();
            if start != local {
                start.push('…');
            }
            let count = meta.graphemes(true).take(LIMIT + 1).count();
            if let Some(result) = longest_fit(
                count.saturating_sub(1),
                |n| format!("{}… · {start}{domain}", &meta[..prefix(meta, n + 1)]),
                fits,
            ) {
                return result;
            }
            let tail_count = domain[1..].graphemes(true).take(LIMIT).count();
            let head = &local[..prefix(local, 2)];
            if !metadata.is_empty() && metadata.len() <= 1024 && tail_count > 4 {
                if let Some(result) = longest_fit(
                    tail_count - 4,
                    |n| {
                        let keep = suffix(&domain[1..], n + 4);
                        format!("{metadata}{head}…@…{}", &domain[domain.len() - keep..])
                    },
                    fits,
                ) {
                    return result;
                }
            }
        }
    }
    if !metadata.is_empty()
        && metadata.len() <= 1024
        && account.graphemes(true).take(4).count() >= 4
    {
        if let Some(short) = middle(account, metadata) {
            if short[metadata.len()..].graphemes(true).count() >= 4 {
                return short;
            }
        }
    }
    middle(text, "").unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::palette;
    use crate::ui::token_row::ring_label;

    // 测试注入偏宽的字形度量。运行期度量来自当前 GPUI 字体系统。
    const WIDTHS: Advances = Advances {
        digit: 0.64,
        space: 0.30,
        dot: 0.25,
        unit: 0.65,
        dash: 1.08,
    };

    #[test]
    fn columns_leave_two_gaps_and_an_eight_digit_code() {
        for compact in [false, true] {
            for base_size in [11., 13., 17.] {
                let key = Key {
                    width: 312.,
                    dpi: 1.5,
                    base_size,
                    compact,
                    dark: false,
                    high_contrast: true,
                    theme: palette(false, false),
                    zh: true,
                    pinned: true,
                };
                let c = Columns::new(key, WIDTHS);
                let code = (WIDTHS.digit * 8. + WIDTHS.space) * c.code_size;
                let used = 2. * (c.padding + c.gap) + c.avatar_size + c.ring.column + code + 2.;
                assert!(used <= key.width);
                assert!(c.secondary_width > 0.);
                assert!(c.avatar_size <= row_height(base_size, compact));
                assert!(c.ring.diameter < c.ring.column);
                assert!(c.ring.diameter <= row_height(base_size, compact));
                if base_size == 13. {
                    assert_eq!(
                        row_height(base_size, compact),
                        if compact { 52. } else { 68. }
                    );
                    assert_eq!(c.avatar_size, if compact { 28. } else { 36. });
                    assert_eq!(c.code_size, if compact { 18. } else { 22. });
                    assert_eq!(c.secondary_size, if compact { 12. } else { 13. });
                    assert_eq!(c.ring.column, if compact { 32. } else { 40. });
                    assert_eq!(c.ring.diameter, if compact { 28. } else { 36. });
                    assert_eq!(c.gap, if compact { 8. } else { 12. });
                    assert_eq!(c.padding, c.gap);
                }
            }
        }
        assert_eq!(row_height(f32::NAN, false), 68.);
    }

    #[test]
    fn standard_compresses_gaps_before_code_font() {
        let key = Key {
            width: 314.,
            dpi: 1.,
            base_size: 17.,
            compact: false,
            dark: false,
            high_contrast: false,
            theme: palette(false, false),
            zh: false,
            pinned: false,
        };
        let normal = Columns::new(key, WIDTHS);
        assert!(normal.gap < normal.padding);
        assert_eq!(normal.code_size, 22. * row_scale(17.));
        let narrow = Columns::new(Key { width: 284., ..key }, WIDTHS);
        assert_eq!(narrow.gap, 4. * row_scale(17.));
        assert_eq!(narrow.code_size, 21. * row_scale(17.));
        let text = narrow.code_size * (8. * WIDTHS.digit + WIDTHS.space);
        assert!(text <= narrow.secondary_width + 0.01);
    }

    #[test]
    fn four_digits_and_long_periods_fit_inside_the_arc() {
        for compact in [false, true] {
            for base in [11., 13., 17.] {
                let ring = Ring::new(base, compact, WIDTHS);
                for seconds in [
                    1,
                    24,
                    356,
                    3561,
                    9999,
                    10_000,
                    35_999,
                    36_000,
                    100_000,
                    3_599_999,
                    86_313_600,
                    i32::MAX,
                ] {
                    let label = ring_label(seconds, i32::MAX);
                    assert!(label.chars().count() <= 4);
                    let font = ring.font_size(&label);
                    assert!(font >= 8.5, "{base}/{compact}: {label} at {font}");
                    assert!(ring.width_em(&label) * font <= ring.limit(font) + 0.01);
                    if label.len() <= 2 {
                        assert_eq!(font, ring.normal);
                    }
                }
            }
        }
    }

    #[test]
    fn flat_identity_and_detail_keep_whole_fields() {
        let units = |s: &str| s.graphemes(true).count() as f32;
        let meta = "GitHub · 工作 · ";
        let identity: SharedString = format!("{meta}alexander@engineering.example.com").into();
        let shortened = ellipsize(&identity, meta.len(), 19., units);
        assert!(shortened.starts_with("GitHub · 工作 · ale"));
        let full = detail_label(&identity, 26., units);
        assert_eq!(full.replace('\n', ""), identity.as_ref());
        assert!(full.contains("\n@engineering.example.com"));
        assert_eq!(detail_label(&identity, 128., units), identity);
    }

    #[test]
    fn ellipsis_preserves_metadata_domain_and_unicode_graphemes() {
        let units = |s: &str| s.graphemes(true).count() as f32;
        let prefix = "工作 · ";
        let email = "工作 · alexander.personal@example.com";
        assert_eq!(
            ellipsize(email, prefix.len(), 23., units),
            "工作 · alexa…@example.com"
        );
        let long_tag = "Personal projects · ";
        assert_eq!(
            ellipsize(
                &format!("{long_tag}alice@example.com"),
                long_tag.len(),
                24.,
                units
            ),
            "Pers… · ali…@example.com"
        );
        let emoji = "👩‍💻a\u{301}bcd尾";
        assert_eq!(ellipsize(emoji, 0, 4., units), "👩‍💻a\u{301}…尾");
        assert_eq!(ellipsize("aaaaaa", 0, 0., units), "");
        let long_mail = "工作 · name@team.department.example.com";
        let short = ellipsize(long_mail, prefix.len(), 22., units);
        assert!(short.starts_with("工作 · n") && short.contains('@') && short.ends_with(".com"));
        let long = "中".repeat(5000);
        assert_eq!(ellipsize(&long, 0, 6., units), "中中中…中中");
        let weighted = |s: &str| s.chars().map(|c| if c == 'W' { 4. } else { 1. }).sum();
        assert_eq!(ellipsize("WWWabcde", 0, 6., weighted), "W…e");
    }
}
