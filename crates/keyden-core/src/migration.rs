//! Google Authenticator 迁移格式解析（otpauth-migration://offline?data=<base64 protobuf>）。
//! 手写 protobuf wire-format 解析器，逐行移植自 GoogleAuthMigrationService.swift。

use crate::base32;
use crate::models::{OTPAuthURL, TOTPAlgorithm};

/// 解析 otpauth-migration:// URL，返回其中的账户列表
pub fn parse_migration_url(url: &str) -> Option<Vec<OTPAuthURL>> {
    if !url.to_lowercase().starts_with("otpauth-migration://") {
        return None;
    }

    let query = url.split_once('?')?.1;
    let data_param = query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(name, _)| *name == "data")
        .map(|(_, value)| {
            percent_encoding::percent_decode_str(value)
                .decode_utf8_lossy()
                .to_string()
        })?;

    decode_protobuf_base64(&data_param)
        .as_deref()
        .and_then(parse_protobuf)
        .filter(|r| !r.is_empty())
}

/// base64 解码（忽略未知字符，自动补 padding，兼容 urlsafe 字母表）
fn decode_protobuf_base64(input: &str) -> Option<Vec<u8>> {
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
    use base64::Engine;

    // Google 导出使用标准字母表 + 可能 padding；剪贴板来源有时是 urlsafe
    let normalized: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    let padded = pad_base64(&normalized);
    for candidate in [normalized.as_str(), padded.as_str()] {
        if let Ok(data) = STANDARD.decode(candidate) {
            return Some(data);
        }
        if let Ok(data) = URL_SAFE.decode(candidate) {
            return Some(data);
        }
        if let Ok(data) = STANDARD_NO_PAD.decode(candidate) {
            return Some(data);
        }
        if let Ok(data) = URL_SAFE_NO_PAD.decode(candidate) {
            return Some(data);
        }
    }
    None
}

fn pad_base64(s: &str) -> String {
    let mut s = s.to_string();
    let remainder = s.len() % 4;
    if remainder > 0 {
        s.push_str(&"=".repeat(4 - remainder));
    }
    s
}

