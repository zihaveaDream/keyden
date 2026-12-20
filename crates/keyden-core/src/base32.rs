//! Base32 编解码与规范化（RFC 4648 字母表），行为对齐原版 TOTPService.swift

const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// 规范化：大写、去空格（secret 去重判定的基础）
pub fn normalize(input: &str) -> String {
    let mut normalized = input.to_uppercase();
    normalized.retain(|c| c != ' ');
    normalized
}

/// 解码 Base32（容忍 `=` 填充；其余非法字符返回 None）——与 Swift base32Decode 一致
pub fn decode(input: &str) -> Option<Vec<u8>> {
    let uppercase;
    let cleaned = if input.is_ascii() {
        input
    } else {
        uppercase = input.to_uppercase();
        &uppercase
    };
    let mut result = Vec::with_capacity(cleaned.len() / 8 * 5 + 5);
    let mut buffer: u64 = 0;
    let mut bits_left: u32 = 0;

    for ch in cleaned.bytes() {
        let value = match ch {
            b'=' | b' ' => continue,
            b'A'..=b'Z' => u64::from(ch - b'A'),
            b'a'..=b'z' => u64::from(ch - b'a'),
            b'2'..=b'7' => u64::from(ch - b'2' + 26),
            _ => return None,
        };
        buffer = (buffer << 5) | value;
        bits_left += 5;

        if bits_left >= 8 {
            bits_left -= 8;
            result.push(((buffer >> bits_left) & 0xff) as u8);
        }
    }

    if result.is_empty() {
        None
    } else {
        Some(result)
    }
}

/// 编码为 Base32（无填充）——与 Swift base32Encode 一致
pub fn encode(data: &[u8]) -> String {
    let mut result = String::new();
    let mut buffer: u64 = 0;
    let mut bits_left: u32 = 0;

    for &byte in data {
        buffer = (buffer << 8) | byte as u64;
        bits_left += 8;

        while bits_left >= 5 {
            bits_left -= 5;
            let index = ((buffer >> bits_left) & 0x1f) as usize;
            result.push(ALPHABET[index] as char);
        }
    }

    if bits_left > 0 {
        let index = ((buffer << (5 - bits_left)) & 0x1f) as usize;
        result.push(ALPHABET[index] as char);
    }

    result
}

/// 校验是否为合法 Base32（忽略空格与 `=`）——与 Swift isValidBase32 一致
pub fn is_valid(input: &str) -> bool {
    let cleaned = normalize(input).replace('=', "");
    !cleaned.is_empty() && cleaned.bytes().all(|b| ALPHABET.contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let data = b"hello world";
        assert_eq!(decode(&encode(data)).unwrap(), data.to_vec());
    }

    #[test]
    fn decode_known_vectors() {
        // RFC 4648 test vectors（无填充形式）
        assert_eq!(decode("MY======").unwrap(), b"f".to_vec());
        assert_eq!(decode("MZXQ====").unwrap(), b"fo".to_vec());
        assert_eq!(decode("MZXW6===").unwrap(), b"foo".to_vec());
        assert_eq!(decode("MZXW6YQ=").unwrap(), b"foob".to_vec());
        assert_eq!(decode("MZXW6YTB").unwrap(), b"fooba".to_vec());
        assert_eq!(decode("MZXW6YTBOI======").unwrap(), b"foobar".to_vec());
    }

    #[test]
    fn decode_tolerates_spaces_lowercase_and_padding() {
        assert_eq!(decode("m zxw 6y tb").unwrap(), b"fooba".to_vec());
    }

    #[test]
    fn decode_rejects_invalid() {
        assert!(decode("123").is_none()); // 1 不是 Base32 字符
        assert!(decode("").is_none());
        assert!(decode("====").is_none());
    }

    #[test]
    fn encode_known() {
        // 与 Swift 版一致：无填充输出
        assert_eq!(encode(b"foobar"), "MZXW6YTBOI");
        assert_eq!(encode(&[0x66]), "MY");
    }

    #[test]
    fn validation() {
        assert!(is_valid("JBSW Y3DP"));
        assert!(is_valid("jbswy3dp"));
        assert!(!is_valid("jbsw 123"));
        assert!(!is_valid(""));
    }
}
