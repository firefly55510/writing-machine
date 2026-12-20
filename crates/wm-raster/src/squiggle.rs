//! 波浪图（SquiggleTab / native `genernalSquiggle`）：
//! 按行采样亮度，暗处向下弯曲，形成连续波浪线。

use wm_core::{Point, Polyline, SquiggleParams};

use crate::bitmap::{box_blur, Bitmap, PX_PER_MM};

/// 生成波浪折线（px 坐标）。
pub fn squiggle(bmp: &Bitmap, params: &SquiggleParams) -> Vec<Polyline> {
    let w = bmp.width;
    let h = bmp.height;
    if w == 0 || h == 0 {
        return Vec::new();
    }
    let blurred = box_blur(&bmp.gray, w, h, params.smooth.round() as usize);
    let lines_per_mm = f64::from(params.lines_per_mm).clamp(0.1, 20.0);
    let step = (PX_PER_MM / lines_per_mm).round().max(1.0) as usize;
    let xstep = f64::from(params.detail).max(0.5);
    let strength = f64::from(params.strength).max(0.0);
    let min_b = f64::from(params.brightness_min);
    let max_b = f64::from(params.brightness_max).max(min_b + 1.0);

    let mut out = Vec::new();
    let mut y = (step / 2).min(h - 1);
    while y < h {
        let mut pts = Vec::new();
        let mut x = 0.0f64;
        loop {
            let xi = (x.round() as usize).min(w - 1);
            let b = f64::from(blurred[y * w + xi]);
            let t = ((b - min_b) / (max_b - min_b)).clamp(0.0, 1.0);
            let amp = strength * (1.0 - t);
            pts.push(Point::new(x, y as f64 + amp));
            if xi >= w - 1 {
                break;
            }
            x += xstep;
            if x > (w - 1) as f64 {
                x = (w - 1) as f64;
            }
        }
        if pts.len() >= 2 {
            out.push(Polyline {
                points: pts,
                closed: false,
            });
        }
        y += step;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_region_bends_more_than_white() {
        // 左半黑右半白
        let (w, h) = (40, 20);
        let mut gray = vec![255u8; w * h];
        for y in 0..h {
            for x in 0..w / 2 {
                gray[y * w + x] = 0;
            }
        }
        let bmp = Bitmap {
            width: w,
            height: h,
            gray,
        };
        let params = SquiggleParams {
            smooth: 1.0,
            strength: 8.0,
            detail: 2.0,
            ..Default::default()
        };
        let lines = squiggle(&bmp, &params);
        assert!(!lines.is_empty());
        let row = &lines[0];
        let dark = row.points.iter().find(|p| p.x < 5.0).unwrap();
        let light = row.points.iter().rev().find(|p| p.x > 35.0).unwrap();
        assert!(dark.y > light.y, "暗处振幅应更大");
    }

    #[test]
    fn row_count_follows_lines_per_mm() {
        let bmp = Bitmap {
            width: 30,
            height: 30,
            gray: vec![128; 900],
        };
        let p1 = SquiggleParams {
            lines_per_mm: 1.0,
            ..Default::default()
        };
        let p2 = SquiggleParams {
            lines_per_mm: 3.0,
            ..Default::default()
        };
        assert!(squiggle(&bmp, &p2).len() > squiggle(&bmp, &p1).len());
    }
}