fn read_varint(data: &[u8], offset: usize) -> Option<(u64, usize)> {
    let mut result: u64 = 0;
    let mut shift: u32 = 0;
    let mut pos = offset;

    while pos < data.len() {
        let byte = data[pos];
        pos += 1;
        result |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Some((result, pos));
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
    None
}

fn read_tag(data: &[u8], offset: usize) -> Option<(usize, usize, usize)> {
    let (tag, new_offset) = read_varint(data, offset)?;
    let wire_type = (tag & 0x07) as usize;
    let field_number = (tag >> 3) as usize;
    Some((field_number, wire_type, new_offset))
}

fn skip_field(data: &[u8], offset: usize, wire_type: usize) -> Option<usize> {
    match wire_type {
        0 => read_varint(data, offset).map(|(_, o)| o),
        1 => Some(offset + 8),
        2 => {
            let (length, length_offset) = read_varint(data, offset)?;
            Some(length_offset + length as usize)
        }
        5 => Some(offset + 4),
        _ => None,
    }
}

/// MigrationPayload: field 1 = repeated OtpParameters（length-delimited）
fn parse_protobuf(data: &[u8]) -> Option<Vec<OTPAuthURL>> {
    let mut results = Vec::new();
    let mut offset = 0;

    while offset < data.len() {
        let (field_number, wire_type, new_offset) = read_tag(data, offset)?;
        offset = new_offset;

        if field_number == 1 && wire_type == 2 {
            let (length, length_offset) = read_varint(data, offset)?;
            offset = length_offset;
            let end = offset.checked_add(length as usize)?;
            if end > data.len() {
                break;
            }
            if let Some(otp) = parse_otp_parameters(&data[offset..end]) {
                results.push(otp);
            }
            offset = end;
        } else {
            offset = skip_field(data, offset, wire_type)?;
        }
    }

    Some(results)
}

/// OtpParameters: 1=secret(bytes) 2=name(str) 3=issuer(str)
/// 4=algorithm(varint 1/2/3=SHA1/256/512) 5=digits(varint 1/2=6/8)
/// 6=type(varint 2=TOTP) 7=counter —— 仅接受 TOTP
fn parse_otp_parameters(data: &[u8]) -> Option<OTPAuthURL> {
    let mut secret: Option<Vec<u8>> = None;
    let mut name = String::new();
    let mut issuer = String::new();
    let mut algorithm = TOTPAlgorithm::Sha1;
    let mut digits = 6;
    let mut otp_type: u64 = 0;

    let mut offset = 0;
    while offset < data.len() {
        let (field_number, wire_type, new_offset) = read_tag(data, offset)?;
        offset = new_offset;

        match field_number {
            1 | 2 | 3 if wire_type == 2 => {
                let (length, length_offset) = read_varint(data, offset)?;
                offset = length_offset;
                let end = offset.checked_add(length as usize)?;
                if end > data.len() {
                    break;
                }
                match field_number {
                    1 => secret = Some(data[offset..end].to_vec()),
                    2 => name = String::from_utf8_lossy(&data[offset..end]).to_string(),
                    3 => issuer = String::from_utf8_lossy(&data[offset..end]).to_string(),
                    _ => {}
                }
                offset = end;
            }
            4 if wire_type == 0 => {
                let (value, new_offset) = read_varint(data, offset)?;
                offset = new_offset;
                algorithm = match value {
                    2 => TOTPAlgorithm::Sha256,
                    3 => TOTPAlgorithm::Sha512,
                    _ => TOTPAlgorithm::Sha1,
                };
            }
            5 if wire_type == 0 => {
                let (value, new_offset) = read_varint(data, offset)?;
                offset = new_offset;
                digits = match value {
                    2 => 8,
                    _ => 6,
                };
            }
            6 if wire_type == 0 => {
                let (value, new_offset) = read_varint(data, offset)?;
                offset = new_offset;
                otp_type = value;
            }
            _ => {
                offset = skip_field(data, offset, wire_type)?;
            }
        }
    }

    // 仅支持 TOTP（type=2）；type=0 视为默认 TOTP（与原版一致）
    if secret.is_none() || (otp_type != 2 && otp_type != 0) {
        return None;
    }
    let secret = secret.unwrap();

    let mut result = OTPAuthURL::default();
    // name 常为 "issuer:account" 形式
    if let Some((raw_issuer, account)) = name.split_once(':') {
        if issuer.is_empty() {
            result.issuer = raw_issuer.trim().to_string();
        }
        result.account = account.trim().to_string();
    } else {
        result.account = name.trim().to_string();
    }
    if !issuer.is_empty() {
        result.issuer = issuer.trim().to_string();
    }
    result.secret = base32::encode(&secret);
    result.digits = digits;
    result.algorithm = algorithm;
    result.period = 30; // Google Authenticator 固定 30 秒
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 手工构造一个最小 MigrationPayload protobuf：
    /// field1(otp_parameters) = OtpParameters{ secret="hello", name="GitHub:user@x.com",
    /// issuer="GitHub", algorithm=1(SHA1), digits=1(6), type=2(TOTP) }
    fn build_payload() -> Vec<u8> {
        let mut otp = Vec::new();
        // 1: secret bytes "hello"
        otp.push(0x0a);
        otp.push(5);
        otp.extend_from_slice(b"hello");
        // 2: name
        let name = b"GitHub:user@x.com";
        otp.push(0x12);
        otp.push(name.len() as u8);
        otp.extend_from_slice(name);
        // 3: issuer
        otp.push(0x1a);
        otp.push(6);
        otp.extend_from_slice(b"GitHub");
        // 4: algorithm=1
        otp.push(0x20);
        otp.push(1);
        // 5: digits=1
        otp.push(0x28);
        otp.push(1);
        // 6: type=2 (TOTP)
        otp.push(0x30);
        otp.push(2);

        let mut payload = Vec::new();
        payload.push(0x0a); // field 1, wire 2
        payload.push(otp.len() as u8);
        payload.extend_from_slice(&otp);
        payload
    }

    #[test]
    fn parses_known_payload() {
        use base64::engine::general_purpose::STANDARD;
        use base64::Engine;
        let payload = build_payload();
        let b64 = STANDARD.encode(&payload);
        let url = format!("otpauth-migration://offline?data={}", b64);

        let results = parse_migration_url(&url).expect("应解析成功");
        assert_eq!(results.len(), 1);
        let otp = &results[0];
        assert_eq!(otp.issuer, "GitHub");
        assert_eq!(otp.account, "user@x.com");
        assert_eq!(otp.secret, base32::encode(b"hello")); // NBSWY3DP
        assert_eq!(otp.digits, 6);
        assert_eq!(otp.period, 30);
        assert_eq!(otp.algorithm, TOTPAlgorithm::Sha1);
    }

    #[test]
    fn skips_hotp_entries() {
        let mut otp = Vec::new();
        otp.push(0x0a);
        otp.push(5);
        otp.extend_from_slice(b"hello");
        otp.push(0x30); // type=1 (HOTP)
        otp.push(1);
        let mut payload = vec![0x0a, otp.len() as u8];
        payload.extend_from_slice(&otp);

        use base64::engine::general_purpose::STANDARD;
        use base64::Engine;
        let url = format!(
            "otpauth-migration://offline?data={}",
            STANDARD.encode(&payload)
        );
        let results = parse_migration_url(&url);
        // HOTP 被跳过 → 空结果按原版语义返回 None
        assert!(matches!(&results, Some(v) if v.is_empty()) || results.is_none());
    }

    #[test]
    fn rejects_non_migration_urls() {
        assert!(parse_migration_url("otpauth://totp/X?secret=JBSWY3DP").is_none());
        assert!(parse_migration_url("https://example.com?data=AAA").is_none());
        assert!(parse_migration_url("otpauth-migration://offline").is_none());
        assert!(parse_migration_url("otpauth-migration://offline?data=!!!").is_none());
    }
}
