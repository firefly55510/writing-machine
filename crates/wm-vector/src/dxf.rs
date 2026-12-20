//! DXF（ASCII）导入：替代原 Kabeja `Parser` + `SVGGenerator` 路径。
//!
//! 支持 LINE / LWPOLYLINE（含凸度圆弧）/ POLYLINE+VERTEX / CIRCLE / ARC / ELLIPSE /
//! SPLINE（优先拟合点）/ INSERT（块引用，缩放+旋转）。单位按 mm 处理；
//! DXF 的 y 向上，导入后按包围盒翻转为页面 y 向下。

use std::collections::HashMap;

use wm_core::{Error, Point, Polyline, Result, VectorParams};
use wm_geometry::simplify;

/// 一对 DXF 组码（code, value）。
type Pair = (i32, String);

#[derive(Debug, Default, Clone)]
struct Entity {
    kind: String,
    pairs: Vec<Pair>,
}

/// 块定义：基点（BLOCK 头的 10/20）+ 块内实体。INSERT 变换需先减去基点。
#[derive(Debug, Default, Clone)]
struct BlockDef {
    base: Point,
    entities: Vec<Entity>,
}

impl Entity {
    fn get(&self, code: i32) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(c, _)| *c == code)
            .map(|(_, v)| v.as_str())
    }
    fn num(&self, code: i32, default: f64) -> f64 {
        self.get(code)
            .and_then(|v| v.trim().parse::<f64>().ok())
            .unwrap_or(default)
    }
    fn pt(&self, xc: i32, yc: i32) -> Point {
        Point::new(self.num(xc, 0.0), self.num(yc, 0.0))
    }
    fn flag(&self, bit: i32) -> bool {
        (self.num(70, 0.0) as i64) & (bit as i64) != 0
    }
}

/// 解析 DXF 字节为折线（mm，y 已翻转为向下）。
pub fn import_dxf_bytes(bytes: &[u8], params: &VectorParams) -> Result<Vec<Polyline>> {
    let text = String::from_utf8_lossy(bytes);
    let pairs = tokenize(&text)?;
    let (blocks, entities) = split_sections(&pairs);
    let entities = merge_polyline_vertices(entities);
    let mut out: Vec<Polyline> = Vec::new();
    for e in &entities {
        emit(e, &blocks, &mut out, 0);
    }
    // y 翻转（DXF y 向上 → 页面向下）
    let max_y = out
        .iter()
        .flat_map(|l| l.points.iter())
        .map(|p| p.y)
        .fold(f64::NEG_INFINITY, f64::max);
    if max_y.is_finite() {
        for pl in &mut out {
            for p in &mut pl.points {
                p.y = max_y - p.y;
            }
        }
    }
    let tol = f64::from(params.simplify_tolerance);
    if tol > 0.0 {
        for pl in &mut out {
            pl.points = simplify(&pl.points, tol);
        }
    }
    out.retain(|pl| pl.points.len() >= 2);
    Ok(out)
}

fn tokenize(text: &str) -> Result<Vec<Pair>> {
    let mut lines = text.lines().map(|l| l.trim());
    let mut pairs = Vec::new();
    while let Some(code) = lines.next() {
        let Some(value) = lines.next() else { break };
        let code: i32 = code
            .parse()
            .map_err(|_| Error::InvalidData(format!("DXF 组码无效: {code}")))?;
        pairs.push((code, value.to_string()));
    }
    if pairs.is_empty() {
        return Err(Error::InvalidData("DXF 文件为空或不是 ASCII DXF".into()));
    }
    Ok(pairs)
}

