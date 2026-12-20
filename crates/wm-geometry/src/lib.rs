//! `wm-geometry`：与设备无关的 2D 路径与几何运算（替代原 `n_pkg`）。
//!
//! 目前实现：包围盒、长度、相似变换、RDP 简化、滑动平均平滑、等距重采样、
//! 折线拆分/合并等基础算子；偏置、扫描线、曲线拟合在 M4 补齐。
#![forbid(unsafe_code)]

use wm_core::{Artwork, Error, Page, PageTemplate, Point, Polyline, Result, Size, Stroke};

/// 轴对齐包围盒（mm）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BBox {
    pub min: Point,
    pub max: Point,
}

impl BBox {
    /// 空集合返回 `None`。
    pub fn from_points(points: &[Point]) -> Option<Self> {
        let mut iter = points.iter().copied();
        let first = iter.next()?;
        let (mut min, mut max) = (first, first);
        for p in iter {
            min.x = min.x.min(p.x);
            min.y = min.y.min(p.y);
            max.x = max.x.max(p.x);
            max.y = max.y.max(p.y);
        }
        Some(Self { min, max })
    }

    pub fn from_polylines(lines: &[Polyline]) -> Option<Self> {
        let mut out: Option<Self> = None;
        for line in lines {
            if let Some(other) = Self::from_points(&line.points) {
                out = Some(match out {
                    None => other,
                    Some(mut acc) => {
                        acc.include(&other);
                        acc
                    }
                });
            }
        }
        out
    }

    pub fn include(&mut self, other: &Self) {
        self.min.x = self.min.x.min(other.min.x);
        self.min.y = self.min.y.min(other.min.y);
        self.max.x = self.max.x.max(other.max.x);
        self.max.y = self.max.y.max(other.max.y);
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.min.x && p.x <= self.max.x && p.y >= self.min.y && p.y <= self.max.y
    }

    pub fn intersects(&self, other: &Self) -> bool {
        self.min.x <= other.max.x
            && other.min.x <= self.max.x
            && self.min.y <= other.max.y
            && other.min.y <= self.max.y
    }

    pub fn expand(&self, margin: f64) -> Self {
        Self {
            min: Point::new(self.min.x - margin, self.min.y - margin),
            max: Point::new(self.max.x + margin, self.max.y + margin),
        }
    }

    pub fn size(&self) -> Size {
        Size::new(self.max.x - self.min.x, self.max.y - self.min.y)
    }

    pub fn center(&self) -> Point {
        Point::new(
            (self.min.x + self.max.x) / 2.0,
            (self.min.y + self.max.y) / 2.0,
        )
    }
}

/// 折线长度（mm）。
pub fn length(points: &[Point]) -> f64 {
    points
        .windows(2)
        .map(|pair| pair[0].distance(pair[1]))
        .sum()
}

/// 相似变换（缩放、旋转、平移）；`rotate_deg` 为角度制。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform {
    pub scale: f64,
    pub rotate_deg: f64,
    pub translate: Point,
}

impl Default for Transform {
    fn default() -> Self {
        Self {
            scale: 1.0,
            rotate_deg: 0.0,
            translate: Point::ZERO,
        }
    }
}

impl Transform {
    pub fn apply(&self, p: Point) -> Point {
        let (sin, cos) = self.rotate_deg.to_radians().sin_cos();
        Point::new(
            (p.x * cos - p.y * sin) * self.scale + self.translate.x,
            (p.x * sin + p.y * cos) * self.scale + self.translate.y,
        )
    }

    pub fn apply_all(&self, points: &[Point]) -> Vec<Point> {
        points.iter().map(|&p| self.apply(p)).collect()
    }
}

/// 点到线段的距离。
pub fn distance_to_segment(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len_sq = dx * dx + dy * dy;
    if len_sq <= f64::EPSILON {
        return p.distance(a);
    }
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / len_sq).clamp(0.0, 1.0);
    p.distance(Point::new(a.x + t * dx, a.y + t * dy))
}

/// Ramer–Douglas–Peucker 简化；`tolerance` 为最大允许偏离（mm），`<= 0` 时原样返回。
pub fn simplify(points: &[Point], tolerance: f64) -> Vec<Point> {
    if points.len() <= 2 || tolerance <= 0.0 || !tolerance.is_finite() {
        return points.to_vec();
    }
    let mut keep = vec![false; points.len()];
    keep[0] = true;
    keep[points.len() - 1] = true;
    let mut stack = vec![(0usize, points.len() - 1)];
    while let Some((start, end)) = stack.pop() {
        let (a, b) = (points[start], points[end]);
        let mut best = (0usize, 0.0f64);
        for (idx, &p) in points.iter().enumerate().take(end).skip(start + 1) {
            let d = distance_to_segment(p, a, b);
            if d > best.1 {
                best = (idx, d);
            }
        }
        if best.1 > tolerance {
            keep[best.0] = true;
            stack.push((start, best.0));
            stack.push((best.0, end));
        }
    }
    points
        .iter()
        .enumerate()
        .filter(|(idx, _)| keep[*idx])
        .map(|(_, &p)| p)
        .collect()
}

