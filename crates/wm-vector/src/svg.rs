//! SVG 导入（替代原 `n_pkg/r` + SVGSalamander）：基于 `usvg` 解析，
//! 曲线自适应展平为折线，坐标按 96dpi 换算为 mm。

use std::sync::{Arc, OnceLock};

use wm_core::{Error, Point, Polyline, Result, VectorParams};
use wm_geometry::simplify;

/// 曲线展平容差（px）。
const FLATTEN_TOL: f64 = 0.1;
/// 96dpi 下 px → mm。
const PX_TO_MM: f64 = 25.4 / 96.0;

/// 系统字体库全局缓存：扫描系统字体开销大，只需加载一次。
fn system_fontdb() -> Arc<usvg::fontdb::Database> {
    static DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    })
    .clone()
}

/// 解析 SVG 字节为折线（mm 坐标，y 向下，与页面坐标一致）。
pub fn import_svg_bytes(bytes: &[u8], params: &VectorParams) -> Result<Vec<Polyline>> {
    let opt = usvg::Options {
        dpi: 96.0,
        fontdb: system_fontdb(),
        ..Default::default()
    };
    let tree = usvg::Tree::from_data(bytes, &opt)
        .map_err(|e| Error::InvalidData(format!("解析 SVG 失败: {e}")))?;
    let mut out: Vec<Polyline> = Vec::new();
    walk(tree.root(), &mut out);
    let tol_mm = f64::from(params.simplify_tolerance);
    if tol_mm > 0.0 {
        for pl in &mut out {
            pl.points = simplify(&pl.points, tol_mm);
        }
    }
    out.retain(|pl| pl.points.len() >= 2);
    Ok(out)
}

fn walk(group: &usvg::Group, out: &mut Vec<Polyline>) {
    for node in group.children() {
        match node {
            usvg::Node::Group(g) => walk(g, out),
            usvg::Node::Path(p) => {
                let ts = node.abs_transform();
                let map = |x: f32, y: f32| -> Point {
                    let x = f64::from(x);
                    let y = f64::from(y);
                    Point::new(
                        (f64::from(ts.sx) * x + f64::from(ts.kx) * y + f64::from(ts.tx)) * PX_TO_MM,
                        (f64::from(ts.ky) * x + f64::from(ts.sy) * y + f64::from(ts.ty)) * PX_TO_MM,
                    )
                };
                let mut current: Vec<Point> = Vec::new();
                let mut closed = false;
                let mut start = Point::ZERO;
                let mut cursor = Point::ZERO;
                for seg in p.data().segments() {
                    match seg {
                        usvg::tiny_skia_path::PathSegment::MoveTo(pt) => {
                            if current.len() >= 2 {
                                out.push(Polyline {
                                    points: std::mem::take(&mut current),
                                    closed,
                                });
                            }
                            current.clear();
                            closed = false;
                            start = map(pt.x, pt.y);
                            cursor = start;
                            current.push(start);
                        }
                        usvg::tiny_skia_path::PathSegment::LineTo(pt) => {
                            cursor = map(pt.x, pt.y);
                            current.push(cursor);
                        }
                        usvg::tiny_skia_path::PathSegment::QuadTo(c, pt) => {
                            let c = map(c.x, c.y);
                            let e = map(pt.x, pt.y);
                            flatten_quad(cursor, c, e, &mut current);
                            cursor = e;
                        }
                        usvg::tiny_skia_path::PathSegment::CubicTo(c1, c2, pt) => {
                            let c1 = map(c1.x, c1.y);
                            let c2 = map(c2.x, c2.y);
                            let e = map(pt.x, pt.y);
                            flatten_cubic(cursor, c1, c2, e, &mut current);
                            cursor = e;
                        }
                        usvg::tiny_skia_path::PathSegment::Close => {
                            closed = true;
                            if cursor != start {
                                current.push(start);
                            }
                            cursor = start;
                        }
                    }
                }
                if current.len() >= 2 {
                    out.push(Polyline {
                        points: current,
                        closed,
                    });
                }
            }
            // 文本已由 usvg 转为路径（依赖系统字体）；位图节点忽略。
            usvg::Node::Text(_) | usvg::Node::Image(_) => {}
        }
    }
}

fn flatten_quad(a: Point, c: Point, b: Point, out: &mut Vec<Point>) {
    // 控制点到弦的距离足够小则直接连线，否则 de Casteljau 二分。
    let dev = wm_geometry::distance_to_segment(c, a, b);
    if dev <= FLATTEN_TOL * PX_TO_MM || out.len() > 4096 {
        out.push(b);
        return;
    }
    let ac = mid(a, c);
    let cb = mid(c, b);
    let m = mid(ac, cb);
    flatten_quad(a, ac, m, out);
    flatten_quad(m, cb, b, out);
}

fn flatten_cubic(a: Point, c1: Point, c2: Point, b: Point, out: &mut Vec<Point>) {
    let dev =
        wm_geometry::distance_to_segment(c1, a, b).max(wm_geometry::distance_to_segment(c2, a, b));
    if dev <= FLATTEN_TOL * PX_TO_MM || out.len() > 4096 {
        out.push(b);
        return;
    }
    let a1 = mid(a, c1);
    let c12 = mid(c1, c2);
    let c2b = mid(c2, b);
    let a2 = mid(a1, c12);
    let c2m = mid(c12, c2b);
    let m = mid(a2, c2m);
    flatten_cubic(a, a1, a2, m, out);
    flatten_cubic(m, c2m, c2b, b, out);
}

fn mid(a: Point, b: Point) -> Point {
    Point::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> VectorParams {
        VectorParams::default()
    }

    #[test]
    fn rect_and_line_import() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><rect x="10" y="10" width="80" height="80" fill="none" stroke="black"/><path d="M0 0 L100 100" stroke="black"/></svg>"#;
        let lines = import_svg_bytes(svg, &params()).unwrap();
        assert!(lines.iter().any(|l| l.closed), "矩形应为闭合轮廓");
        assert!(lines.iter().any(|l| !l.closed && l.points.len() == 2));
        // 100px @96dpi ≈ 26.46mm
        let max_x = lines
            .iter()
            .flat_map(|l| l.points.iter())
            .map(|p| p.x)
            .fold(0.0f64, f64::max);
        assert!((max_x - 100.0 * PX_TO_MM).abs() < 0.01);
    }

    #[test]
    fn cubic_is_flattened() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><path d="M0 50 C 25 0, 75 100, 100 50" fill="none" stroke="black"/></svg>"#;
        let lines = import_svg_bytes(svg, &params()).unwrap();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].points.len() > 8, "曲线应被展平为多段折线");
    }

    #[test]
    fn transform_is_applied() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><g transform="translate(10,20)"><path d="M0 0 L10 0" stroke="black"/></g></svg>"#;
        let lines = import_svg_bytes(svg, &params()).unwrap();
        let p0 = lines[0].points[0];
        assert!((p0.x - 10.0 * PX_TO_MM).abs() < 1e-6);
        assert!((p0.y - 20.0 * PX_TO_MM).abs() < 1e-6);
    }
}
