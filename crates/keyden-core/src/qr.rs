//! QR 编解码（rxing）：解码图片字节/RGBA 缓冲，编码 otpauth 内容为 PNG

use std::collections::HashSet;

use image::{DynamicImage, Rgba, RgbaImage};

/// 从图片文件字节（PNG/JPEG 等）解码二维码文本
pub fn decode_from_image_bytes(bytes: &[u8]) -> Option<String> {
    let img = image::load_from_memory(bytes).ok()?;
    decode_from_dynamic_image(&img)
}

/// 从内存中的图像解码（如剪贴板 RGBA 数据）
pub fn decode_from_rgba(rgba: &[u8], width: u32, height: u32) -> Option<String> {
    if width == 0 || height == 0 {
        return None;
    }
    let img = image::ImageBuffer::<Rgba<u8>, _>::from_raw(width, height, rgba)?;
    decode_luma(image::imageops::grayscale(&img))
}

/// 从已解码的图像解码二维码（TRY_HARDER + 仅 QR）
pub fn decode_from_dynamic_image(img: &DynamicImage) -> Option<String> {
    decode_luma(img.to_luma8())
}

fn decode_luma(luma: image::GrayImage) -> Option<String> {
    use rxing::{BarcodeFormat, DecodeHints};

    let (width, height) = luma.dimensions();
    let mut hints = DecodeHints::default();
    hints.PossibleFormats = Some(HashSet::from([BarcodeFormat::QR_CODE]));
    hints.TryHarder = Some(true);
    rxing::helpers::detect_in_luma_with_hints(
        luma.into_raw(),
        width,
        height,
        Some(BarcodeFormat::QR_CODE),
        &mut hints,
    )
    .ok()
    .map(|r| r.getText().to_string())
}

/// 将文本编码为二维码 PNG（纠错级别 M 对齐原版 CIFilter 默认；
/// 最近邻缩放到目标边长，黑/白模块清晰对齐）
pub fn encode_qr_png(content: &str, size: u32) -> Result<Vec<u8>, String> {
    use rxing::qrcode::QRCodeWriter;
    use rxing::{BarcodeFormat, EncodeHints, Writer};

    let mut hints = EncodeHints::default();
    hints.ErrorCorrection = Some("M".to_string());

    let writer = QRCodeWriter::default();
    let matrix = writer
        .encode_with_hints(
            content,
            &BarcodeFormat::QR_CODE,
            size as i32,
            size as i32,
            &hints,
        )
        .map_err(|e| format!("二维码生成失败: {}", e))?;

    let mw = matrix.getWidth();
    let mh = matrix.getHeight();
    let mut img = RgbaImage::new(mw, mh);
    for (x, y, pixel) in img.enumerate_pixels_mut() {
        *pixel = if matrix.get(x, y) {
            Rgba([0, 0, 0, 255])
        } else {
            Rgba([255, 255, 255, 255])
        };
    }

    let scaled = if mw != size || mh != size {
        image::imageops::resize(&img, size, size, image::imageops::FilterType::Nearest)
    } else {
        img
    };

    let mut buf = std::io::Cursor::new(Vec::new());
    scaled
        .write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| format!("PNG 编码失败: {}", e))?;
    Ok(buf.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_borrowed_pixels_roundtrip_and_invalid_lengths() {
        let text = "fixture-qr";
        let png = encode_qr_png(text, 256).unwrap();
        let img = image::load_from_memory(&png).unwrap().into_rgba8();
        assert_eq!(
            decode_from_rgba(img.as_raw(), 256, 256).as_deref(),
            Some(text)
        );
        assert!(decode_from_rgba(&[0; 7], 1, 2).is_none());
        assert!(decode_from_rgba(&[], 0, 0).is_none());
    }

    #[test]
    fn encode_decode_roundtrip() {
        let content =
            "otpauth://totp/GitHub:user%40example.com?secret=JBSWY3DPEHPK3PXP&issuer=GitHub";
        let png = encode_qr_png(content, 512).expect("编码失败");
        assert!(png.len() > 100);
        assert_eq!(&png[..4], &[0x89, b'P', b'N', b'G']); // PNG 魔数
        let decoded = decode_from_image_bytes(&png).expect("解码失败");
        assert_eq!(decoded, content);
    }
}