/// 滑动平均平滑：保留首尾点，窗口大小 `window`（奇数，最小 1）内的点取均值。
pub fn smooth(points: &[Point], window: usize) -> Vec<Point> {
    if points.len() < 3 || window <= 1 {
        return points.to_vec();
    }
    let radius = (window.max(1)) / 2;
    let n = points.len();
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        if i == 0 || i == n - 1 {
            out.push(points[i]);
            continue;
        }
        let lo = i.saturating_sub(radius).max(1);
        let hi = (i + radius).min(n - 2);
        let (mut sx, mut sy) = (0.0, 0.0);
        for p in &points[lo..=hi] {
            sx += p.x;
            sy += p.y;
        }
        let count = (hi - lo + 1) as f64;
        out.push(Point::new(sx / count, sy / count));
    }
    out
}

/// 等距重采样：在折线上按至多 `max_step`（mm）的间隔插入点，保留原始顶点。
pub fn resample(points: &[Point], max_step: f64) -> Vec<Point> {
    if points.len() < 2 || max_step <= 0.0 {
        return points.to_vec();
    }
    let mut out = vec![points[0]];
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let dist = a.distance(b);
        let steps = (dist / max_step).ceil() as usize;
        for step in 1..steps.max(1) {
            let t = step as f64 / steps as f64;
            out.push(Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t));
        }
        out.push(b);
    }
    out
}

/// 把折线按「断开点」拆成若干子折线：`true` 表示此处断开（新起一条）。
pub fn split_where(
    points: &[Point],
    mut split_here: impl FnMut(usize, Point) -> bool,
) -> Vec<Vec<Point>> {
    let mut parts: Vec<Vec<Point>> = Vec::new();
    let mut current: Vec<Point> = Vec::new();
    for (idx, &p) in points.iter().enumerate() {
        if idx > 0 && split_here(idx, p) && !current.is_empty() {
            parts.push(std::mem::take(&mut current));
        }
        current.push(p);
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

/// 去掉相邻重复点（距离 < `eps`）。
pub fn dedup(points: &[Point], eps: f64) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for &p in points {
        if out.last().is_none_or(|last| last.distance(p) > eps) {
            out.push(p);
        }
    }
    out
}

/// 合并同一线段上的近共线点（角度容差 `angle_deg`），用于压缩字形轮廓。
pub fn remove_collinear(points: &[Point], angle_deg: f64) -> Vec<Point> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let tolerance = angle_deg.to_radians();
    let mut out = vec![points[0]];
    for i in 1..points.len() - 1 {
        let (a, b, c) = (out[out.len() - 1], points[i], points[i + 1]);
        let v1 = (b.x - a.x, b.y - a.y);
        let v2 = (c.x - b.x, c.y - b.y);
        let n1 = (v1.0 * v1.0 + v1.1 * v1.1).sqrt();
        let n2 = (v2.0 * v2.0 + v2.1 * v2.1).sqrt();
        if n1 < f64::EPSILON || n2 < f64::EPSILON {
            continue;
        }
        let cross = (v1.0 * v2.1 - v1.1 * v2.0).abs();
        let dot = v1.0 * v2.0 + v1.1 * v2.1;
        let angle = cross.atan2(dot);
        if angle > tolerance {
            out.push(b);
        }
    }
    out.push(*points.last().unwrap());
    out
}

/// 扫描线填充（对应原 `g_pkg/d.java`）：在二值掩膜（`1` = 墨迹）上按 `step`（px，≥1）
/// 逐行/逐列生成覆盖墨迹区段的线段，相邻行扫描方向交替（蛇形），区段末端向外延伸 1px。
///
/// `vertical = false` 横向扫描（原 `c()`），`true` 竖向扫描（原 `d()`）。
/// 输出折线坐标单位为 px（调用方负责换算到 mm）。
pub fn scanlines(
    mask: &[u8],
    width: usize,
    height: usize,
    step: usize,
    vertical: bool,
) -> Vec<Polyline> {
    let step = step.max(1);
    let mut out: Vec<Polyline> = Vec::new();
    if width == 0 || height == 0 || mask.len() < width * height {
        return out;
    }
    let (outer, inner) = if vertical {
        (width, height)
    } else {
        (height, width)
    };
    let at = |line: usize, pos: usize| -> bool {
        let (x, y) = if vertical { (line, pos) } else { (pos, line) };
        mask[y * width + x] == 1
    };
    let mut reverse = false;
    let mut line = 0usize;
    while line < outer {
        let mut start: Option<usize> = None;
        let mut last_ink: Option<usize> = None;
        for i in 0..inner {
            let pos = if reverse { inner - 1 - i } else { i };
            if at(line, pos) {
                last_ink = Some(pos);
                if start.is_none() {
                    start = Some(pos);
                }
            } else if let Some(s) = start.take() {
                let e = if reverse {
                    pos + 1
                } else {
                    pos.saturating_sub(1)
                };
                out.push(segment(s, e, line, vertical));
            }
        }
        if let Some(s) = start.take() {
            // 行末收尾：终点取本行最后一个墨迹像素（原实现在边界处会差 1px，此处修正）。
            let e = last_ink.unwrap_or(s);
            out.push(segment(s, e, line, vertical));
        }
        reverse = !reverse;
        line += step;
    }
    out
}

