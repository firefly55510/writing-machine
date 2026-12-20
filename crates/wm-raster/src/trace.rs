//! 骨架追踪：把单像素宽骨架转成折线（替代 native `pathGenernal`）。
//!
//! 8 邻域建图，从端点（度 1）走到端点/ junction（度 ≥3），剩余未访问像素按环处理。

use wm_core::Point;

/// 追踪骨架为若干折线（px 坐标）。
pub fn trace_skeleton(mask: &[u8], width: usize, height: usize) -> Vec<Vec<Point>> {
    let idx = |x: usize, y: usize| y * width + x;
    let neighbors = |x: usize, y: usize| -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        for dy in -1i32..=1 {
            for dx in -1i32..=1 {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let nx = x as i32 + dx;
                let ny = y as i32 + dy;
                if nx < 0
                    || ny < 0
                    || (nx as usize) >= width
                    || (ny as usize) >= height
                    || mask[idx(nx as usize, ny as usize)] != 1
                {
                    continue;
                }
                // 对角邻接仅在两个正交「桥」像素都非墨迹时成立，
                // 避免 L 形拐角/环内角被对角线误判为 junction。
                if dx != 0 && dy != 0 {
                    let bx = (x as i32 + dx) as usize;
                    let by = (y as i32 + dy) as usize;
                    if mask[idx(bx, y)] == 1 || mask[idx(x, by)] == 1 {
                        continue;
                    }
                }
                out.push((nx as usize, ny as usize));
            }
        }
        out
    };

    let mut degree = vec![0u8; mask.len()];
    for y in 0..height {
        for x in 0..width {
            if mask[idx(x, y)] == 1 {
                degree[idx(x, y)] = neighbors(x, y).len() as u8;
            }
        }
    }

    // 已访问的无向边（用像素对的最小/最大索引编码）。
    let mut used_edges: std::collections::HashSet<(usize, usize)> =
        std::collections::HashSet::new();
    let edge_key = |a: usize, b: usize| if a < b { (a, b) } else { (b, a) };
    let mut paths: Vec<Vec<Point>> = Vec::new();

    let walk = |start: (usize, usize),
                used: &mut std::collections::HashSet<(usize, usize)>,
                degree: &[u8]|
     -> Vec<Point> {
        let mut path = vec![Point::new(start.0 as f64, start.1 as f64)];
        let mut prev = idx(start.0, start.1);
        let mut cur = start;
        loop {
            let next = neighbors(cur.0, cur.1).into_iter().find(|&(nx, ny)| {
                let ni = idx(nx, ny);
                ni != prev && !used.contains(&edge_key(prev, ni))
            });
            match next {
                Some((nx, ny)) => {
                    let ni = idx(nx, ny);
                    used.insert(edge_key(prev, ni));
                    path.push(Point::new(nx as f64, ny as f64));
                    prev = ni;
                    cur = (nx, ny);
                    // 到达端点或 junction 停止（junction 可被多条路径共享）
                    if degree[ni] != 2 {
                        break;
                    }
                }
                None => break,
            }
        }
        path
    };

    // 1) 从所有端点出发
    for y in 0..height {
        for x in 0..width {
            let i = idx(x, y);
            if mask[i] == 1 && degree[i] == 1 {
                let has_unused = neighbors(x, y)
                    .iter()
                    .any(|&(nx, ny)| !used_edges.contains(&edge_key(i, idx(nx, ny))));
                if has_unused {
                    let p = walk((x, y), &mut used_edges, &degree);
                    if p.len() >= 2 {
                        paths.push(p);
                    }
                }
            }
        }
    }
    // 2) 剩余未访问边构成环或 junction 间连线
    for y in 0..height {
        for x in 0..width {
            let i = idx(x, y);
            if mask[i] != 1 {
                continue;
            }
            let has_unused = neighbors(x, y)
                .iter()
                .any(|&(nx, ny)| !used_edges.contains(&edge_key(i, idx(nx, ny))));
            if has_unused {
                let p = walk((x, y), &mut used_edges, &degree);
                if p.len() >= 2 {
                    paths.push(p);
                }
            }
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traces_l_shape_as_one_path() {
        let (w, h) = (8, 8);
        let mut mask = vec![0u8; w * h];
        for x in 1..6 {
            mask[2 * w + x] = 1;
        }
        for y in 2..6 {
            mask[y * w + 5] = 1;
        }
        let paths = trace_skeleton(&mask, w, h);
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].len(), 8);
    }

    #[test]
    fn traces_ring() {
        let (w, h) = (7, 7);
        let mut mask = vec![0u8; w * h];
        for x in 2..5 {
            mask[2 * w + x] = 1;
            mask[4 * w + x] = 1;
        }
        for y in 2..5 {
            mask[y * w + 2] = 1;
            mask[y * w + 4] = 1;
        }
        let paths = trace_skeleton(&mask, w, h);
        assert_eq!(paths.len(), 1);
        assert!(paths[0].len() >= 8);
    }
}
