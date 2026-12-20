//! 字形实例化：把字库单位的轮廓缩放/平移到页面坐标（mm）。
//!
//! 对应原 `word/entites/b.java#n()`：`scale = 行高 / 字高基准 * 字号%`，
//! 字形原点移动到 `(pen_x + left_bearing, pen_y)`。

use wm_core::{Point, Polyline};
use wm_geometry::BBox;

use crate::gfont::{Gfont, Glyph};

/// 实例化后的字形轮廓与排版度量（mm）。
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedGlyph {
    /// 相对于笔位（pen，左上基线参考点）的轮廓。
    pub outlines: Vec<Polyline>,
    /// 包围盒（页面坐标）。
    pub bbox: Option<BBox>,
    /// 前进宽度：`bbox宽 + max(0, minX)`（与原 `entites.b` 的 `d` 一致）。
    pub advance: f64,
    /// 负左边界修正：`max(0, -minX)`，排版时笔位需右移该值（原 `var3`/`var8`）。
    pub left_bearing: f64,
    /// 字形在 x 方向的起点（相对笔位）。
    pub offset_x: f64,
    /// 字形在 y 方向的起点（相对笔位）。
    pub offset_y: f64,
}

impl Default for PlacedGlyph {
    fn default() -> Self {
        Self {
            outlines: Vec::new(),
            bbox: None,
            advance: 0.0,
            left_bearing: 0.0,
            offset_x: 0.0,
            offset_y: 0.0,
        }
    }
}

/// 计算某字形在给定 `row_height`（mm）与 `font_size`（百分比，95 表示 95%）下的缩放系数。
///
/// 原式：`scale = row_height / font.d * (font_size / 100)`。
pub fn glyph_scale(font: &Gfont, row_height: f64, font_size: f64) -> f64 {
    if font.font_size <= 0 {
        return 0.0;
    }
    row_height / f64::from(font.font_size) * (font_size / 100.0)
}

/// 把字库字形按缩放系数 `scale` 放置到笔位 `pen`。
///
/// 页面坐标 y 向下、基线（字形坐标 y=0）位于 `pen.y`；缩放只做等比缩放与平移。
/// 度量（`advance` / `left_bearing`）以 **`pen` 为原点** 计算，与 `pen` 的绝对位置无关：
/// - `left_bearing = max(0, -local_min.x)`：字形向笔位左侧伸出时，排版应把笔位右移该值；
/// - `advance = local_width + max(0, local_min.x)`：字格宽度；`local_min.x > 0` 时保留左侧留白。
pub fn place_glyph(glyph: &Glyph, pen: Point, scale: f64) -> PlacedGlyph {
    let local: Vec<Polyline> = glyph
        .outlines
        .iter()
        .map(|line| Polyline {
            points: line
                .points
                .iter()
                .map(|p| Point::new(p.x * scale, p.y * scale))
                .collect(),
            closed: line.closed,
        })
        .collect();
    let local_bbox = BBox::from_polylines(&local);
    let outlines: Vec<Polyline> = local
        .iter()
        .map(|line| Polyline {
            points: line
                .points
                .iter()
                .map(|p| Point::new(pen.x + p.x, pen.y + p.y))
                .collect(),
            closed: line.closed,
        })
        .collect();
    let bbox = BBox::from_polylines(&outlines);
    match (local_bbox, bbox) {
        (Some(lb), Some(ab)) => {
            let left_bearing = (-lb.min.x).max(0.0);
            let advance = (lb.max.x - lb.min.x) + lb.min.x.max(0.0);
            PlacedGlyph {
                outlines,
                bbox: Some(ab),
                advance,
                left_bearing,
                offset_x: 0.0,
                offset_y: 0.0,
            }
        }
        _ => PlacedGlyph::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfont::Glyph;

    fn square() -> Glyph {
        // 10×10 方块，左上角在 (-2, -8)，基线 y=0
        let f = [-2.0f32, -8.0, 8.0, -8.0, 8.0, 2.0, -2.0, 2.0, -2.0, -8.0];
        Glyph::from_raw('方', &f, &[0, 1, 1, 1, 1])
    }

    #[test]
    fn place_scales_and_translates() {
        let pen = Point::new(10.0, 20.0);
        let placed = place_glyph(&square(), pen, 2.0);
        let b = placed.bbox.unwrap();
        // 字形本地范围 x∈[-2,8] → 缩放 2 倍后 [-4,16]，平移后 [6,26]
        assert!((b.min.x - 6.0).abs() < 1e-9);
        assert!((b.min.y - 4.0).abs() < 1e-9);
        assert!((b.max.x - 26.0).abs() < 1e-9);
        // 本地 min.x = -4 → 左伸 4 由 left_bearing 补偿；advance = 宽 20（不重复计左伸）
        assert!((placed.left_bearing - 4.0).abs() < 1e-9);
        assert!((placed.advance - 20.0).abs() < 1e-9);
    }

    #[test]
    fn positive_bearing_keeps_left_gap() {
        // 本地 x∈[2,8]：右侧留白保持 → advance = 宽 6 + 2 = 8
        let f = [2.0f32, 0.0, 8.0, 0.0, 8.0, 6.0, 2.0, 6.0, 2.0, 0.0];
        let g = Glyph::from_raw('p', &f, &[0, 1, 1, 1, 1]);
        let placed = place_glyph(&g, Point::ZERO, 1.0);
        assert_eq!(placed.left_bearing, 0.0);
        assert!((placed.advance - 8.0).abs() < 1e-9);
    }

    #[test]
    fn negative_bearing_shifts_pen() {
        let g = Glyph::from_raw('x', &[-5.0f32, 0.0, 5.0, 0.0], &[0, 1]);
        let placed = place_glyph(&g, Point::ZERO, 1.0);
        assert_eq!(placed.left_bearing, 5.0);
        assert_eq!(placed.advance, 10.0);
    }

    #[test]
    fn empty_glyph_has_zero_metrics() {
        let g = Glyph::from_raw(' ', &[], &[]);
        let placed = place_glyph(&g, Point::new(3.0, 4.0), 1.0);
        assert_eq!(placed.advance, 0.0);
        assert_eq!(placed.left_bearing, 0.0);
        assert!(placed.bbox.is_none());
    }
}
