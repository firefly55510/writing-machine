//! Zhang–Suen 细化（替代原 `CLibraryUtils.skeleton` / native `skeletonize`）。

/// 对二值掩膜（`1` = 墨迹）做迭代细化直到稳定，返回单像素宽骨架。
pub fn skeletonize(mask: &[u8], width: usize, height: usize) -> Vec<u8> {
    let mut m = mask.to_vec();
    if width < 3 || height < 3 {
        return m;
    }
    for _ in 0..500 {
        let changed = pass(&mut m, width, height, 0) | pass(&mut m, width, height, 1);
        if !changed {
            break;
        }
    }
    m
}

/// 一轮 Zhang–Suen 子迭代；`step` 0/1 对应两个子步骤。返回是否有像素被删除。
fn pass(m: &mut [u8], w: usize, h: usize, step: usize) -> bool {
    let mut to_remove: Vec<usize> = Vec::new();
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let idx = y * w + x;
            if m[idx] != 1 {
                continue;
            }
            // P2..P9 顺时针：上、右上、右、右下、下、左下、左、左上
            let p = [
                m[(y - 1) * w + x],
                m[(y - 1) * w + x + 1],
                m[y * w + x + 1],
                m[(y + 1) * w + x + 1],
                m[(y + 1) * w + x],
                m[(y + 1) * w + x - 1],
                m[y * w + x - 1],
                m[(y - 1) * w + x - 1],
            ];
            let b: u32 = p.iter().map(|&v| u32::from(v)).sum();
            if !(2..=6).contains(&b) {
                continue;
            }
            let a = (0..8).filter(|&i| p[i] == 0 && p[(i + 1) % 8] == 1).count();
            if a != 1 {
                continue;
            }
            let (c1, c2) = if step == 0 {
                (p[0] * p[2] * p[4], p[2] * p[4] * p[6])
            } else {
                (p[0] * p[2] * p[6], p[0] * p[4] * p[6])
            };
            if c1 == 0 && c2 == 0 {
                to_remove.push(idx);
            }
        }
    }
    let changed = !to_remove.is_empty();
    for idx in to_remove {
        m[idx] = 0;
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thick_bar_becomes_single_line() {
        // 7×9 实心竖条（宽 3）→ 骨架应为单列
        let (w, h) = (7, 9);
        let mut mask = vec![0u8; w * h];
        for y in 1..h - 1 {
            for x in 2..5 {
                mask[y * w + x] = 1;
            }
        }
        let sk = skeletonize(&mask, w, h);
        // Zhang–Suen 会把端部收缩约 1px：允许端行空，但任何行不得宽于 1px。
        let mut total = 0usize;
        for y in 1..h - 1 {
            let count: usize = (0..w).map(|x| sk[y * w + x] as usize).sum();
            assert!(count <= 1, "row {y} wider than 1px: {count}");
            total += count;
        }
        assert!(total >= h - 6, "骨架应保留大部分长度，实际 {total}");
    }

    #[test]
    fn single_pixel_line_is_stable() {
        let (w, h) = (9, 5);
        let mut mask = vec![0u8; w * h];
        for x in 1..w - 1 {
            mask[2 * w + x] = 1;
        }
        let sk = skeletonize(&mask, w, h);
        assert_eq!(sk, mask);
    }
}
