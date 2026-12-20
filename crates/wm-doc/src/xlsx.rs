//! XLSX 抽取：解析工作表单元格与红字规则（替代 POI `XSSFWorkbook`）。
//!
//! 仅「字体纯红」单元格被红字导入保留；数值按数字格式归一化（日期/百分比/去尾零）。

use wm_core::{Error, Result};

use crate::{is_pure_red, read_zip_entry};

const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// Excel 行列上限（防御恶意/损坏文件的超大行号导致 OOM）。
const MAX_ROWS: usize = 1_048_576;
const MAX_COLS: usize = 16_384;

/// 一个单元格。
#[derive(Debug, Clone, Default)]
pub struct Cell {
    pub text: String,
    pub red: bool,
}

/// 一个工作表。
#[derive(Debug, Clone, Default)]
pub struct Sheet {
    pub name: String,
    /// 稠密网格（行 × 列）。
    pub cells: Vec<Vec<Cell>>,
    /// 合并区域 (r0, c0, r1, c1)，0 起。
    pub merges: Vec<(usize, usize, usize, usize)>,
    /// 行高（磅）。
    pub row_heights: Vec<f64>,
    /// 列宽（字符单位）。
    pub col_widths: Vec<f64>,
}

impl Sheet {
    /// 文本网格（`red_only` 时非红单元格置空），裁剪尾部空行空列。
    pub fn to_text_grid(&self, red_only: bool) -> Vec<Vec<String>> {
        let mut grid: Vec<Vec<String>> = self
            .cells
            .iter()
            .map(|row| {
                row.iter()
                    .map(|c| {
                        if red_only && !c.red {
                            String::new()
                        } else {
                            c.text.clone()
                        }
                    })
                    .collect()
            })
            .collect();
        while grid.last().is_some_and(|r| r.iter().all(|s| s.is_empty())) {
            grid.pop();
        }
        let mut max_col = 0;
        for row in &grid {
            for (i, s) in row.iter().enumerate() {
                if !s.is_empty() {
                    max_col = max_col.max(i + 1);
                }
            }
        }
        for row in &mut grid {
            row.truncate(max_col);
        }
        grid
    }
}

/// 读取 `.xlsx`，抽取所有工作表。
pub fn extract_xlsx(bytes: &[u8]) -> Result<crate::ExtractedDoc> {
    let shared = read_shared_strings(bytes);
    let styles = read_styles(bytes);
    let workbook = read_zip_entry(bytes, "xl/workbook.xml")?;
    let wb_text = String::from_utf8_lossy(&workbook);
    let wb = roxmltree::Document::parse(&wb_text)
        .map_err(|e| Error::InvalidData(format!("解析 workbook.xml 失败: {e}")))?;
    let rels = read_rels(bytes);

    let mut sheets = Vec::new();
    for sheet in wb.descendants().filter(|n| n.has_tag_name("sheet")) {
        let name = sheet.attribute("name").unwrap_or("").to_string();
        let rid = sheet.attribute((R_NS, "id")).unwrap_or("");
        let target = rels.get(rid).cloned().unwrap_or_default();
        let path = resolve_sheet_path(&target);
        let Ok(xml) = read_zip_entry(bytes, &path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&xml);
        let Ok(doc) = roxmltree::Document::parse(&text) else {
            continue;
        };
        sheets.push(parse_sheet(&doc, name, &shared, &styles));
    }
    Ok(crate::ExtractedDoc {
        paragraphs: Vec::new(),
        tables: Vec::new(),
        sheets,
    })
}

fn resolve_sheet_path(target: &str) -> String {
    let t = target.trim_start_matches('/');
    if t.starts_with("xl/") {
        t.to_string()
    } else {
        format!("xl/{t}")
    }
}

fn read_rels(bytes: &[u8]) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    if let Ok(xml) = read_zip_entry(bytes, "xl/_rels/workbook.xml.rels") {
        let text = String::from_utf8_lossy(&xml);
        if let Ok(doc) = roxmltree::Document::parse(&text) {
            for rel in doc.descendants().filter(|n| n.has_tag_name("Relationship")) {
                if let (Some(id), Some(target)) = (rel.attribute("Id"), rel.attribute("Target")) {
                    map.insert(id.to_string(), target.to_string());
                }
            }
        }
    }
    map
}

