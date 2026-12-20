//! Windows 快捷键解析：把文本组合解析为修饰键位和虚拟键码。

/// 解析后的快捷键：修饰键位掩码 + 虚拟键码。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Accelerator {
    pub modifiers: u32,
    pub key: u32,
}

/// 解析快捷键文本。
///
/// 规则：按 `+` 拆分并 trim（仅忽略 ASCII 大小写）；前置任意顺序的
/// Ctrl/Control、Shift、Super/Win、Alt，至少一个修饰键且不可重复；
/// 最后一段仅允许单个 ASCII 字母、单个数字或 F1..F24。
pub fn parse(text: &str) -> Result<Accelerator, &'static str> {
    const INVALID: &str = "invalid accelerator";

    let mut modifiers: u32 = 0;
    let mut key: Option<u32> = None;

    for part in text.split('+').map(str::trim) {
        if part.is_empty() {
            return Err(INVALID);
        }
        // 键码之后不允许再出现任何段。
        if key.is_some() {
            return Err(INVALID);
        }
        if let Some(bit) = modifier_bit(part) {
            if modifiers & bit != 0 {
                return Err(INVALID);
            }
            modifiers |= bit;
        } else {
            key = Some(parse_key(part).ok_or(INVALID)?);
        }
    }

    let key = key.ok_or(INVALID)?;
    if modifiers == 0 {
        return Err(INVALID);
    }
    Ok(Accelerator { modifiers, key })
}

/// 映射修饰键别名到对应位，未识别返回 None。
fn modifier_bit(part: &str) -> Option<u32> {
    if part.eq_ignore_ascii_case("ctrl") || part.eq_ignore_ascii_case("control") {
        Some(2)
    } else if part.eq_ignore_ascii_case("shift") {
        Some(4)
    } else if part.eq_ignore_ascii_case("super") || part.eq_ignore_ascii_case("win") {
        Some(8)
    } else if part.eq_ignore_ascii_case("alt") {
        Some(1)
    } else {
        None
    }
}

/// 解析末尾键码段。
fn parse_key(part: &str) -> Option<u32> {
    let bytes = part.as_bytes();
    if bytes.len() != 1 {
        return parse_function_key(part);
    }
    let b = bytes[0];
    if b.is_ascii_alphabetic() {
        Some(b.to_ascii_uppercase() as u32)
    } else if b.is_ascii_digit() {
        Some(b as u32)
    } else {
        None
    }
}

/// 解析 F1..F24，不接受前导 0 或符号。
fn parse_function_key(part: &str) -> Option<u32> {
    let bytes = part.as_bytes();
    if bytes.len() < 2 || !(bytes[0] == b'F' || bytes[0] == b'f') {
        return None;
    }
    let digits = &bytes[1..];
    if digits[0] == b'0' || !digits.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut n: u32 = 0;
    for &d in digits {
        n = n.checked_mul(10)?.checked_add((d - b'0') as u32)?;
    }
    if (1..=24).contains(&n) {
        Some(0x70 + (n - 1))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INVALID: Result<Accelerator, &'static str> = Err("invalid accelerator");

    #[test]
    fn parses_ctrl_shift_k() {
        assert_eq!(
            parse("Ctrl+Shift+K"),
            Ok(Accelerator {
                modifiers: 2 | 4,
                key: 0x4B,
            })
        );
    }

    #[test]
    fn parses_all_modifier_aliases() {
        assert_eq!(
            parse("Ctrl+K"),
            Ok(Accelerator {
                modifiers: 2,
                key: 0x4B,
            })
        );
        assert_eq!(
            parse("Control+K"),
            Ok(Accelerator {
                modifiers: 2,
                key: 0x4B,
            })
        );
        assert_eq!(
            parse("Shift+K"),
            Ok(Accelerator {
                modifiers: 4,
                key: 0x4B,
            })
        );
        assert_eq!(
            parse("Super+K"),
            Ok(Accelerator {
                modifiers: 8,
                key: 0x4B,
            })
        );
        assert_eq!(
            parse("Win+K"),
            Ok(Accelerator {
                modifiers: 8,
                key: 0x4B,
            })
        );
        assert_eq!(
            parse("Alt+K"),
            Ok(Accelerator {
                modifiers: 1,
                key: 0x4B,
            })
        );
        // 任意顺序并可混合别名与大小写、空白。
        assert_eq!(
            parse(" alt + WIN + Shift + Control + k "),
            Ok(Accelerator {
                modifiers: 1 | 8 | 4 | 2,
                key: 0x4B,
            })
        );
    }

    #[test]
    fn parses_digits() {
        assert_eq!(
            parse("Ctrl+0"),
            Ok(Accelerator {
                modifiers: 2,
                key: 0x30,
            })
        );
        assert_eq!(
            parse("Ctrl+9"),
            Ok(Accelerator {
                modifiers: 2,
                key: 0x39,
            })
        );
    }

    #[test]
    fn parses_f1_and_f24() {
        assert_eq!(
            parse("Ctrl+F1"),
            Ok(Accelerator {
                modifiers: 2,
                key: 0x70,
            })
        );
        assert_eq!(
            parse("Ctrl+f24"),
            Ok(Accelerator {
                modifiers: 2,
                key: 0x87,
            })
        );
    }

    #[test]
    fn rejects_duplicate_modifier() {
        assert_eq!(parse("Ctrl+Ctrl+K"), INVALID);
        assert_eq!(parse("Ctrl+Control+K"), INVALID);
        assert_eq!(parse("Shift+Shift+K"), INVALID);
        assert_eq!(parse("Super+Win+K"), INVALID);
        assert_eq!(parse("Alt+Alt+K"), INVALID);
    }

    #[test]
    fn rejects_without_modifier() {
        assert_eq!(parse("K"), INVALID);
        assert_eq!(parse("1"), INVALID);
        assert_eq!(parse("F1"), INVALID);
    }

    #[test]
    fn rejects_invalid_order() {
        assert_eq!(parse("K+Ctrl"), INVALID);
        assert_eq!(parse("Ctrl+K+Shift"), INVALID);
        assert_eq!(parse("Shift+Alt"), INVALID);
    }

    #[test]
    fn rejects_empty_segment() {
        assert_eq!(parse(""), INVALID);
        assert_eq!(parse("Ctrl++K"), INVALID);
        assert_eq!(parse("Ctrl+"), INVALID);
        assert_eq!(parse("+Ctrl+K"), INVALID);
        assert_eq!(parse("Ctrl+ +K"), INVALID);
    }

    #[test]
    fn rejects_unicode() {
        assert_eq!(parse("Ctrl+é"), INVALID);
        assert_eq!(parse("Ctrl+中"), INVALID);
        assert_eq!(parse("Ctrl+Ａ"), INVALID);
    }

    #[test]
    fn rejects_esc() {
        assert_eq!(parse("Ctrl+Esc"), INVALID);
    }

    #[test]
    fn rejects_invalid_function_keys() {
        assert_eq!(parse("Ctrl+F0"), INVALID);
        assert_eq!(parse("Ctrl+F01"), INVALID);
        assert_eq!(parse("Ctrl+F25"), INVALID);
    }
}