/// 切分 BLOCKS 与 ENTITIES 段。
fn split_sections(pairs: &[Pair]) -> (HashMap<String, BlockDef>, Vec<Entity>) {
    let mut blocks: HashMap<String, BlockDef> = HashMap::new();
    let mut entities: Vec<Entity> = Vec::new();
    let mut section = String::new();
    let mut current_block: Option<String> = None;
    let mut i = 0;
    while i < pairs.len() {
        let (code, value) = &pairs[i];
        if *code == 0 && value == "SECTION" {
            if let Some((2, name)) = pairs.get(i + 1) {
                section = name.clone();
            }
        } else if *code == 0 && value == "ENDSEC" {
            section.clear();
            current_block = None;
        } else if *code == 0 && section == "BLOCKS" && value == "BLOCK" {
            // 块头属性扫描到下一个 0 组码为止（块名/基点可能离 BLOCK 较远，
            // 固定 take(6) 会漏掉名字导致 INSERT 丢块）
            let header: Vec<&Pair> = pairs[i + 1..].iter().take_while(|(c, _)| *c != 0).collect();
            let name = header
                .iter()
                .find(|(c, _)| *c == 2)
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            let base = Point::new(
                header
                    .iter()
                    .find(|(c, _)| *c == 10)
                    .and_then(|(_, v)| v.trim().parse().ok())
                    .unwrap_or(0.0),
                header
                    .iter()
                    .find(|(c, _)| *c == 20)
                    .and_then(|(_, v)| v.trim().parse().ok())
                    .unwrap_or(0.0),
            );
            current_block = Some(name.clone());
            blocks.entry(name).or_insert(BlockDef {
                base,
                entities: Vec::new(),
            });
        } else if *code == 0 && section == "BLOCKS" && value == "ENDBLK" {
            current_block = None;
        } else if *code == 0 && (section == "ENTITIES" || section == "BLOCKS") {
            // 收集一个实体：从当前 0 组码到下一个 0 组码。
            let mut e = Entity {
                kind: value.clone(),
                pairs: Vec::new(),
            };
            i += 1;
            while i < pairs.len() && pairs[i].0 != 0 {
                e.pairs.push(pairs[i].clone());
                i += 1;
            }
            match &current_block {
                Some(name) if section == "BLOCKS" => blocks.get_mut(name).unwrap().entities.push(e),
                _ if section == "ENTITIES" => entities.push(e),
                _ => {}
            }
            continue;
        }
        i += 1;
    }
    (blocks, entities)
}

fn emit(e: &Entity, blocks: &HashMap<String, BlockDef>, out: &mut Vec<Polyline>, depth: usize) {
    match e.kind.as_str() {
        "LINE" => {
            out.push(Polyline {
                points: vec![e.pt(10, 20), e.pt(11, 21)],
                closed: false,
            });
        }
        "LWPOLYLINE" => {
            let verts: Vec<(Point, f64)> = collect_pairs(&e.pairs, 10, 20, 42);
            push_polyline_with_bulge(&verts, e.flag(1), out);
        }
        "POLYLINE" => {
            // VERTEX 已作为独立实体收集在 pairs 之后？此处 POLYLINE 的 pairs 不含 VERTEX；
            // split_sections 把 VERTEX 当作独立实体，需要向后聚合：在调用层处理。
            let verts: Vec<(Point, f64)> = collect_pairs(&e.pairs, 10, 20, 42);
            if verts.len() >= 2 {
                push_polyline_with_bulge(&verts, e.flag(1), out);
            }
        }
        "CIRCLE" => {
            let c = e.pt(10, 20);
            let r = e.num(40, 0.0);
            if r > 0.0 {
                out.push(arc(c, r, 0.0, 360.0, true));
            }
        }
        "ARC" => {
            let c = e.pt(10, 20);
            let r = e.num(40, 0.0);
            if r > 0.0 {
                out.push(arc(c, r, e.num(50, 0.0), e.num(51, 360.0), false));
            }
        }
        "ELLIPSE" => {
            let c = e.pt(10, 20);
            let major = e.pt(11, 21);
            let ratio = e.num(40, 1.0);
            let t0 = e.num(41, 0.0);
            let t1 = e.num(42, std::f64::consts::TAU);
            let minor = Point::new(-major.y * ratio, major.x * ratio);
            let steps = 64;
            let mut pts = Vec::new();
            for i in 0..=steps {
                let t = t0 + (t1 - t0) * i as f64 / steps as f64;
                pts.push(Point::new(
                    c.x + major.x * t.cos() + minor.x * t.sin(),
                    c.y + major.y * t.cos() + minor.y * t.sin(),
                ));
            }
            out.push(Polyline {
                points: pts,
                closed: (t1 - t0).abs() >= std::f64::consts::TAU - 1e-6,
            });
        }
        "SPLINE" => {
            let fit: Vec<Point> = collect_points(&e.pairs, 11, 21);
            let ctrl: Vec<Point> = collect_points(&e.pairs, 10, 20);
            let pts = if fit.len() >= 2 { fit } else { ctrl };
            if pts.len() >= 2 {
                out.push(Polyline {
                    points: pts,
                    closed: e.flag(1),
                });
            }
        }
        "INSERT" => {
            if depth >= 8 {
                return;
            }
            let name = e.get(2).unwrap_or("");
            let Some(block) = blocks.get(name) else {
                return;
            };
            let ins = e.pt(10, 20);
            let sx = e.num(41, 1.0);
            let sy = e.num(42, 1.0);
            let rot = e.num(50, 0.0).to_radians();
            let (sin, cos) = rot.sin_cos();
            let mut sub: Vec<Polyline> = Vec::new();
            for be in &block.entities {
                emit(be, blocks, &mut sub, depth + 1);
            }
            for pl in sub {
                let pts = pl
                    .points
                    .into_iter()
                    .map(|p| {
                        // DXF 规范：先减去块基点，再缩放/旋转，最后平移到插入点
                        let x = (p.x - block.base.x) * sx;
                        let y = (p.y - block.base.y) * sy;
                        Point::new(ins.x + x * cos - y * sin, ins.y + x * sin + y * cos)
                    })
                    .collect();
                out.push(Polyline {
                    points: pts,
                    closed: pl.closed,
                });
            }
        }
        _ => {}
    }
}

