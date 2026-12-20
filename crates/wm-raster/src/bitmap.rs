//! 位图解码、灰度化与二值化（替代原 `ImageTab.setImage` + `CLibraryUtils.binaryImage`）。

use wm_core::{Error, Result};

/// 96 DPI 下每毫米像素数（原 `Settings.mm2px(1)`，dpi = 96）。
pub const PX_PER_MM: f64 = 96.0 / 25.4;

/// 灰度位图（0 = 黑，255 = 白）。
#[derive(Debug, Clone)]
pub struct Bitmap {
    pub width: usize,
    pub height: usize,
    pub gray: Vec<u8>,
}

/// 解码图片字节（png/jpeg/gif/bmp），透明区域合成到白底，超过 `max_size` 时等比缩小。
///
/// 解码前设置尺寸/内存上限，防御恶意超大图片在缩放前就耗尽内存。
pub fn decode(bytes: &[u8], max_size: u32) -> Result<Bitmap> {
    /// 单边像素上限（8192² × 4 通道 ≈ 256MB，足够覆盖 max_size 缩放需求）。
    const MAX_DIM: u32 = 8192;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| Error::InvalidData(format!("图片格式识别失败: {e}")))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIM);
    limits.max_image_height = Some(MAX_DIM);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let img = reader
        .decode()
        .map_err(|e| Error::InvalidData(format!("图片解码失败: {e}")))?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let pixels = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| Error::InvalidData("图片尺寸溢出".into()))?;
    let mut gray = vec![0u8; pixels];
    for (i, px) in rgba.pixels().enumerate() {
        let [r, g, b, a] = px.0;
        let af = f32::from(a) / 255.0;
        let blend = |c: u8| (f32::from(c) * af + 255.0 * (1.0 - af)) as u8;
        let (r, g, b) = (blend(r), blend(g), blend(b));
        // ITU-R BT.601 亮度
        gray[i] = (0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b)) as u8;
    }
    let mut bmp = Bitmap {
        width: w as usize,
        height: h as usize,
        gray,
    };
    let max_dim = bmp.width.max(bmp.height) as u32;
    if max_size > 0 && max_dim > max_size {
        let scale = f64::from(max_size) / f64::from(max_dim);
        let nw = ((bmp.width as f64 * scale).round() as u32).max(1);
        let nh = ((bmp.height as f64 * scale).round() as u32).max(1);
        let src = image::GrayImage::from_raw(w, h, bmp.gray.clone())
            .ok_or_else(|| Error::InvalidData("灰度缓冲尺寸不符".into()))?;
        let resized = image::imageops::resize(&src, nw, nh, image::imageops::FilterType::Triangle);
        bmp = Bitmap {
            width: nw as usize,
            height: nh as usize,
            gray: resized.into_raw(),
        };
    }
    Ok(bmp)
}

/// 二值化：灰度 `<= threshold` 记为墨迹 `1`（对应原 `binaryImage`）。
pub fn binary(gray: &[u8], threshold: u8) -> Vec<u8> {
    gray.iter().map(|&g| u8::from(g <= threshold)).collect()
}

