//! `wm-doc`：DOCX / XLSX / 纯文本抽取（M5，替代原 `word/`、`excel/` 的 POI 读取）。
//!
//! 关键业务规则（对照 `excel/ui/j.java`）：
//! - **DOCX 表格**：仅导入「首 run 颜色为 `FF0000`」的段落文本（红字规则），支持 `gridSpan`/`vMerge`。
//! - **XLSX/XLS**：仅导入「字体为纯红（R>0,G=0,B=0）」的单元格；数值按格式串归一化。
//!
//! 同时提供全文抽取（不过滤颜色）供其它用途。
#![forbid(unsafe_code)]

pub mod docx;
pub mod xlsx;

use wm_core::{Error, Result};

pub use docx::{extract_docx, DocTable, Paragraph, TableCell, VMerge};
pub use xlsx::{extract_xlsx, Cell, Sheet};

/// 抽取后的统一文档模型。
#[derive(Debug, Clone, Default)]
pub struct ExtractedDoc {
    /// 段落（含红字标记）。
    pub paragraphs: Vec<Paragraph>,
    /// DOCX 表格。
    pub tables: Vec<DocTable>,
    /// XLSX 工作表。
    pub sheets: Vec<Sheet>,
}

impl ExtractedDoc {
    /// 纯文本段落（不过滤颜色）。
    pub fn plain_paragraphs(&self) -> Vec<String> {
        self.paragraphs.iter().map(|p| p.text.clone()).collect()
    }

    /// 红字段落文本（原 DOCX 导入规则）。
    pub fn red_paragraphs(&self) -> Vec<String> {
        self.paragraphs
            .iter()
            .filter(|p| p.red)
            .map(|p| p.text.clone())
            .collect()
    }

    /// 把第一个表格转为文本网格（`red_only` 时仅保留红字段落）。
    pub fn first_table_grid(&self, red_only: bool) -> Option<Vec<Vec<String>>> {
        self.tables.first().map(|t| t.to_text_grid(red_only))
    }

    /// 把第一个工作表转为文本网格（`red_only` 时仅保留红字单元格）。
    pub fn first_sheet_grid(&self, red_only: bool) -> Option<Vec<Vec<String>>> {
        self.sheets.first().map(|s| s.to_text_grid(red_only))
    }
}

/// 按扩展名抽取 DOCX / XLSX；其它按 UTF-8 文本逐行分段。
pub fn extract_bytes(name: &str, bytes: &[u8]) -> Result<ExtractedDoc> {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "docx" => extract_docx(bytes),
        "xlsx" | "xlsm" => extract_xlsx(bytes),
        "txt" | "md" | "" => {
            let text = String::from_utf8_lossy(bytes);
            Ok(ExtractedDoc {
                paragraphs: text
                    .lines()
                    .map(|l| Paragraph {
                        text: l.to_string(),
                        red: false,
                    })
                    .collect(),
                ..Default::default()
            })
        }
        other => Err(Error::UnsupportedFormat(format!(
            "文档抽取不支持的扩展名: {other}（支持 docx/xlsx/txt）"
        ))),
    }
}

/// 从 ZIP 容器中读取一个条目字节。
pub(crate) fn read_zip_entry(bytes: &[u8], name: &str) -> Result<Vec<u8>> {
    let cursor = std::io::Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(cursor)
        .map_err(|e| Error::InvalidData(format!("不是有效的 ZIP/Office 文件: {e}")))?;
    let mut file = archive
        .by_name(name)
        .map_err(|_| Error::InvalidData(format!("Office 文件缺少条目: {name}")))?;
    let mut buf = Vec::new();
    std::io::Read::read_to_end(&mut file, &mut buf)?;
    Ok(buf)
}

/// 判断颜色字符串是否为纯红（`FF0000` / `FFFF0000`，或 R>0,G=0,B=0）。
pub(crate) fn is_pure_red(rgb: &str) -> bool {
    let hex = rgb.trim().trim_start_matches('#');
    let hex = if hex.len() == 8 { &hex[2..] } else { hex };
    if hex.len() != 6 {
        return false;
    }
    let Ok(v) = u32::from_str_radix(hex, 16) else {
        return false;
    };
    let r = (v >> 16) & 0xFF;
    let g = (v >> 8) & 0xFF;
    let b = v & 0xFF;
    r > 0 && g == 0 && b == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn red_detection() {
        assert!(is_pure_red("FF0000"));
        assert!(is_pure_red("FFFF0000"));
        assert!(is_pure_red("#ff0000"));
        assert!(!is_pure_red("00FF00"));
        assert!(!is_pure_red("FF0001"));
        assert!(!is_pure_red("000000"));
    }

    #[test]
    fn plain_text_lines() {
        let doc = extract_bytes("a.txt", "第一行\n第二行".as_bytes()).unwrap();
        assert_eq!(doc.plain_paragraphs(), vec!["第一行", "第二行"]);
    }

    #[test]
    fn unsupported_extension() {
        assert!(extract_bytes("a.pdf", b"").is_err());
    }
}