/// POLYLINE 的 VERTEX 聚合：把 POLYLINE 与其后连续 VERTEX 合并为一个实体。
fn merge_polyline_vertices(entities: Vec<Entity>) -> Vec<Entity> {
    let mut out: Vec<Entity> = Vec::new();
    let mut iter = entities.into_iter().peekable();
    while let Some(mut e) = iter.next() {
        if e.kind == "POLYLINE" {
            // POLYLINE 自身的 10/20/30 是哑元（规范恒为 0），不是顶点；
            // 不剔除会在顶点序列最前面混入一个原点，多出一条连向原点的线
            e.pairs.retain(|(c, _)| !matches!(c, 10 | 20 | 30));
            while let Some(next) = iter.peek() {
                if next.kind == "VERTEX" {
                    let v = iter.next().unwrap();
                    e.pairs.extend(v.pairs);
                } else {
                    break;
                }
            }
            // 跳过 SEQEND
            if let Some(next) = iter.peek() {
                if next.kind == "SEQEND" {
                    iter.next();
                }
            }
        }
        out.push(e);
    }
    out
}

fn collect_pairs(pairs: &[Pair], xc: i32, yc: i32, bulge_code: i32) -> Vec<(Point, f64)> {
    let mut out: Vec<(Point, f64)> = Vec::new();
    let mut x: Option<f64> = None;
    for (c, v) in pairs {
        let Ok(n) = v.trim().parse::<f64>() else {
            continue;
        };
        if *c == xc {
            x = Some(n);
        } else if *c == yc {
            if let Some(x) = x.take() {
                out.push((Point::new(x, n), 0.0));
            }
        } else if *c == bulge_code {
            // 凸度组码跟随其所属顶点的 10/20 之后。
            if let Some(last) = out.last_mut() {
                last.1 = n;
            }
        }
    }
    out
}

fn collect_points(pairs: &[Pair], xc: i32, yc: i32) -> Vec<Point> {
    collect_pairs(pairs, xc, yc, -999)
        .into_iter()
        .map(|(p, _)| p)
        .collect()
}

fn push_polyline_with_bulge(verts: &[(Point, f64)], closed: bool, out: &mut Vec<Polyline>) {
    if verts.len() < 2 {
        return;
    }
    let mut pts: Vec<Point> = vec![verts[0].0];
    let n = verts.len();
    let segs = if closed { n } else { n - 1 };
    for i in 0..segs {
        let a = verts[i].0;
        let b = verts[(i + 1) % n].0;
        let bulge = verts[i].1;
        if bulge.abs() < 1e-9 {
            pts.push(b);
        } else {
            pts.extend(bulge_arc(a, b, bulge));
        }
    }
    out.push(Polyline {
        points: pts,
        closed,
    });
}

