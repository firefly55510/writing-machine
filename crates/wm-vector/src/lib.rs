//! `wm-vector`：SVG / DXF 导入与路径归一化（M4）。
//!
//! - **SVG**（SvgTab）：`usvg` 解析（含变换/单位/文本转路径），曲线自适应展平，96dpi → mm。
//! - **DXF**（DxfTab）：ASCII DXF 解析（LINE/LWPOLYLINE/POLYLINE/CIRCLE/ARC/ELLIPSE/SPLINE/INSERT），
//!   单位按 mm，y 轴翻转为页面向下。
//! - **PDF**：原程序经 PDF 页栅格化后走 EdgeTab；本框架暂未内置 PDF 渲染（见 roadmap 开放问题），
//!   返回明确的未支持错误。
//!
//! 结果统一**等比适配并居中**到页面可书写区域（[`place_on_page`]）。
#![forbid(unsafe_code)]

pub mod dxf;
pub mod svg;

use std::path::Path;

use wm_core::{Artwork, Error, Result, VectorParams};

pub use dxf::import_dxf_bytes;
pub use svg::import_svg_bytes;

/// 按扩展名分派到 SVG / DXF 解析器，输出页面坐标下的 [`Artwork`]。
pub fn import(path: &Path, params: &VectorParams) -> Result<Artwork> {
    let bytes = std::fs::read(path)?;
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
    import_bytes(name, &bytes, params)
}

/// 按文件名（扩展名）与字节导入。
pub fn import_bytes(name: &str, bytes: &[u8], params: &VectorParams) -> Result<Artwork> {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    let lines = match ext.as_str() {
        "svg" => import_svg_bytes(bytes, params)?,
        "dxf" => import_dxf_bytes(bytes, params)?,
        "pdf" => {
            return Err(Error::UnsupportedFormat(
                "PDF 导入暂未支持：请先将 PDF 页导出为图片后走边缘图/单线字流程".into(),
            ))
        }
        other => {
            return Err(Error::UnsupportedFormat(format!(
                "矢量导入不支持的扩展名: {other}"
            )))
        }
    };
    place_on_page(&lines, &params.page)
}

/// 把 mm 坐标折线等比适配、居中放置到页面可书写区域。
///
/// 实现已下沉到 [`wm_geometry::place_on_page`]（与位图导入共用），此处保留导出以兼容公共 API。
pub use wm_geometry::place_on_page;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_dispatch_fits_page() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><rect x="0" y="0" width="100" height="100" fill="none" stroke="black"/></svg>"#;
        let art = import_bytes("a.svg", svg, &VectorParams::default()).unwrap();
        assert_eq!(art.pages.len(), 1);
        let page = &art.pages[0];
        assert!(!page.strokes.is_empty());
        for s in &page.strokes {
            for p in &s.points {
                assert!(p.x >= 0.0 && p.x <= page.size.width);
                assert!(p.y >= 0.0 && p.y <= page.size.height);
            }
        }
    }

    #[test]
    fn dxf_dispatch() {
        let dxf =
            b"0\nSECTION\n2\nENTITIES\n0\nLINE\n10\n0\n20\n0\n11\n10\n21\n10\n0\nENDSEC\n0\nEOF\n";
        let art = import_bytes("b.dxf", dxf, &VectorParams::default()).unwrap();
        assert_eq!(art.pages[0].strokes.len(), 1);
    }

    #[test]
    fn pdf_reports_unsupported() {
        let err = import_bytes("c.pdf", b"%PDF-1.4", &VectorParams::default()).unwrap_err();
        assert!(err.to_string().contains("PDF"));
    }

    #[test]
    fn unknown_extension_errors() {
        assert!(import_bytes("x.xyz", b"", &VectorParams::default()).is_err());
    }
}
