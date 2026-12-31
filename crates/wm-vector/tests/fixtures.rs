//! 夹具回归测试：`tests/fixtures/sample.svg`、`sample.dxf`（真实结构的矢量样例）。

use std::path::PathBuf;

use wm_core::VectorParams;
use wm_vector::import_bytes;

fn fixture(name: &str) -> (String, Vec<u8>) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name);
    let bytes =
        std::fs::read(&path).unwrap_or_else(|e| panic!("读取夹具 {} 失败: {e}", path.display()));
    (name.to_string(), bytes)
}

#[test]
fn svg_fixture_imports_and_fits_page() {
    let (name, bytes) = fixture("sample.svg");
    let art = import_bytes(&name, &bytes, &VectorParams::default()).expect("导入 sample.svg");
    assert_eq!(art.pages.len(), 1);
    let page = &art.pages[0];
    // 三角(闭合) + 矩形(闭合) + 圆(闭合) + 贝塞尔曲线(开放) = 4 笔画
    assert_eq!(page.strokes.len(), 4, "笔画数: {}", page.strokes.len());
    assert_eq!(
        page.strokes.iter().filter(|s| s.closed).count(),
        3,
        "三角/矩形/圆应为闭合轮廓"
    );
    assert!(
        page.strokes.iter().any(|s| !s.closed && s.points.len() > 8),
        "三次贝塞尔应被展平为多段折线"
    );
    assert!(art.stroke_count() >= 4);
    // place_on_page 后全部落在页面内
    for s in &page.strokes {
        for p in &s.points {
            assert!(
                p.x.is_finite()
                    && p.y.is_finite()
                    && p.x >= -1e-6
                    && p.x <= page.size.width + 1e-6
                    && p.y >= -1e-6
                    && p.y <= page.size.height + 1e-6,
                "越界点 {p:?}（页面 {:?}）",
                page.size
            );
        }
    }
}

#[test]
fn dxf_fixture_imports_all_entities() {
    let (name, bytes) = fixture("sample.dxf");
    let art = import_bytes(&name, &bytes, &VectorParams::default()).expect("导入 sample.dxf");
    assert_eq!(art.pages.len(), 1);
    let page = &art.pages[0];
    // LINE + 带凸度闭合 LWPOLYLINE + CIRCLE + ARC + POLYLINE = 5 笔画
    assert_eq!(page.strokes.len(), 5, "笔画数: {}", page.strokes.len());
    // 闭合的只有 CIRCLE 与带凸度的闭合 LWPOLYLINE；其余（LINE/ARC/POLYLINE）开放
    assert_eq!(
        page.strokes.iter().filter(|s| s.closed).count(),
        2,
        "闭合笔画数"
    );
    assert!(
        page.strokes
            .iter()
            .any(|s| s.closed && s.points.len() >= 5 && s.points.len() < 25),
        "闭合 LWPOLYLINE（含凸度弧段）应保留为闭合轮廓"
    );
    assert!(
        page.strokes
            .iter()
            .any(|s| !s.closed && s.points.len() == 3),
        "POLYLINE 3 个顶点应为开放折线"
    );
    assert!(
        page.strokes.iter().any(|s| s.closed && s.points.len() > 12),
        "CIRCLE 应离散为闭合多边形"
    );
    for s in &page.strokes {
        for p in &s.points {
            assert!(
                p.x.is_finite()
                    && p.y.is_finite()
                    && p.x >= -1e-6
                    && p.x <= page.size.width + 1e-6
                    && p.y >= -1e-6
                    && p.y <= page.size.height + 1e-6,
                "越界点 {p:?}"
            );
        }
    }
}

#[test]
fn pdf_fixture_reports_unsupported() {
    let err = import_bytes("sample.pdf", b"%PDF-1.4", &VectorParams::default()).unwrap_err();
    assert!(err.to_string().contains("PDF"));
}