/// 凸度圆弧：bulge = tan(包含角/4)，符号表示方向。返回不含起点的弧上点列。
fn bulge_arc(a: Point, b: Point, bulge: f64) -> Vec<Point> {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let chord = (dx * dx + dy * dy).sqrt();
    if chord < 1e-9 {
        return vec![b];
    }
    let sagitta = bulge * chord / 2.0;
    let radius = (chord * chord / 4.0 + sagitta * sagitta) / (2.0 * sagitta.abs());
    let mid = Point::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0);
    // 弦的法向（左侧）
    let nx = -dy / chord;
    let ny = dx / chord;
    let h = radius - sagitta.abs();
    // 正凸度弧向行进方向左侧凸出，圆心在弦的右侧。
    let center = Point::new(
        mid.x - nx * h * bulge.signum(),
        mid.y - ny * h * bulge.signum(),
    );
    let a0 = (a.y - center.y).atan2(a.x - center.x);
    let a1 = (b.y - center.y).atan2(b.x - center.x);
    let mut sweep = a1 - a0;
    // 正凸度 → 顺时针扫掠（DXF y 向上坐标系中向左侧凸出）。
    if bulge > 0.0 {
        while sweep >= 0.0 {
            sweep -= std::f64::consts::TAU;
        }
    } else {
        while sweep <= 0.0 {
            sweep += std::f64::consts::TAU;
        }
    }
    let steps = ((sweep.abs() / 0.1).ceil() as usize).clamp(2, 128);
    let r = (a.x - center.x).hypot(a.y - center.y);
    let mut pts = Vec::new();
    for i in 1..=steps {
        let t = a0 + sweep * i as f64 / steps as f64;
        pts.push(Point::new(center.x + r * t.cos(), center.y + r * t.sin()));
    }
    pts
}

