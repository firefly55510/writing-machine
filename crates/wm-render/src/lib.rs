//! `wm-render`：预览渲染与路径细分（替代 JOGL 画布与 `renderToImage`）。
//!
//! 基于 `tiny-skia` 做 CPU 抗锯齿栅格化：白底、黑色圆头线条，输出 RGBA8（不透明，
//! 预乘与非预乘一致）。页面坐标 mm → 屏幕像素：`px = mm × scale + offset`。
#![forbid(unsafe_code)]

use tiny_skia::{
    Color, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke as SkStroke, Transform,
};
use wm_core::{Artwork, Page, Size};

/// 栅格预览的视口参数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    pub width_px: u32,
    pub height_px: u32,
    pub scale: f64,
    pub offset_x: f64,
    pub offset_y: f64,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width_px: 800,
            height_px: 1000,
            scale: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
        }
    }
}

impl Viewport {
    /// 让整页按比例缩放并居中放入 `width_px × height_px`（四周留 `margin_px` 边距）。
    pub fn fit(page: Size, width_px: u32, height_px: u32, margin_px: f64) -> Self {
        let avail_w = (f64::from(width_px) - 2.0 * margin_px).max(1.0);
        let avail_h = (f64::from(height_px) - 2.0 * margin_px).max(1.0);
        let sx = if page.width > 0.0 {
            avail_w / page.width
        } else {
            1.0
        };
        let sy = if page.height > 0.0 {
            avail_h / page.height
        } else {
            1.0
        };
        let scale = sx.min(sy);
        let offset_x = (f64::from(width_px) - page.width * scale) / 2.0;
        let offset_y = (f64::from(height_px) - page.height * scale) / 2.0;
        Self {
            width_px,
            height_px,
            scale,
            offset_x,
            offset_y,
        }
    }

    /// 页面坐标（mm）→ 像素坐标。
    pub fn to_pixel(&self, x: f64, y: f64) -> (f64, f64) {
        (
            x * self.scale + self.offset_x,
            y * self.scale + self.offset_y,
        )
    }
}

/// 渲染错误。
#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("视口尺寸无效: {0}×{1}")]
    InvalidViewport(u32, u32),
    #[error("PNG 编码失败: {0}")]
    Png(String),
}