fn segment(a: usize, b: usize, line: usize, vertical: bool) -> Polyline {
    let (p, q) = if vertical {
        (
            Point::new(line as f64, a as f64),
            Point::new(line as f64, b as f64),
        )
    } else {
        (
            Point::new(a as f64, line as f64),
            Point::new(b as f64, line as f64),
        )
    };
    Polyline {
        points: vec![p, q],
        closed: false,
    }
}

/// 按偶奇规则把若干闭合折线填充为二值掩膜（`1` = 内部），用于「实心图」流程：
/// 轮廓 → 填充 → 扫描线。坐标单位 px，`width`/`height` 为掩膜尺寸。
pub fn fill_polylines_evenodd(polylines: &[Polyline], width: usize, height: usize) -> Vec<u8> {
    let mut mask = vec![0u8; width * height];
    // 收集所有边（忽略未闭合折线的隐含闭合边以外的边）。
    let edges: Vec<(Point, Point)> = polylines
        .iter()
        .flat_map(|pl| {
            let n = pl.points.len();
            let mut e = Vec::new();
            if n < 2 {
                return e;
            }
            for i in 0..n - 1 {
                e.push((pl.points[i], pl.points[i + 1]));
            }
            if pl.closed {
                e.push((pl.points[n - 1], pl.points[0]));
            }
            e
        })
        .collect();
    for y in 0..height {
        let sy = y as f64 + 0.5;
        let mut xs: Vec<f64> = Vec::new();
        for (a, b) in &edges {
            let (y0, y1) = (a.y, b.y);
            if (y0 <= sy && y1 > sy) || (y1 <= sy && y0 > sy) {
                let t = (sy - y0) / (y1 - y0);
                xs.push(a.x + t * (b.x - a.x));
            }
        }
        xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        for pair in xs.chunks(2) {
            if pair.len() == 2 {
                let x0 = pair[0].ceil().max(0.0) as usize;
                let x1 = (pair[1].floor() + 1.0).min(width as f64) as usize;
                for x in x0..x1.min(width) {
                    mask[y * width + x] = 1;
                }
            }
        }
    }
    mask
}