fn read_shared_strings(bytes: &[u8]) -> Vec<String> {
    let Ok(xml) = read_zip_entry(bytes, "xl/sharedStrings.xml") else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&xml);
    let Ok(doc) = roxmltree::Document::parse(&text) else {
        return Vec::new();
    };
    doc.descendants()
        .filter(|n| n.has_tag_name("si"))
        .map(|si| {
            si.descendants()
                .filter(|n| n.has_tag_name("t"))
                .filter_map(|t| t.text())
                .collect::<String>()
        })
        .collect()
}

#[derive(Default)]
struct Styles {
    /// 每个 font 的颜色 rgb（可能为空）。
    font_colors: Vec<Option<String>>,
    /// cellXfs：(font_id, num_fmt_id)。
    xfs: Vec<(usize, u32)>,
    /// 自定义数字格式。
    num_fmts: std::collections::HashMap<u32, String>,
}

fn read_styles(bytes: &[u8]) -> Styles {
    let Ok(xml) = read_zip_entry(bytes, "xl/styles.xml") else {
        return Styles::default();
    };
    let text = String::from_utf8_lossy(&xml);
    let Ok(doc) = roxmltree::Document::parse(&text) else {
        return Styles::default();
    };
    let mut s = Styles::default();
    if let Some(fonts) = doc.descendants().find(|n| n.has_tag_name("fonts")) {
        for font in fonts.children().filter(|n| n.has_tag_name("font")) {
            let color = font
                .children()
                .find(|n| n.has_tag_name("color"))
                .and_then(|c| c.attribute("rgb"))
                .map(|v| v.to_string());
            s.font_colors.push(color);
        }
    }
    if let Some(fmts) = doc.descendants().find(|n| n.has_tag_name("numFmts")) {
        for f in fmts.children().filter(|n| n.has_tag_name("numFmt")) {
            if let (Some(id), Some(code)) = (f.attribute("numFmtId"), f.attribute("formatCode")) {
                if let Ok(id) = id.parse() {
                    s.num_fmts.insert(id, code.to_string());
                }
            }
        }
    }
    if let Some(xfs) = doc.descendants().find(|n| n.has_tag_name("cellXfs")) {
        for xf in xfs.children().filter(|n| n.has_tag_name("xf")) {
            let font_id = xf
                .attribute("fontId")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let fmt_id = xf
                .attribute("numFmtId")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            s.xfs.push((font_id, fmt_id));
        }
    }
    s
}

