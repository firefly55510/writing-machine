//! 夹具回归测试：`tests/fixtures/sample.docx`、`sample.xlsx`（红字规则 / 表格展开）。

use std::path::PathBuf;

use wm_doc::extract_bytes;

fn fixture_bytes(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("读取夹具 {} 失败: {e}", path.display()))
}

#[test]
fn docx_fixture_extracts_red_paragraphs_and_table() {
    let doc =
        extract_bytes("sample.docx", &fixture_bytes("sample.docx")).expect("解析 sample.docx");
    assert_eq!(doc.paragraphs.len(), 5, "段落数");
    assert_eq!(
        doc.red_paragraphs(),
        vec!["静夜思", "床前明月光", "疑是地上霜"],
        "仅 FF0000 红字段落被导入"
    );
    let plain = doc.plain_paragraphs();
    assert!(plain.contains(&"（黑色正文，不参与导入）".to_string()));
    assert!(plain.contains(&"深红不算红字".to_string()));

    let red_grid = doc.first_table_grid(true).expect("文档应含表格");
    assert_eq!(red_grid.len(), 2, "两行");
    assert_eq!(
        red_grid[0],
        vec!["春眠不觉晓", "", "处处闻啼鸟"],
        "gridSpan=2 展开"
    );
    assert_eq!(
        red_grid[1],
        vec!["", "夜来风雨声", ""],
        "vMerge 延续格为空，黑字排除"
    );
    let full_grid = doc.first_table_grid(false).expect("完整表格");
    assert_eq!(full_grid[1], vec!["", "夜来风雨声", "花落知多少"]);
}

#[test]
fn xlsx_fixture_extracts_red_cells() {
    let doc =
        extract_bytes("sample.xlsx", &fixture_bytes("sample.xlsx")).expect("解析 sample.xlsx");
    assert_eq!(doc.sheets.len(), 1);
    assert_eq!(doc.sheets[0].name, "抄写清单");

    let red = doc.first_sheet_grid(true).expect("工作表网格");
    assert_eq!(red.len(), 3, "三行");
    assert_eq!(red[0], vec!["静夜思", ""], "同行黑字列保留为空");
    assert_eq!(red[1], vec!["12.5"], "红字数值按格式归一化");
    assert_eq!(red[2].last().map(String::as_str), Some("床前明月光"));
    assert!(!red[2].contains(&"注释".to_string()), "黑字单元格不导入");

    let full = doc.first_sheet_grid(false).expect("完整工作表");
    assert_eq!(full[0], vec!["静夜思", "注释"]);
    assert_eq!(full[2], vec!["注释", "床前明月光"]);
}