/// 分离式盒式模糊（窗口 `window` px，用于波浪图亮度平滑）。
///
/// 滑动窗口实现：每行/每列 O(n)，总复杂度 O(w×h)，与窗口大小无关。
pub fn box_blur(gray: &[u8], width: usize, height: usize, window: usize) -> Vec<u8> {
    let win = window.max(1);
    if win <= 1 || width == 0 || height == 0 {
        return gray.to_vec();
    }
    let r = win / 2;
    let mut tmp = vec![0u8; gray.len()];
    let mut out = vec![0u8; gray.len()];
    // 横向：窗口 [max(0,x-r), min(w-1,x+r)]，随 x 滑动增减
    for y in 0..height {
        let row = &gray[y * width..(y + 1) * width];
        let mut x1 = r.min(width - 1);
        let mut sum: u32 = row[..=x1].iter().map(|&v| u32::from(v)).sum();
        for x in 0..width {
            let x0 = x.saturating_sub(r);
            tmp[y * width + x] = (sum / (x1 - x0 + 1) as u32) as u8;
            if x + 1 < width {
                let nx0 = (x + 1).saturating_sub(r);
                let nx1 = (x + 1 + r).min(width - 1);
                for &v in &row[x0..nx0] {
                    sum -= u32::from(v);
                }
                for &v in &row[(x1 + 1)..=nx1] {
                    sum += u32::from(v);
                }
                x1 = nx1;
            }
        }
    }
    // 纵向：对 tmp 按列滑动
    for x in 0..width {
        let mut y1 = r.min(height - 1);
        let mut sum: u32 = (0..=y1).map(|yy| u32::from(tmp[yy * width + x])).sum();
        for y in 0..height {
            let y0 = y.saturating_sub(r);
            out[y * width + x] = (sum / (y1 - y0 + 1) as u32) as u8;
            if y + 1 < height {
                let ny0 = (y + 1).saturating_sub(r);
                let ny1 = (y + 1 + r).min(height - 1);
                for yy in y0..ny0 {
                    sum -= u32::from(tmp[yy * width + x]);
                }
                for yy in (y1 + 1)..=ny1 {
                    sum += u32::from(tmp[yy * width + x]);
                }
                y1 = ny1;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_marks_dark_pixels() {
        let gray = [0u8, 100, 127, 128, 255];
        assert_eq!(binary(&gray, 127), vec![1, 1, 1, 0, 0]);
    }

    #[test]
    fn blur_smooths_impulse() {
        let mut gray = vec![255u8; 9];
        gray[4] = 0;
        let out = box_blur(&gray, 3, 3, 3);
        assert!(out[4] > 0 && out[4] < 255);
        assert!(out[0] < 255, "冲激应扩散到角落");
    }

    #[test]
    fn sliding_blur_matches_naive_reference() {
        // 滑动窗口实现必须与逐像素朴素参考完全一致（含边界截断窗口）
        let (w, h) = (37usize, 23usize);
        let gray: Vec<u8> = (0..w * h).map(|i| ((i * 7919) % 256) as u8).collect();
        for win in [2usize, 3, 5, 8, 40] {
            let r = (win / 2) as isize;
            let mut tmp = vec![0u8; gray.len()];
            let mut ref_out = vec![0u8; gray.len()];
            for y in 0..h {
                for x in 0..w {
                    let x0 = (x as isize - r).max(0) as usize;
                    let x1 = (x as isize + r).min(w as isize - 1) as usize;
                    let sum: u32 = gray[y * w + x0..=y * w + x1]
                        .iter()
                        .map(|&v| u32::from(v))
                        .sum();
                    tmp[y * w + x] = (sum / (x1 - x0 + 1) as u32) as u8;
                }
            }
            for y in 0..h {
                let y0 = (y as isize - r).max(0) as usize;
                let y1 = (y as isize + r).min(h as isize - 1) as usize;
                for x in 0..w {
                    let sum: u32 = (y0..=y1).map(|yy| u32::from(tmp[yy * w + x])).sum();
                    ref_out[y * w + x] = (sum / (y1 - y0 + 1) as u32) as u8;
                }
            }
            assert_eq!(box_blur(&gray, w, h, win), ref_out, "win={win}");
        }
    }

    #[test]
    fn decode_png_and_downscale() {
        let img = image::GrayImage::from_fn(20, 10, |x, _| {
            if x < 10 {
                image::Luma([0u8])
            } else {
                image::Luma([255u8])
            }
        });
        let mut bytes = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        let bmp = decode(&bytes, 10).unwrap();
        assert_eq!(bmp.width, 10);
        assert_eq!(bmp.height, 5);
        assert_eq!(bmp.gray[0], 0);
        assert_eq!(bmp.gray[9], 255);
    }
}
