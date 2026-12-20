//! `wm-raster`：位图 → 矢量（M4）。
//!
//! 对照原 `processTabs` 的四个图像标签页：
//! - **边缘图**（EdgeTab）：二值化 → 轮廓（potrace `--alphamax 0` 的多边形替代）；可选先细化。
//! - **单线字**（ThinningTab）：二值化 → Zhang–Suen 细化 → 骨架追踪 → 平滑/简化。
//! - **波浪图**（SquiggleTab）：亮度平滑 → 按行采样振幅。
//! - **实心图**（LinesTab）：二值化 → 轮廓 → 偶奇填充 → 蛇形扫描线（轮廓一并输出）。
//!
//! 原程序以 96dpi 把像素换算成 mm 后由用户在画布上摆放；本实现把结果**等比适配并居中**
//! 到页面模板的可书写区域（[`place_on_page`]），便于无界面管线直接导出。
#![forbid(unsafe_code)]

pub mod bitmap;
pub mod contour;
pub mod squiggle;
pub mod thinning;
pub mod trace;

use wm_core::{Artwork, ImageMode, ImageParams, Polyline, Result, ScanMode};
use wm_geometry::{fill_polylines_evenodd, scanlines, simplify, smooth};

pub use bitmap::{decode, Bitmap, PX_PER_MM};

/// 轮廓 RDP 简化容差（px）。原 potrace `--opttolerance 0.2` 作用于曲线优化，
/// 这里对像素级 crack 轮廓取 0.5px 以消除阶梯锯齿（近似，见 implementation-status）。
pub const CONTOUR_TOLERANCE: f64 = 0.5;

/// 按 [`ImageParams`] 将图片字节矢量化并放置到页面。
pub fn vectorize(image_bytes: &[u8], params: &ImageParams) -> Result<Artwork> {
    let bmp = decode(image_bytes, params.max_size)?;
    let lines = vectorize_px(&bmp, &params.mode);
    place_on_page(&lines, &params.page)
}

/// 仅做像素域矢量化（坐标单位 px），供测试与 GUI 中间预览使用。
pub fn vectorize_px(bmp: &Bitmap, mode: &ImageMode) -> Vec<Polyline> {
    match mode {
        ImageMode::Edge(p) => {
            if p.thin {
                let mask = bitmap::binary(&bmp.gray, p.thin_threshold);
                let sk = thinning::skeletonize(&mask, bmp.width, bmp.height);
                trace::trace_skeleton(&sk, bmp.width, bmp.height)
                    .into_iter()
                    .map(|pts| Polyline {
                        points: simplify(&pts, CONTOUR_TOLERANCE),
                        closed: false,
                    })
                    .filter(|l| l.points.len() >= 2)
                    .collect()
            } else {
                let threshold = (f64::from(p.threshold).clamp(0.0, 1.0) * 255.0).round() as u8;
                let mask = bitmap::binary(&bmp.gray, threshold);
                contour::contours(&mask, bmp.width, bmp.height, p.denoise, CONTOUR_TOLERANCE)
            }
        }
        ImageMode::Thinning(p) => {
            let mask = bitmap::binary(&bmp.gray, p.gray_threshold);
            let sk = thinning::skeletonize(&mask, bmp.width, bmp.height);
            let paths = trace::trace_skeleton(&sk, bmp.width, bmp.height);
            let iterations = p.smooth.round().max(0.0) as usize;
            paths
                .into_iter()
                .map(|pts| {
                    let mut pts = pts;
                    for _ in 0..iterations {
                        pts = smooth(&pts, 3);
                    }
                    Polyline {
                        points: simplify(&pts, f64::from(p.simplify)),
                        closed: false,
                    }
                })
                .filter(|l| l.points.len() >= 2)
                .collect()
        }
        ImageMode::Squiggle(p) => squiggle::squiggle(bmp, p),
        ImageMode::Lines(p) => {
            let mask = bitmap::binary(&bmp.gray, p.gray_threshold);
            let cs = contour::contours(&mask, bmp.width, bmp.height, 2, 0.2);
            if p.scan_mode == ScanMode::Contour {
                return cs;
            }
            let filled = fill_polylines_evenodd(&cs, bmp.width, bmp.height);
            let step = (PX_PER_MM / f64::from(p.tool_size).max(0.1))
                .round()
                .max(1.0) as usize;
            let mut out = cs;
            out.extend(scanlines(
                &filled,
                bmp.width,
                bmp.height,
                step,
                p.scan_mode == ScanMode::Vertical,
            ));
            out
        }
    }
}