/// 把一页栅格化为 `Pixmap`（白底黑线）。
pub fn render_page(page: &Page, viewport: &Viewport) -> Result<Pixmap, RenderError> {
    let mut pixmap = Pixmap::new(viewport.width_px, viewport.height_px).ok_or(
        RenderError::InvalidViewport(viewport.width_px, viewport.height_px),
    )?;
    pixmap.fill(Color::WHITE);

    // 线宽：随缩放变化，限制在 1~6px，保证缩略图仍可见、大图不过粗
    let line_width = (0.35 * viewport.scale).clamp(1.0, 6.0) as f32;
    let stroke = SkStroke {
        width: line_width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(0, 0, 0, 255);
    paint.anti_alias = true;

    // 页面边框（浅灰）方便查看纸张范围
    let mut frame = PathBuilder::new();
    let (fx0, fy0) = viewport.to_pixel(0.0, 0.0);
    let (fx1, fy1) = viewport.to_pixel(page.size.width, page.size.height);
    frame.move_to(fx0 as f32, fy0 as f32);
    frame.line_to(fx1 as f32, fy0 as f32);
    frame.line_to(fx1 as f32, fy1 as f32);
    frame.line_to(fx0 as f32, fy1 as f32);
    frame.close();
    if let Some(path) = frame.finish() {
        let mut border = Paint::default();
        border.set_color_rgba8(190, 190, 190, 255);
        let border_stroke = SkStroke {
            width: 1.0,
            ..Default::default()
        };
        pixmap.stroke_path(&path, &border, &border_stroke, Transform::identity(), None);
    }

    for page_stroke in &page.strokes {
        if page_stroke.points.len() < 2 {
            continue;
        }
        let mut pb = PathBuilder::new();
        let (x0, y0) = viewport.to_pixel(page_stroke.points[0].x, page_stroke.points[0].y);
        pb.move_to(x0 as f32, y0 as f32);
        for p in &page_stroke.points[1..] {
            let (x, y) = viewport.to_pixel(p.x, p.y);
            pb.line_to(x as f32, y as f32);
        }
        if page_stroke.closed {
            pb.close();
        }
        if let Some(path) = pb.finish() {
            pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }
    Ok(pixmap)
}

/// 把一页渲染为 RGBA 位图（长度 = `width_px × height_px × 4`，像素顺序 R,G,B,A）。
pub fn render_page_rgba(page: &Page, viewport: &Viewport) -> Vec<u8> {
    match render_page(page, viewport) {
        Ok(pixmap) => pixmap.data().to_vec(),
        Err(_) => Vec::new(),
    }
}

/// 把一页渲染为 PNG 字节。
pub fn render_page_png(page: &Page, viewport: &Viewport) -> Result<Vec<u8>, RenderError> {
    let pixmap = render_page(page, viewport)?;
    pixmap
        .encode_png()
        .map_err(|e| RenderError::Png(e.to_string()))
}

/// 渲染第一页为 PNG（多页作业的预览默认取首页）。
pub fn render_artwork_png(artwork: &Artwork, viewport: &Viewport) -> Result<Vec<u8>, RenderError> {
    match artwork.pages.first() {
        Some(page) => render_page_png(page, viewport),
        None => {
            // 空结果：输出白图
            let mut pixmap = Pixmap::new(viewport.width_px, viewport.height_px).ok_or(
                RenderError::InvalidViewport(viewport.width_px, viewport.height_px),
            )?;
            pixmap.fill(Color::WHITE);
            pixmap
                .encode_png()
                .map_err(|e| RenderError::Png(e.to_string()))
        }
    }
}

/// 整份结果的缩略图（`size_px × size_px` RGBA，白底；多页取首页）。
pub fn render_thumbnail(artwork: &Artwork, size_px: u32) -> Vec<u8> {
    let default_page = Page {
        label: None,
        size: Size::new(210.0, 297.0),
        strokes: Vec::new(),
    };
    let page = artwork.pages.first().unwrap_or(&default_page);
    let viewport = Viewport::fit(page.size, size_px, size_px, 2.0);
    render_page_rgba(page, &viewport)
}

/// 整份结果的缩略图 PNG（`size_px × size_px`）。
pub fn render_thumbnail_png(artwork: &Artwork, size_px: u32) -> Result<Vec<u8>, RenderError> {
    let default_page = Page {
        label: None,
        size: Size::new(210.0, 297.0),
        strokes: Vec::new(),
    };
    let page = artwork.pages.first().unwrap_or(&default_page);
    let viewport = Viewport::fit(page.size, size_px, size_px, 2.0);
    render_page_png(page, &viewport)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wm_core::{Point, Stroke};

    fn line_page() -> Page {
        Page {
            label: None,
            size: Size::new(100.0, 100.0),
            strokes: vec![Stroke::new(
                vec![Point::new(10.0, 10.0), Point::new(90.0, 90.0)],
                false,
            )],
        }
    }

    fn pixel(rgba: &[u8], width: u32, x: u32, y: u32) -> (u8, u8, u8, u8) {
        let i = ((y * width + x) * 4) as usize;
        (rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3])
    }

    #[test]
    fn renders_line_on_white_background() {
        let page = line_page();
        let vp = Viewport {
            width_px: 100,
            height_px: 100,
            scale: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
        };
        let rgba = render_page_rgba(&page, &vp);
        assert_eq!(rgba.len(), 100 * 100 * 4);
        // 线经过 (50,50) → 深色
        let (r, g, b, a) = pixel(&rgba, 100, 50, 50);
        assert!(
            r < 80 && g < 80 && b < 80 && a == 255,
            "center=({r},{g},{b},{a})"
        );
        // 远离线的角落 → 白色
        let (r, g, b, a) = pixel(&rgba, 100, 2, 97);
        assert_eq!((r, g, b, a), (255, 255, 255, 255));
    }

    #[test]
    fn viewport_fit_centers_and_scales() {
        let vp = Viewport::fit(Size::new(200.0, 100.0), 420, 220, 10.0);
        // avail 400×200，页面 200×100 → scale 2.0，offset (10,10)
        assert!((vp.scale - 2.0).abs() < 1e-9);
        assert!((vp.offset_x - 10.0).abs() < 1e-9);
        assert!((vp.offset_y - 10.0).abs() < 1e-9);
        let (px, py) = vp.to_pixel(200.0, 100.0);
        assert!((px - 410.0).abs() < 1e-9);
        assert!((py - 210.0).abs() < 1e-9);

        // 竖版页面：高度受限
        let vp2 = Viewport::fit(Size::new(100.0, 200.0), 420, 220, 10.0);
        assert!((vp2.scale - 1.0).abs() < 1e-9);
        assert!((vp2.offset_x - 160.0).abs() < 1e-9);
        assert!((vp2.offset_y - 10.0).abs() < 1e-9);
    }

    #[test]
    fn png_output_has_png_signature_and_ihdr_size() {
        let png = render_page_png(&line_page(), &Viewport::default()).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        // IHDR：宽高位于 16..24 字节（大端）
        let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        assert_eq!((w, h), (800, 1000));
    }

    #[test]
    fn invalid_viewport_returns_error() {
        let err = render_page_png(
            &line_page(),
            &Viewport {
                width_px: 0,
                height_px: 0,
                scale: 1.0,
                offset_x: 0.0,
                offset_y: 0.0,
            },
        );
        assert!(matches!(err, Err(RenderError::InvalidViewport(0, 0))));
    }

    #[test]
    fn thumbnail_has_requested_size() {
        let artwork = Artwork {
            pages: vec![line_page()],
        };
        let thumb = render_thumbnail(&artwork, 64);
        assert_eq!(thumb.len(), 64 * 64 * 4);
        // 缩略图不透明且含有深色像素（线条可见）
        assert!(thumb.chunks(4).all(|c| c[3] == 255));
        assert!(thumb.chunks(4).any(|c| c[0] < 128));
        let png = render_thumbnail_png(&artwork, 64).unwrap();
        assert_eq!(&png[..4], b"\x89PNG");
    }

    #[test]
    fn empty_artwork_renders_blank_png() {
        let png = render_artwork_png(
            &Artwork::default(),
            &Viewport {
                width_px: 32,
                height_px: 32,
                scale: 1.0,
                offset_x: 0.0,
                offset_y: 0.0,
            },
        )
        .unwrap();
        assert_eq!(&png[..4], b"\x89PNG");
    }

    #[test]
    fn closed_stroke_is_drawn() {
        let page = Page {
            label: None,
            size: Size::new(100.0, 100.0),
            strokes: vec![Stroke::new(
                vec![
                    Point::new(20.0, 20.0),
                    Point::new(80.0, 20.0),
                    Point::new(80.0, 80.0),
                    Point::new(20.0, 80.0),
                ],
                true,
            )],
        };
        let vp = Viewport {
            width_px: 100,
            height_px: 100,
            scale: 1.0,
            offset_x: 0.0,
            offset_y: 0.0,
        };
        let rgba = render_page_rgba(&page, &vp);
        // 闭合边（左竖边）中点 (20,50) 应被绘制（1px 线宽跨 19.5..20.5，像素 20 为抗锯齿灰）
        let (r, _, _, _) = pixel(&rgba, 100, 20, 50);
        assert!(r < 210, "left edge pixel r={r}");
        let (r2, _, _, _) = pixel(&rgba, 100, 19, 50);
        assert!(r2 < 235, "neighbor pixel r={r2}");
        // 内部仍为白色
        let (r, _, _, _) = pixel(&rgba, 100, 50, 50);
        assert!(r > 240);
    }
}
