//! DOCX 抽取：解析 `word/document.xml` 的段落与表格（替代 POI `XWPFDocument`）。

use wm_core::{Error, Result};

use crate::read_zip_entry;

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

/// 读取 `w:` 命名空间属性（兼容无命名空间写法）。
fn w_attr<'a>(node: roxmltree::Node<'a, 'a>, name: &str) -> Option<&'a str> {
    node.attribute((W_NS, name))
        .or_else(|| node.attribute(name))
}

/// 一个段落：文本 + 是否红字（首 run 颜色 `FF0000`）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Paragraph {
    pub text: String,
    pub red: bool,
}

/// 纵向合并标记。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VMerge {
    #[default]
    None,
    Restart,
    Continue,
}

/// 表格单元格。
#[derive(Debug, Clone, Default)]
pub struct TableCell {
    pub paragraphs: Vec<Paragraph>,
    pub grid_span: u32,
    pub v_merge: VMerge,
}

impl TableCell {
    /// 单元格文本（`red_only` 时仅红字段落，按原规则以换行连接）。
    pub fn text(&self, red_only: bool) -> String {
        if self.v_merge == VMerge::Continue {
            return String::new();
        }
        self.paragraphs
            .iter()
            .filter(|p| !red_only || p.red)
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// 一个表格。
#[derive(Debug, Clone, Default)]
pub struct DocTable {
    pub rows: Vec<Vec<TableCell>>,
}

impl DocTable {
    /// 转为文本网格，展开 `gridSpan`（跨列补空串）。
    pub fn to_text_grid(&self, red_only: bool) -> Vec<Vec<String>> {
        self.rows
            .iter()
            .map(|row| {
                let mut cells = Vec::new();
                for cell in row {
                    cells.push(cell.text(red_only));
                    for _ in 1..cell.grid_span.max(1) {
                        cells.push(String::new());
                    }
                }
                cells
            })
            .collect()
    }
}

/// 读取 `.docx`，抽取段落与表格。
pub fn extract_docx(bytes: &[u8]) -> Result<crate::ExtractedDoc> {
    let xml = read_zip_entry(bytes, "word/document.xml")?;
    let text = String::from_utf8_lossy(&xml);
    let doc = roxmltree::Document::parse(&text)
        .map_err(|e| Error::InvalidData(format!("解析 document.xml 失败: {e}")))?;
    let body = doc
        .descendants()
        .find(|n| n.has_tag_name("body"))
        .ok_or_else(|| Error::InvalidData("document.xml 缺少 body".into()))?;

    let mut paragraphs = Vec::new();
    let mut tables = Vec::new();
    for child in body.children().filter(|n| n.is_element()) {
        match child.tag_name().name() {
            "p" => paragraphs.push(parse_paragraph(child)),
            "tbl" => tables.push(parse_table(child)),
            _ => {}
        }
    }
    Ok(crate::ExtractedDoc {
        paragraphs,
        tables,
        sheets: Vec::new(),
    })
}

fn parse_paragraph(node: roxmltree::Node) -> Paragraph {
    let mut text = String::new();
    for t in node.descendants().filter(|n| n.has_tag_name("t")) {
        if let Some(s) = t.text() {
            text.push_str(s);
        }
    }
    // 首个 run 的颜色（原 `getRuns().get(0).getColor()`）。
    // 原版判定是精确的 `"FF0000".equalsIgnoreCase`（excel/ui/j.java），
    // C00000 等深红不算红字，不能用宽泛的 R>0 规则。
    let red = node
        .descendants()
        .find(|n| n.has_tag_name("r"))
        .and_then(|r| r.children().find(|n| n.has_tag_name("rPr")))
        .and_then(|rpr| rpr.children().find(|n| n.has_tag_name("color")))
        .and_then(|c| w_attr(c, "val"))
        .map(|c| c.trim().eq_ignore_ascii_case("FF0000"))
        .unwrap_or(false);
    Paragraph { text, red }
}

fn parse_table(node: roxmltree::Node) -> DocTable {
    let mut rows = Vec::new();
    for tr in node.children().filter(|n| n.has_tag_name("tr")) {
        let mut cells = Vec::new();
        for tc in tr.children().filter(|n| n.has_tag_name("tc")) {
            let mut cell = TableCell {
                grid_span: 1,
                ..Default::default()
            };
            if let Some(tcpr) = tc.children().find(|n| n.has_tag_name("tcPr")) {
                if let Some(gs) = tcpr.children().find(|n| n.has_tag_name("gridSpan")) {
                    cell.grid_span = w_attr(gs, "val").and_then(|v| v.parse().ok()).unwrap_or(1);
                }
                if let Some(vm) = tcpr.children().find(|n| n.has_tag_name("vMerge")) {
                    cell.v_merge = match w_attr(vm, "val") {
                        Some("restart") => VMerge::Restart,
                        _ => VMerge::Continue,
                    };
                }
            }
            for p in tc.children().filter(|n| n.has_tag_name("p")) {
                cell.paragraphs.push(parse_paragraph(p));
            }
            cells.push(cell);
        }
        rows.push(cells);
    }
    DocTable { rows }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body>
<w:p><w:r><w:rPr><w:color w:val="FF0000"/></w:rPr><w:t>红字段落</w:t></w:r></w:p>
<w:p><w:r><w:t>普通段落</w:t></w:r></w:p>
<w:tbl>
<w:tr>
<w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:rPr><w:color w:val="FF0000"/></w:rPr><w:t>甲</w:t></w:r></w:p></w:tc>
<w:tc><w:p><w:r><w:t>非红</w:t></w:r></w:p></w:tc>
</w:tr>
<w:tr>
<w:tc><w:p><w:r><w:rPr><w:color w:val="000000"/></w:rPr><w:t>乙</w:t></w:r></w:p></w:tc>
<w:tc><w:p><w:r><w:rPr><w:color w:val="FF0000"/></w:rPr><w:t>丙</w:t></w:r></w:p></w:tc>
<w:tc><w:p><w:r><w:rPr><w:color w:val="FF0000"/></w:rPr><w:t>丁</w:t></w:r></w:p></w:tc>
</w:tr>
</w:tbl>
</w:body>
</w:document>"#;

    fn make_docx() -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();
            w.start_file("word/document.xml", opts).unwrap();
            std::io::Write::write_all(&mut w, DOC_XML.as_bytes()).unwrap();
            w.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn extracts_paragraphs_with_red_flag() {
        let doc = extract_docx(&make_docx()).unwrap();
        assert_eq!(doc.paragraphs.len(), 2);
        assert!(doc.paragraphs[0].red);
        assert!(!doc.paragraphs[1].red);
        assert_eq!(doc.red_paragraphs(), vec!["红字段落"]);
    }

    #[test]
    fn dark_red_is_not_imported_as_red() {
        // 原版只认精确 FF0000：C00000（深红）/ FF0001 都不算红字
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
<w:body>
<w:p><w:r><w:rPr><w:color w:val="C00000"/></w:rPr><w:t>深红</w:t></w:r></w:p>
<w:p><w:r><w:rPr><w:color w:val="ff0000"/></w:rPr><w:t>小写红</w:t></w:r></w:p>
</w:body>
</w:document>"#;
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();
            w.start_file("word/document.xml", opts).unwrap();
            std::io::Write::write_all(&mut w, xml.as_bytes()).unwrap();
            w.finish().unwrap();
        }
        let doc = extract_docx(&buf.into_inner()).unwrap();
        assert!(!doc.paragraphs[0].red, "C00000 不应判为红字");
        assert!(doc.paragraphs[1].red, "小写 ff0000 应判为红字");
    }

    #[test]
    fn red_table_grid_expands_gridspan() {
        let doc = extract_docx(&make_docx()).unwrap();
        let grid = doc.first_table_grid(true).unwrap();
        assert_eq!(grid[0], vec!["甲", "", ""]);
        assert_eq!(grid[1], vec!["", "丙", "丁"]);
        let full = doc.first_table_grid(false).unwrap();
        assert_eq!(full[0], vec!["甲", "", "非红"]);
    }
}