/// 把 px 坐标折线等比适配、居中放置到页面可书写区域（mm）。
///
/// 实现已下沉到 [`wm_geometry::place_on_page`]（与矢量导入共用），此处保留导出以兼容公共 API。
pub use wm_geometry::place_on_page;

#[cfg(test)]
mod tests {
    use super::*;
    use wm_core::{EdgeParams, LinesParams, PageTemplate, SquiggleParams, ThinningParams};

    fn png_bytes(w: u32, h: u32, f: impl Fn(u32, u32) -> u8) -> Vec<u8> {
        let img = image::GrayImage::from_fn(w, h, |x, y| image::Luma([f(x, y)]));
        let mut bytes = Vec::new();
        img.write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
        bytes
    }

    fn params(mode: ImageMode) -> ImageParams {
        ImageParams {
            page: PageTemplate::default(),
            max_size: 4000,
            mode,
        }
    }

    #[test]
    fn edge_mode_produces_closed_contour_inside_page() {
        let bytes = png_bytes(60, 60, |x, y| {
            if (15..45).contains(&x) && (15..45).contains(&y) {
                0
            } else {
                255
            }
        });
        let art = vectorize(&bytes, &params(ImageMode::Edge(EdgeParams::default()))).unwrap();
        assert_eq!(art.pages.len(), 1);
        assert!(!art.pages[0].strokes.is_empty());
        assert!(art.pages[0].strokes.iter().any(|s| s.closed));
        let page = &art.pages[0];
        for s in &page.strokes {
            for p in &s.points {
                assert!(p.x >= page.size.width * 0.0 && p.x <= page.size.width);
                assert!(p.y >= 0.0 && p.y <= page.size.height);
            }
        }
    }

    #[test]
    fn thinning_mode_single_line() {
        let bytes = png_bytes(40, 40, |x, y| {
            if (18..22).contains(&x) && (5..35).contains(&y) {
                0
            } else {
                255
            }
        });
        let art = vectorize(
            &bytes,
            &params(ImageMode::Thinning(ThinningParams::default())),
        )
        .unwrap();
        assert_eq!(art.pages[0].strokes.len(), 1);
        assert!(!art.pages[0].strokes[0].closed);
    }

    #[test]
    fn squiggle_mode_rows() {
        let bytes = png_bytes(60, 40, |x, _| if x < 30 { 40 } else { 220 });
        let art = vectorize(
            &bytes,
            &params(ImageMode::Squiggle(SquiggleParams::default())),
        )
        .unwrap();
        assert!(art.pages[0].strokes.len() >= 5);
    }

    #[test]
    fn lines_mode_contour_plus_hatch() {
        let bytes = png_bytes(50, 50, |x, y| {
            if (10..40).contains(&x) && (10..40).contains(&y) {
                0
            } else {
                255
            }
        });
        let art = vectorize(&bytes, &params(ImageMode::Lines(LinesParams::default()))).unwrap();
        let strokes = &art.pages[0].strokes;
        assert!(strokes.iter().any(|s| s.closed), "应包含轮廓");
        assert!(strokes.len() > 5, "应包含扫描线");
    }

    #[test]
    fn empty_image_gives_empty_page() {
        let bytes = png_bytes(20, 20, |_, _| 255);
        let art = vectorize(&bytes, &params(ImageMode::Edge(EdgeParams::default()))).unwrap();
        assert_eq!(art.pages.len(), 1);
        assert!(art.pages[0].strokes.is_empty());
    }
}
