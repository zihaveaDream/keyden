use std::ops::Range;

/// 将 UTF-16 码元范围换算为 UTF-8 字节范围（结束位置不包含）。
pub fn utf16_to_bytes(text: &str, range: Range<usize>) -> Option<Range<usize>> {
    if range.start > range.end {
        return None;
    }
    let start = utf16_index_to_byte(text, range.start)?;
    let end = utf16_index_to_byte(text, range.end)?;
    Some(start..end)
}

/// 将 UTF-8 字节范围换算为 UTF-16 码元范围（结束位置不包含）。
pub fn bytes_to_utf16(text: &str, range: Range<usize>) -> Option<Range<usize>> {
    if range.start > range.end {
        return None;
    }
    let start = byte_index_to_utf16(text, range.start)?;
    let end = byte_index_to_utf16(text, range.end)?;
    Some(start..end)
}

/// 查找 UTF-16 合法边界对应的字节位置；落在代理对中间时返回 None。
fn utf16_index_to_byte(text: &str, target: usize) -> Option<usize> {
    if target == 0 {
        return Some(0);
    }
    let mut utf16 = 0usize;
    for (byte, ch) in text.char_indices() {
        let next = utf16 + ch.len_utf16();
        if target == next {
            return Some(byte + ch.len_utf8());
        }
        if target < next {
            return None;
        }
        utf16 = next;
    }
    None
}