fn parse_sheet(
    doc: &roxmltree::Document,
    name: String,
    shared: &[String],
    styles: &Styles,
) -> Sheet {
    let mut cells: Vec<Vec<Cell>> = Vec::new();
    let mut row_heights: Vec<f64> = Vec::new();
    let mut merges = Vec::new();
    let mut col_widths: Vec<f64> = Vec::new();

    if let Some(cols) = doc.descendants().find(|n| n.has_tag_name("cols")) {
        for col in cols.children().filter(|n| n.has_tag_name("col")) {
            let w = col
                .attribute("width")
                .and_then(|v| v.parse().ok())
                .unwrap_or(8.43);
            let min: usize = col
                .attribute("min")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1)
                .max(1);
            let max: usize = col
                .attribute("max")
                .and_then(|v| v.parse().ok())
                .unwrap_or(min);
            for _ in min..=max.min(min.saturating_add(256)).min(MAX_COLS) {
                col_widths.push(w);
            }
        }
    }

    for row in doc.descendants().filter(|n| n.has_tag_name("row")) {
        let r: usize = row
            .attribute("r")
            .and_then(|v| v.parse().ok())
            .unwrap_or(cells.len() + 1);
        // r=0 会导致 r-1 下溢；超大 r 会撑爆内存：非法行直接跳过
        if r == 0 || r > MAX_ROWS {
            continue;
        }
        let ht: f64 = row
            .attribute("ht")
            .and_then(|v| v.parse().ok())
            .unwrap_or(15.0);
        while cells.len() < r {
            cells.push(Vec::new());
            row_heights.push(15.0);
        }
        row_heights[r - 1] = ht;
        for c in row.children().filter(|n| n.has_tag_name("c")) {
            let ref_str = c.attribute("r").unwrap_or("");
            let col = col_index(ref_str);
            if col >= MAX_COLS {
                continue;
            }
            let t = c.attribute("t").unwrap_or("n");
            let style_idx: usize = c.attribute("s").and_then(|v| v.parse().ok()).unwrap_or(0);
            let (font_id, fmt_id) = styles.xfs.get(style_idx).copied().unwrap_or((0, 0));
            let red = styles
                .font_colors
                .get(font_id)
                .and_then(|c| c.as_deref())
                .map(is_pure_red)
                .unwrap_or(false);
            let v = c
                .children()
                .find(|n| n.has_tag_name("v"))
                .and_then(|n| n.text())
                .unwrap_or("");
            let text = match t {
                "s" => v
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| shared.get(i))
                    .cloned()
                    .unwrap_or_default(),
                "inlineStr" => c
                    .descendants()
                    .filter(|n| n.has_tag_name("t"))
                    .filter_map(|n| n.text())
                    .collect::<String>(),
                "b" => {
                    if v == "1" {
                        "TRUE".into()
                    } else {
                        "FALSE".into()
                    }
                }
                "str" | "e" => v.to_string(),
                _ => format_number(v, fmt_id, styles),
            };
            let row_vec = &mut cells[r - 1];
            while row_vec.len() <= col {
                row_vec.push(Cell::default());
            }
            row_vec[col] = Cell { text, red };
        }
    }

    for mc in doc.descendants().filter(|n| n.has_tag_name("mergeCell")) {
        if let Some(r) = mc.attribute("ref") {
            if let Some((a, b)) = r.split_once(':') {
                let (r0, c0) = parse_ref(a);
                let (r1, c1) = parse_ref(b);
                merges.push((r0, c0, r1, c1));
            }
        }
    }

    Sheet {
        name,
        cells,
        merges,
        row_heights,
        col_widths,
    }
}

/// "B3" → 列号 1（0 起）。饱和运算防御超长列名溢出。
fn col_index(cell_ref: &str) -> usize {
    let mut col = 0usize;
    for ch in cell_ref.chars() {
        if ch.is_ascii_alphabetic() {
            col = col
                .saturating_mul(26)
                .saturating_add(ch.to_ascii_uppercase() as usize - 'A' as usize + 1);
        } else {
            break;
        }
    }
    col.saturating_sub(1)
}