/// 把任意坐标单位的折线等比适配、居中放置到页面可书写区域（输出 mm）。
///
/// 位图（px）与矢量（mm）导入共用的落页算子：按包围盒缩放到内容区并居中。
pub fn place_on_page(polylines: &[Polyline], page: &PageTemplate) -> Result<Artwork> {
    let content = page.content_size();
    if content.width <= 0.0 || content.height <= 0.0 {
        return Err(Error::InvalidData(format!(
            "页面内容区尺寸无效: {:.2}×{:.2}mm",
            content.width, content.height
        )));
    }
    let size = Size::new(page.width, page.height);
    let Some(bbox) = BBox::from_polylines(polylines) else {
        return Ok(Artwork {
            pages: vec![Page {
                label: None,
                size,
                strokes: Vec::new(),
            }],
        });
    };
    let bw = (bbox.max.x - bbox.min.x).max(1e-9);
    let bh = (bbox.max.y - bbox.min.y).max(1e-9);
    let scale = (content.width / bw).min(content.height / bh);
    let ox = page.left + (content.width - bw * scale) / 2.0 - bbox.min.x * scale;
    let oy = page.top + (content.height - bh * scale) / 2.0 - bbox.min.y * scale;
    let strokes = polylines
        .iter()
        .filter(|l| l.points.len() >= 2)
        .map(|l| {
            Stroke::new(
                l.points
                    .iter()
                    .map(|p| Point::new(ox + p.x * scale, oy + p.y * scale))
                    .collect(),
                l.closed,
            )
        })
        .collect();
    Ok(Artwork {
        pages: vec![Page {
            label: None,
            size,
            strokes,
        }],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_of_polyline() {
        let points = [
            Point::new(0.0, 0.0),
            Point::new(3.0, 4.0),
            Point::new(3.0, 5.0),
        ];
        assert!((length(&points) - 6.0).abs() < 1e-9);
    }

    #[test]
    fn bbox_of_empty_is_none() {
        assert!(BBox::from_points(&[]).is_none());
    }

    #[test]
    fn rdp_keeps_endpoints_and_corners() {
        let pts = vec![
            Point::new(0.0, 0.0),
            Point::new(5.0, 0.05),
            Point::new(10.0, 0.0),
            Point::new(10.0, 10.0),
        ];
        let out = simplify(&pts, 0.3);
        assert_eq!(
            out,
            vec![
                Point::new(0.0, 0.0),
                Point::new(10.0, 0.0),
                Point::new(10.0, 10.0)
            ]
        );
        // 容差足够大时只剩首尾
        assert_eq!(
            simplify(&pts, 50.0),
            vec![Point::new(0.0, 0.0), Point::new(10.0, 10.0)]
        );
    }

    #[test]
    fn rdp_noop_on_short_or_zero_tolerance() {
        let pts = vec![Point::new(0.0, 0.0), Point::new(1.0, 1.0)];
        assert_eq!(simplify(&pts, 1.0), pts);
        let pts3 = vec![
            Point::new(0.0, 0.0),
            Point::new(1.0, 0.2),
            Point::new(2.0, 0.0),
        ];
        assert_eq!(simplify(&pts3, 0.0), pts3);
    }

    #[test]
    fn smooth_keeps_ends_and_reduces_jitter() {
        let pts = vec![
            Point::new(0.0, 0.0),
            Point::new(1.0, 0.2),
            Point::new(2.0, -0.2),
            Point::new(3.0, 0.2),
            Point::new(4.0, 0.0),
        ];
        let out = smooth(&pts, 3);
        assert_eq!(out.first(), pts.first());
        assert_eq!(out.last(), pts.last());
        assert!(out[1].y.abs() < 0.2 + 1e-12);
    }

    #[test]
    fn resample_inserts_points_within_step() {
        let pts = vec![Point::new(0.0, 0.0), Point::new(10.0, 0.0)];
        let out = resample(&pts, 2.5);
        assert_eq!(out.len(), 5);
        assert_eq!(out.last(), Some(&Point::new(10.0, 0.0)));
    }

    #[test]
    fn collinear_points_are_removed() {
        let pts = vec![
            Point::new(0.0, 0.0),
            Point::new(1.0, 0.0),
            Point::new(2.0, 0.0),
            Point::new(2.0, 1.0),
        ];
        let out = remove_collinear(&pts, 1.0);
        assert_eq!(
            out,
            vec![
                Point::new(0.0, 0.0),
                Point::new(2.0, 0.0),
                Point::new(2.0, 1.0)
            ]
        );
    }

    #[test]
    fn scanlines_cover_ink_runs_serpentine() {
        // 4×4 掩膜：第 0 行 x∈[1,3) 墨迹，第 2 行 x∈[0,2) 墨迹
        let mut mask = vec![0u8; 16];
        mask[1] = 1;
        mask[2] = 1;
        mask[8] = 1;
        mask[9] = 1;
        let out = scanlines(&mask, 4, 4, 2, false);
        assert_eq!(out.len(), 2);
        // 第 0 行正向：起点 1，终点 2（最后一个墨迹像素）
        assert_eq!(
            out[0].points,
            vec![Point::new(1.0, 0.0), Point::new(2.0, 0.0)]
        );
        // 第 2 行反向：起点 1，终点 0
        assert_eq!(
            out[1].points,
            vec![Point::new(1.0, 2.0), Point::new(0.0, 2.0)]
        );
        let vert = scanlines(&mask, 4, 4, 1, true);
        assert!(!vert.is_empty());
    }

    #[test]
    fn evenodd_fill_handles_hole() {
        let outer = Polyline {
            points: vec![
                Point::new(0.0, 0.0),
                Point::new(10.0, 0.0),
                Point::new(10.0, 10.0),
                Point::new(0.0, 10.0),
            ],
            closed: true,
        };
        let hole = Polyline {
            points: vec![
                Point::new(3.0, 3.0),
                Point::new(7.0, 3.0),
                Point::new(7.0, 7.0),
                Point::new(3.0, 7.0),
            ],
            closed: true,
        };
        let mask = fill_polylines_evenodd(&[outer, hole], 10, 10);
        assert_eq!(mask[5 * 10 + 5], 0); // 洞内
        assert_eq!(mask[11], 1); // 洞外
        assert_eq!(mask[5 * 10 + 1], 1);
    }
}