/// 查找 UTF-8 合法边界对应的 UTF-16 位置；落在字符内部时返回 None。
fn byte_index_to_utf16(text: &str, target: usize) -> Option<usize> {
    if target == 0 {
        return Some(0);
    }
    let mut utf16 = 0usize;
    for (byte, ch) in text.char_indices() {
        let next = byte + ch.len_utf8();
        if target == next {
            return Some(utf16 + ch.len_utf16());
        }
        if target < next {
            return None;
        }
        utf16 += ch.len_utf16();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{bytes_to_utf16, utf16_to_bytes};

    /// 收集所有合法边界，元素为（UTF-8 字节位置，UTF-16 码元位置）。
    fn valid_boundaries(text: &str) -> Vec<(usize, usize)> {
        let mut positions = vec![(0, 0)];
        let mut byte = 0usize;
        let mut utf16 = 0usize;
        for ch in text.chars() {
            byte += ch.len_utf8();
            utf16 += ch.len_utf16();
            positions.push((byte, utf16));
        }
        positions
    }

    #[test]
    fn ascii_conversion() {
        let text = "abc";
        assert_eq!(utf16_to_bytes(text, 0..3), Some(0..3));
        assert_eq!(utf16_to_bytes(text, 1..2), Some(1..2));
        assert_eq!(utf16_to_bytes(text, 3..3), Some(3..3));
        assert_eq!(bytes_to_utf16(text, 0..3), Some(0..3));
        assert_eq!(bytes_to_utf16(text, 1..2), Some(1..2));
        assert_eq!(bytes_to_utf16(text, 3..3), Some(3..3));
    }

    #[test]
    fn chinese_conversion() {
        let text = "中文a";
        assert_eq!(utf16_to_bytes(text, 0..3), Some(0..7));
        assert_eq!(utf16_to_bytes(text, 0..2), Some(0..6));
        assert_eq!(utf16_to_bytes(text, 1..3), Some(3..7));
        assert_eq!(utf16_to_bytes(text, 2..2), Some(6..6));
        assert_eq!(bytes_to_utf16(text, 0..7), Some(0..3));
        assert_eq!(bytes_to_utf16(text, 0..6), Some(0..2));
        assert_eq!(bytes_to_utf16(text, 3..7), Some(1..3));
        assert_eq!(bytes_to_utf16(text, 6..6), Some(2..2));
        // 汉字多字节内部不是合法边界
        assert_eq!(bytes_to_utf16(text, 1..1), None);
        assert_eq!(bytes_to_utf16(text, 4..7), None);
    }

    #[test]
    fn non_bmp_conversion_and_surrogate_split() {
        // a + 非BMP字符（UTF-16 代理对）+ b
        let text = "a\u{1F600}b";
        assert_eq!(utf16_to_bytes(text, 0..4), Some(0..6));
        assert_eq!(utf16_to_bytes(text, 1..3), Some(1..5));
        assert_eq!(utf16_to_bytes(text, 1..1), Some(1..1));
        assert_eq!(utf16_to_bytes(text, 3..4), Some(5..6));

        // 落在代理对中间或末尾被截断的位置都不合法
        assert_eq!(utf16_to_bytes(text, 1..2), None);
        assert_eq!(utf16_to_bytes(text, 2..2), None);
        assert_eq!(utf16_to_bytes(text, 2..3), None);
        assert_eq!(utf16_to_bytes(text, 0..2), None);

        assert_eq!(bytes_to_utf16(text, 0..6), Some(0..4));
        assert_eq!(bytes_to_utf16(text, 1..5), Some(1..3));
        assert_eq!(bytes_to_utf16(text, 5..6), Some(3..4));
        assert_eq!(bytes_to_utf16(text, 1..1), Some(1..1));
        assert_eq!(bytes_to_utf16(text, 5..5), Some(3..3));

        // 非BMP字符的 UTF-8 内部位置不合法
        assert_eq!(bytes_to_utf16(text, 2..2), None);
        assert_eq!(bytes_to_utf16(text, 3..3), None);
        assert_eq!(bytes_to_utf16(text, 4..5), None);
    }

    #[test]
    fn combining_mark_conversion() {
        // e + 组合重音符 + x
        let text = "e\u{0301}x";
        assert_eq!(utf16_to_bytes(text, 0..3), Some(0..4));
        assert_eq!(utf16_to_bytes(text, 1..2), Some(1..3));
        assert_eq!(utf16_to_bytes(text, 2..3), Some(3..4));
        assert_eq!(utf16_to_bytes(text, 1..1), Some(1..1));
        assert_eq!(utf16_to_bytes(text, 2..2), Some(3..3));

        assert_eq!(bytes_to_utf16(text, 0..4), Some(0..3));
        assert_eq!(bytes_to_utf16(text, 1..3), Some(1..2));
        assert_eq!(bytes_to_utf16(text, 3..4), Some(2..3));
        assert_eq!(bytes_to_utf16(text, 4..4), Some(3..3));

        // 组合音标字符内部不是合法字节边界
        assert_eq!(bytes_to_utf16(text, 2..2), None);
        assert_eq!(bytes_to_utf16(text, 2..4), None);
    }

    #[test]
    fn crlf_conversion() {
        let text = "\r\n中";
        assert_eq!(utf16_to_bytes(text, 0..2), Some(0..2));
        assert_eq!(utf16_to_bytes(text, 0..1), Some(0..1));
        assert_eq!(utf16_to_bytes(text, 1..3), Some(1..5));
        assert_eq!(utf16_to_bytes(text, 2..3), Some(2..5));
        assert_eq!(utf16_to_bytes(text, 3..3), Some(5..5));

        assert_eq!(bytes_to_utf16(text, 0..2), Some(0..2));
        assert_eq!(bytes_to_utf16(text, 1..2), Some(1..2));
        assert_eq!(bytes_to_utf16(text, 2..5), Some(2..3));
        assert_eq!(bytes_to_utf16(text, 5..5), Some(3..3));

        // 汉字多字节内部位置非法
        assert_eq!(bytes_to_utf16(text, 3..3), None);
        assert_eq!(bytes_to_utf16(text, 4..5), None);
    }

    #[test]
    fn empty_string_conversion() {
        let text = "";
        assert_eq!(utf16_to_bytes(text, 0..0), Some(0..0));
        assert_eq!(bytes_to_utf16(text, 0..0), Some(0..0));
        assert_eq!(utf16_to_bytes(text, 0..1), None);
        assert_eq!(utf16_to_bytes(text, 1..1), None);
        assert_eq!(utf16_to_bytes(text, 1..0), None);
        assert_eq!(bytes_to_utf16(text, 0..1), None);
        assert_eq!(bytes_to_utf16(text, 1..1), None);
        assert_eq!(bytes_to_utf16(text, 1..0), None);
    }

    #[test]
    fn invalid_positions_and_reversed_ranges() {
        let text = "中\u{1F600}e\u{0301}";
        let byte_len = text.len();
        let utf16_len: usize = text.chars().map(|ch| ch.len_utf16()).sum();

        // 反向范围
        assert_eq!(utf16_to_bytes(text, 2..1), None);
        assert_eq!(bytes_to_utf16(text, 2..1), None);
        assert_eq!(utf16_to_bytes(text, utf16_len..0), None);
        assert_eq!(bytes_to_utf16(text, byte_len..0), None);

        // 越界范围
        assert_eq!(utf16_to_bytes(text, utf16_len + 1..utf16_len + 1), None);
        assert_eq!(utf16_to_bytes(text, 0..utf16_len + 1), None);
        assert_eq!(utf16_to_bytes(text, utf16_len + 1..utf16_len + 2), None);
        assert_eq!(bytes_to_utf16(text, byte_len + 1..byte_len + 1), None);
        assert_eq!(bytes_to_utf16(text, 0..byte_len + 1), None);
        assert_eq!(bytes_to_utf16(text, byte_len + 1..byte_len + 2), None);

        // 非 UTF-16 边界：中占 1 码元，非BMP字符占 2 码元，位置 2 落在代理对中间
        assert_eq!(utf16_to_bytes(text, 0..2), None);
        assert_eq!(utf16_to_bytes(text, 2..2), None);
        // 非 UTF-8 边界：中占 0..3，字节位置 1、2 落在字符内部
        assert_eq!(bytes_to_utf16(text, 0..2), None);
        assert_eq!(bytes_to_utf16(text, 2..2), None);

        // 范围内只要一端非法就整体失败
        assert_eq!(utf16_to_bytes(text, 1..2), None);
        assert_eq!(utf16_to_bytes(text, 2..4), None);
        assert_eq!(bytes_to_utf16(text, 2..7), None);
        assert_eq!(bytes_to_utf16(text, 3..4), None);
    }

    #[test]
    fn all_valid_boundaries_roundtrip() {
        let text = "A中\u{1F600}e\u{0301}\r\nZ";
        let boundaries = valid_boundaries(text);

        // 所有合法位置的光标范围与所有合法起止范围双向往返
        for (index, &(start_byte, start_utf16)) in boundaries.iter().enumerate() {
            assert_eq!(
                utf16_to_bytes(text, start_utf16..start_utf16),
                Some(start_byte..start_byte)
            );
            assert_eq!(
                bytes_to_utf16(text, start_byte..start_byte),
                Some(start_utf16..start_utf16)
            );

            // 反向范围一律失败
            if index > 0 {
                let (prev_byte, prev_utf16) = boundaries[index - 1];
                assert_eq!(utf16_to_bytes(text, start_utf16..prev_utf16), None);
                assert_eq!(bytes_to_utf16(text, start_byte..prev_byte), None);
            }

            for &(end_byte, end_utf16) in &boundaries[index..] {
                assert_eq!(
                    utf16_to_bytes(text, start_utf16..end_utf16),
                    Some(start_byte..end_byte)
                );
                assert_eq!(
                    bytes_to_utf16(text, start_byte..end_byte),
                    Some(start_utf16..end_utf16)
                );
            }
        }

        // 所有非法字节位置（含越界）都返回 None
        for index in 0..=text.len() + 2 {
            if !boundaries.iter().any(|&(byte, _)| byte == index) {
                assert_eq!(bytes_to_utf16(text, index..index), None);
                assert_eq!(bytes_to_utf16(text, 0..index), None);
            }
        }

        // 所有非法 UTF-16 位置（含越界）都返回 None
        let utf16_len: usize = boundaries.last().map_or(0, |&(_, utf16)| utf16);
        for index in 0..=utf16_len + 2 {
            if !boundaries.iter().any(|&(_, utf16)| utf16 == index) {
                assert_eq!(utf16_to_bytes(text, index..index), None);
                assert_eq!(utf16_to_bytes(text, 0..index), None);
            }
        }
    }
}