fn parse_ref(cell_ref: &str) -> (usize, usize) {
    let col = col_index(cell_ref);
    let row: usize = cell_ref
        .chars()
        .filter(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(1);
    (row.saturating_sub(1), col)
}

fn format_number(v: &str, fmt_id: u32, styles: &Styles) -> String {
    let Ok(num) = v.parse::<f64>() else {
        return v.to_string();
    };
    let custom = styles.num_fmts.get(&fmt_id).cloned().unwrap_or_default();
    let is_date = matches!(fmt_id, 14..=22 | 45..=47)
        || (custom.contains(['y', 'd']) && !custom.contains("General"));
    let is_percent = matches!(fmt_id, 9 | 10) || custom.contains('%');
    if is_date {
        return excel_serial_to_date(num, custom.contains('h') || custom.contains('H'));
    }
    if is_percent {
        return format!("{}%", trim_zeros(num * 100.0));
    }
    trim_zeros(num)
}

fn trim_zeros(num: f64) -> String {
    if num == num.trunc() && num.abs() < 1e15 {
        return format!("{}", num as i64);
    }
    let s = format!("{num:.10}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    s.to_string()
}

/// Excel 日期序列号 → `yyyy-MM-dd`（含 1900 闰年 bug 修正）。
fn excel_serial_to_date(serial: f64, with_time: bool) -> String {
    let days = serial.floor() as i64;
    let adj = if days < 60 { 1 } else { 0 };
    let (y, m, d) = civil_from_days(days - 25569 + adj);
    if with_time {
        let frac = serial - serial.floor();
        let secs = (frac * 86400.0).round() as i64;
        format!(
            "{y:04}-{m:02}-{d:02} {:02}:{:02}",
            secs / 3600,
            (secs % 3600) / 60
        )
    } else {
        format!("{y:04}-{m:02}-{d:02}")
    }
}

/// Howard Hinnant `civil_from_days`：自 1970-01-01 的天数 → (年, 月, 日)。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn col_index_parses() {
        assert_eq!(col_index("A1"), 0);
        assert_eq!(col_index("B3"), 1);
        assert_eq!(col_index("AA10"), 26);
        assert_eq!(parse_ref("C5"), (4, 2));
    }

    #[test]
    fn date_serial_conversion() {
        // 2020-01-01 = 43831
        assert_eq!(excel_serial_to_date(43831.0, false), "2020-01-01");
        assert_eq!(excel_serial_to_date(1.0, false), "1900-01-01");
        assert_eq!(excel_serial_to_date(59.0, false), "1900-02-28");
        assert_eq!(excel_serial_to_date(61.0, false), "1900-03-01");
    }

    #[test]
    fn number_trims_zeros() {
        assert_eq!(trim_zeros(12.0), "12");
        assert_eq!(trim_zeros(12.5), "12.5");
    }

    fn make_xlsx() -> Vec<u8> {
        let workbook = r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="表1" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
        let rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#;
        let styles = r#"<?xml version="1.0"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><fonts count="2"><font><color rgb="FF000000"/></font><font><color rgb="FFFF0000"/></font></fonts><cellXfs count="2"><xf fontId="0" numFmtId="0"/><xf fontId="1" numFmtId="0"/></cellXfs></styleSheet>"#;
        let shared = r#"<?xml version="1.0"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="2"><si><t>红字</t></si><si><t>黑字</t></si></sst>"#;
        let sheet = r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="s" s="1"><v>0</v></c><c r="B1" t="s" s="0"><v>1</v></c></row><row r="2"><c r="A2" s="1"><v>12.50</v></c></row></sheetData></worksheet>"#;
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();
            for (name, content) in [
                ("xl/workbook.xml", workbook),
                ("xl/_rels/workbook.xml.rels", rels),
                ("xl/styles.xml", styles),
                ("xl/sharedStrings.xml", shared),
                ("xl/worksheets/sheet1.xml", sheet),
            ] {
                w.start_file(name, opts).unwrap();
                std::io::Write::write_all(&mut w, content.as_bytes()).unwrap();
            }
            w.finish().unwrap();
        }
        buf.into_inner()
    }

    #[test]
    fn extracts_red_cells_only() {
        let doc = extract_xlsx(&make_xlsx()).unwrap();
        assert_eq!(doc.sheets.len(), 1);
        assert_eq!(doc.sheets[0].name, "表1");
        let red = doc.first_sheet_grid(true).unwrap();
        assert_eq!(red[0], vec!["红字"]);
        assert_eq!(red[1], vec!["12.5"]);
        let full = doc.first_sheet_grid(false).unwrap();
        assert_eq!(full[0], vec!["红字", "黑字"]);
    }

    #[test]
    fn invalid_row_and_col_refs_are_skipped() {
        // r=0（下溢）、r=99999999（OOM）、超宽列引用都必须被安全跳过
        let sheet = r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="0"><c r="A1"><v>1</v></c></row><row r="99999999"><c r="A99999999"><v>2</v></c></row><row r="1"><c r="A1"><v>3</v></c><c r="ZZZZZZZZZZ1"><v>4</v></c></row></sheetData></worksheet>"#;
        let workbook = r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="s" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
        let rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Target="worksheets/sheet1.xml"/></Relationships>"#;
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut buf);
            let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();
            for (name, content) in [
                ("xl/workbook.xml", workbook),
                ("xl/_rels/workbook.xml.rels", rels),
                ("xl/worksheets/sheet1.xml", sheet),
            ] {
                w.start_file(name, opts).unwrap();
                std::io::Write::write_all(&mut w, content.as_bytes()).unwrap();
            }
            w.finish().unwrap();
        }
        let doc = extract_xlsx(&buf.into_inner()).unwrap();
        let grid = doc.first_sheet_grid(false).unwrap();
        assert_eq!(grid, vec![vec!["3".to_string()]]);
    }
}
