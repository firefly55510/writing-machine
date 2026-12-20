//! 二值掩膜轮廓提取（替代 potrace `--alphamax 0` 的多边形输出）。
//!
//! 沿墨迹像素边界（crack）生成闭合轮廓：外轮廓与孔洞方向相反；
//! 按面积去除杂点（原 `--turdsize`），孔洞随其外轮廓一并去除。

use std::collections::HashMap;

use wm_core::{Point, Polyline};
use wm_geometry::simplify;

/// 提取闭合轮廓。`turd_size` 为最小保留面积（px²）；`tolerance` 为 RDP 简化容差（px）。
pub fn contours(
    mask: &[u8],
    width: usize,
    height: usize,
    turd_size: u32,
    tolerance: f64,
) -> Vec<Polyline> {
    let ink = |x: i32, y: i32| -> bool {
        x >= 0
            && y >= 0
            && (x as usize) < width
            && (y as usize) < height
            && mask[(y as usize) * width + (x as usize)] == 1
    };
    // 有向边界边：起点 → 终点（像素角点坐标）。
    let mut outgoing: HashMap<(i32, i32), Vec<(i32, i32)>> = HashMap::new();
    let mut edge_count = 0usize;
    for y in 0..height as i32 {
        for x in 0..width as i32 {
            if !ink(x, y) {
                continue;
            }
            if !ink(x, y - 1) {
                outgoing.entry((x, y)).or_default().push((x + 1, y));
                edge_count += 1;
            }
            if !ink(x + 1, y) {
                outgoing.entry((x + 1, y)).or_default().push((x + 1, y + 1));
                edge_count += 1;
            }
            if !ink(x, y + 1) {
                outgoing.entry((x + 1, y + 1)).or_default().push((x, y + 1));
                edge_count += 1;
            }
            if !ink(x - 1, y) {
                outgoing.entry((x, y + 1)).or_default().push((x, y));
                edge_count += 1;
            }
        }
    }

    let mut loops: Vec<Vec<Point>> = Vec::new();
    let mut remaining = edge_count;
    // 依次取出一条未用边并沿终点链回起点。
    let starts: Vec<(i32, i32)> = outgoing.keys().copied().collect();
    for start in starts {
        while let Some(next) = outgoing.get_mut(&start).and_then(|v| v.pop()) {
            remaining -= 1;
            let mut loop_pts = vec![Point::new(start.0 as f64, start.1 as f64)];
            let mut cur = next;
            let mut guard = edge_count + 1;
            while cur != start && guard > 0 {
                guard -= 1;
                loop_pts.push(Point::new(cur.0 as f64, cur.1 as f64));
                let nxt = outgoing.get_mut(&cur).and_then(|v| v.pop());
                match nxt {
                    Some(n) => {
                        remaining -= 1;
                        cur = n;
                    }
                    None => break,
                }
            }
            if cur == start && loop_pts.len() >= 4 {
                loops.push(loop_pts);
            }
        }
    }
    let _ = remaining;

    // 面积与嵌套关系：去除小于 turd_size 的轮廓及其孔洞。
    let areas: Vec<f64> = loops.iter().map(|l| shoelace(l)).collect();
    let mut keep = vec![true; loops.len()];
    if turd_size > 0 {
        for (i, area) in areas.iter().enumerate() {
            if area.abs() < f64::from(turd_size) {
                keep[i] = false;
                continue;
            }
            // 找到包含本轮廓的最小外轮廓（父级），父级被去除则本轮廓也去除。
            let probe = loops[i][0];
            let mut parent: Option<usize> = None;
            for (j, other) in loops.iter().enumerate() {
                if i == j || areas[j].abs() <= area.abs() {
                    continue;
                }
                if point_in_loop(probe, other) {
                    match parent {
                        Some(p) if areas[p].abs() <= areas[j].abs() => {}
                        _ => parent = Some(j),
                    }
                }
            }
            if let Some(p) = parent {
                if areas[p].abs() < f64::from(turd_size) {
                    keep[i] = false;
                }
            }
        }
    }

    loops
        .into_iter()
        .zip(keep)
        .filter(|(_, k)| *k)
        .map(|(l, _)| {
            let pts = if tolerance > 0.0 {
                simplify(&l, tolerance)
            } else {
                l
            };
            Polyline {
                points: pts,
                closed: true,
            }
        })
        .collect()
}

/// 鞋带公式面积（y 向下坐标系，符号表示绕向）。
pub fn shoelace(points: &[Point]) -> f64 {
    let n = points.len();
    if n < 3 {
        return 0.0;
    }
    let mut sum = 0.0;
    for i in 0..n {
        let a = points[i];
        let b = points[(i + 1) % n];
        sum += a.x * b.y - b.x * a.y;
    }
    sum / 2.0
}

fn point_in_loop(p: Point, loop_pts: &[Point]) -> bool {
    let mut inside = false;
    let n = loop_pts.len();
    for i in 0..n {
        let a = loop_pts[i];
        let b = loop_pts[(i + 1) % n];
        if (a.y > p.y) != (b.y > p.y) {
            let x = a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x);
            if p.x < x {
                inside = !inside;
            }
        }
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square_mask(w: usize, h: usize, x0: usize, y0: usize, side: usize) -> Vec<u8> {
        let mut m = vec![0u8; w * h];
        for y in y0..y0 + side {
            for x in x0..x0 + side {
                m[y * w + x] = 1;
            }
        }
        m
    }

    #[test]
    fn square_has_one_closed_contour_with_area() {
        let m = square_mask(20, 20, 5, 5, 6);
        let cs = contours(&m, 20, 20, 0, 0.0);
        assert_eq!(cs.len(), 1);
        assert!(cs[0].closed);
        assert!((shoelace(&cs[0].points).abs() - 36.0).abs() < 1e-6);
    }

    #[test]
    fn turd_removes_speck_keeps_big() {
        let mut m = square_mask(30, 30, 2, 2, 10);
        m[25 * 30 + 25] = 1; // 1px 杂点
        let cs = contours(&m, 30, 30, 4, 0.0);
        assert_eq!(cs.len(), 1);
        assert!(shoelace(&cs[0].points).abs() >= 100.0);
    }

    #[test]
    fn ring_has_outer_and_hole() {
        let mut m = square_mask(20, 20, 2, 2, 12);
        for y in 6..10 {
            for x in 6..10 {
                m[y * 20 + x] = 0;
            }
        }
        let cs = contours(&m, 20, 20, 0, 0.0);
        assert_eq!(cs.len(), 2);
        let a0 = shoelace(&cs[0].points);
        let a1 = shoelace(&cs[1].points);
        assert!(a0 * a1 < 0.0, "外轮廓与孔洞绕向应相反");
    }
}