fn arc(c: Point, r: f64, start_deg: f64, end_deg: f64, full: bool) -> Polyline {
    let a0 = start_deg.to_radians();
    let mut sweep = (end_deg - start_deg).to_radians();
    if full {
        sweep = std::f64::consts::TAU;
    } else if sweep <= 0.0 {
        sweep += std::f64::consts::TAU;
    }
    let steps = ((sweep.abs() / 0.0873).ceil() as usize).clamp(2, 256);
    let mut pts = Vec::new();
    for i in 0..=steps {
        let t = a0 + sweep * i as f64 / steps as f64;
        pts.push(Point::new(c.x + r * t.cos(), c.y + r * t.sin()));
    }
    Polyline {
        points: pts,
        closed: full,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n2\nBOX\n10\n0\n20\n0\n0\nLINE\n10\n0\n20\n0\n11\n10\n21\n0\n0\nLINE\n10\n10\n20\n0\n11\n10\n21\n10\n0\nENDBLK\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n0\nLINE\n10\n0\n20\n0\n11\n50\n21\n30\n0\nLWPOLYLINE\n90\n4\n70\n1\n10\n0\n20\n0\n10\n20\n20\n0\n10\n20\n20\n20\n10\n0\n20\n20\n0\nCIRCLE\n10\n60\n20\n60\n40\n5\n0\nARC\n10\n80\n20\n80\n40\n10\n50\n0\n51\n90\n0\nINSERT\n2\nBOX\n10\n100\n20\n100\n41\n2\n42\n2\n50\n0\n0\nENDSEC\n0\nEOF\n";

    #[test]
    fn parses_entities_and_blocks() {
        let lines = import_dxf_bytes(SAMPLE.as_bytes(), &VectorParams::default()).unwrap();
        // LINE + LWPOLYLINE + CIRCLE + ARC + INSERT(2 lines) = 6
        assert_eq!(lines.len(), 6);
        assert!(
            lines.iter().any(|l| l.closed && l.points.len() == 5),
            "闭合多段线"
        );
        assert!(lines.iter().any(|l| l.closed && l.points.len() > 30), "圆");
        // y 翻转后所有 y >= 0
        assert!(lines.iter().flat_map(|l| &l.points).all(|p| p.y >= -1e-9));
    }

    #[test]
    fn bulge_produces_arc_points() {
        let dxf = "0\nSECTION\n2\nENTITIES\n0\nLWPOLYLINE\n90\n2\n70\n0\n10\n0\n20\n0\n42\n1\n10\n10\n20\n0\n0\nENDSEC\n0\nEOF\n";
        let lines = import_dxf_bytes(dxf.as_bytes(), &VectorParams::default()).unwrap();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].points.len() > 10, "半圆凸度应展平为多段");
    }

    #[test]
    fn polyline_vertices_merged() {
        let dxf = "0\nSECTION\n2\nENTITIES\n0\nPOLYLINE\n70\n1\n0\nVERTEX\n10\n0\n20\n0\n0\nVERTEX\n10\n10\n20\n0\n0\nVERTEX\n10\n10\n20\n10\n0\nSEQEND\n0\nENDSEC\n0\nEOF\n";
        let pairs = tokenize(dxf).unwrap();
        let (_, entities) = split_sections(&pairs);
        let merged = merge_polyline_vertices(entities);
        let mut out = Vec::new();
        for e in &merged {
            emit(e, &HashMap::new(), &mut out, 0);
        }
        assert_eq!(out.len(), 1);
        assert!(out[0].closed);
        assert_eq!(out[0].points.len(), 4);
    }

    #[test]
    fn polyline_dummy_origin_is_not_a_vertex() {
        // POLYLINE 自身带 10/20/30 哑元（恒 0）：不得混入顶点序列
        let dxf = "0\nSECTION\n2\nENTITIES\n0\nPOLYLINE\n70\n0\n10\n0\n20\n0\n30\n0\n0\nVERTEX\n10\n5\n20\n5\n0\nVERTEX\n10\n15\n20\n5\n0\nSEQEND\n0\nENDSEC\n0\nEOF\n";
        let lines = import_dxf_bytes(dxf.as_bytes(), &VectorParams::default()).unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(
            lines[0].points.len(),
            2,
            "不应多出连向原点的顶点: {:?}",
            lines[0].points
        );
    }

    #[test]
    fn block_name_found_beyond_six_pairs() {
        // 块名 2 组码离 BLOCK 超过 6 对（中间有 70/10/20/30/8/6/62）：仍须找到
        let dxf = "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n70\n0\n10\n0\n20\n0\n30\n0\n8\nL1\n6\nBYLAYER\n62\n256\n2\nFAR\n0\nLINE\n10\n0\n20\n0\n11\n10\n21\n0\n0\nENDBLK\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n0\nINSERT\n2\nFAR\n10\n0\n20\n0\n0\nENDSEC\n0\nEOF\n";
        let lines = import_dxf_bytes(dxf.as_bytes(), &VectorParams::default()).unwrap();
        assert_eq!(lines.len(), 1, "块名漏找会导致 INSERT 丢块");
    }

    #[test]
    fn insert_subtracts_block_base_point() {
        // 块基点 (10,10)，块内线 (10,10)-(20,10)；插入点 (100,100)、无缩放旋转
        // 正确结果：(100,100)-(110,100)（y 翻转后 y=0）；未减基点会偏移到 (110,110)
        let dxf = "0\nSECTION\n2\nBLOCKS\n0\nBLOCK\n2\nB\n10\n10\n20\n10\n0\nLINE\n10\n10\n20\n10\n11\n20\n21\n10\n0\nENDBLK\n0\nENDSEC\n0\nSECTION\n2\nENTITIES\n0\nINSERT\n2\nB\n10\n100\n20\n100\n0\nENDSEC\n0\nEOF\n";
        let lines = import_dxf_bytes(dxf.as_bytes(), &VectorParams::default()).unwrap();
        assert_eq!(lines.len(), 1);
        let min_x = lines[0]
            .points
            .iter()
            .map(|p| p.x)
            .fold(f64::INFINITY, f64::min);
        assert!((min_x - 100.0).abs() < 1e-9, "min_x={min_x}");
    }

    #[test]
    fn empty_input_errors() {
        assert!(import_dxf_bytes(b"", &VectorParams::default()).is_err());
    }
}
