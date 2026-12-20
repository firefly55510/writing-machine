//! 表格排版（ExcelTab / DOCX/XLSX 表格 → 页面）。
//!
//! 单元格内复用文字排版引擎；按行高累计自动分页；可选绘制表格线。

use wm_core::{
    Artwork, Error, Page, PageTemplate, Point, Result, Size, Stroke, TableParams, TextParams,
};
use wm_font::Gfont;

use crate::text::layout_text;

/// 表格数据：文本网格 + 可选列宽/行高（mm）。
#[derive(Debug, Clone, Default)]
pub struct TableData {
    pub rows: Vec<Vec<String>>,
    pub col_widths: Option<Vec<f64>>,
    pub row_heights: Option<Vec<f64>>,
}

impl TableData {
    /// 从 TSV/CSV 文本解析（优先制表符，其次逗号）。
    pub fn from_delimited(text: &str) -> Self {
        let delim = if text.contains('\t') { '\t' } else { ',' };
        let rows = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.split(delim).map(|c| c.trim().to_string()).collect())
            .collect();
        Self {
            rows,
            col_widths: None,
            row_heights: None,
        }
    }

    pub fn cols(&self) -> usize {
        self.rows.iter().map(|r| r.len()).max().unwrap_or(0)
    }
}

/// 表格排版为多页 [`Artwork`]。
pub fn layout_table(data: &TableData, params: &TableParams, font: &Gfont) -> Result<Artwork> {
    let template = &params.page;
    let content = template.content_size();
    let cols = data.cols().max(1);
    if content.width <= 0.0 || content.height <= 0.0 {
        return Err(Error::InvalidData("页面内容区尺寸无效".into()));
    }
    if data.rows.is_empty() {
        return Ok(Artwork {
            pages: vec![Page {
                label: None,
                size: Size::new(template.width, template.height),
                strokes: Vec::new(),
            }],
        });
    }
    let gap = f64::from(params.cell_gap);
    let col_w: Vec<f64> = match &data.col_widths {
        Some(w) if w.len() >= cols => w[..cols].to_vec(),
        _ => vec![(content.width - (cols as f64 - 1.0) * gap) / cols as f64; cols],
    };
    let nominal_row = 10.0 * f64::from(params.line_height).max(0.1);
    let row_h: Vec<f64> = match &data.row_heights {
        Some(h) if h.len() >= data.rows.len() => h[..data.rows.len()].to_vec(),
        _ => vec![nominal_row; data.rows.len()],
    };

    let mut pages: Vec<Page> = Vec::new();
    let mut strokes: Vec<Stroke> = Vec::new();
    let mut y = template.top;
    let mut page_has_content = false;

    for (ri, row) in data.rows.iter().enumerate() {
        let h = row_h[ri];
        if page_has_content && y + h > template.top + content.height + 1e-6 {
            pages.push(Page {
                label: None,
                size: Size::new(template.width, template.height),
                strokes: std::mem::take(&mut strokes),
            });
            y = template.top;
        }
        let mut x = template.left;
        for (ci, &w) in col_w.iter().enumerate() {
            let text = row.get(ci).map(|s| s.as_str()).unwrap_or("");
            if !text.is_empty() {
                let sub = PageTemplate {
                    width: w,
                    height: h,
                    left: 0.5,
                    right: 0.5,
                    top: 0.0,
                    bottom: 0.0,
                    rotation: 0.0,
                };
                let tp = TextParams {
                    page: sub,
                    font_size: params.font_size,
                    line_height: params.line_height,
                    letter_spacing: 0.0,
                    align: params.align,
                    first_line_indent: 0.0,
                    hanging_indent: 0.0,
                };
                if let Ok(cell_art) = layout_text(text, &tp, font) {
                    if let Some(cell_page) = cell_art.pages.first() {
                        for s in &cell_page.strokes {
                            let pts = s
                                .points
                                .iter()
                                .map(|p| Point::new(p.x + x, p.y + y))
                                .collect();
                            strokes.push(Stroke::new(pts, s.closed));
                        }
                    }
                }
            }
            if params.draw_grid {
                strokes.push(rect(x, y, w, h));
            }
            x += w + gap;
        }
        y += h;
        page_has_content = true;
    }
    pages.push(Page {
        label: None,
        size: Size::new(template.width, template.height),
        strokes,
    });
    Ok(Artwork { pages })
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> Stroke {
    Stroke::new(
        vec![
            Point::new(x, y),
            Point::new(x + w, y),
            Point::new(x + w, y + h),
            Point::new(x, y + h),
        ],
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use wm_core::Align;
    use wm_font::Glyph;

    fn font() -> Gfont {
        let sq = |c: char| {
            Glyph::from_raw(
                c,
                &[0.0f32, -10.0, 10.0, -10.0, 10.0, 0.0, 0.0, 0.0, 0.0, -10.0],
                &[0, 1, 1, 1, 1],
            )
        };
        Gfont::from_glyphs(
            "demo",
            "演示",
            100,
            vec![sq('中'), sq('文'), sq('甲'), sq('乙')],
        )
    }

    fn params() -> TableParams {
        TableParams {
            page: PageTemplate {
                width: 100.0,
                height: 100.0,
                left: 0.0,
                right: 0.0,
                top: 0.0,
                bottom: 0.0,
                rotation: 0.0,
            },
            cell_gap: 0.0,
            draw_grid: true,
            background_alpha: 1.0,
            font_size: 90.0,
            line_height: 1.0,
            align: Align::Left,
        }
    }

    #[test]
    fn tsv_parse_and_layout_with_grid() {
        let data = TableData::from_delimited("中\t文\n甲\t乙");
        assert_eq!(data.cols(), 2);
        let art = layout_table(&data, &params(), &font()).unwrap();
        assert_eq!(art.pages.len(), 1);
        // 4 个字 + 4 条表格线
        assert_eq!(art.pages[0].strokes.len(), 8);
        assert!(art.pages[0].strokes.iter().any(|s| s.closed));
    }

    #[test]
    fn no_grid_only_text() {
        let mut p = params();
        p.draw_grid = false;
        let data = TableData::from_delimited("中\t文");
        let art = layout_table(&data, &p, &font()).unwrap();
        assert_eq!(art.pages[0].strokes.len(), 2);
    }

    #[test]
    fn rows_paginate_by_height() {
        let mut p = params();
        p.page.height = 25.0; // 仅容 2 行（10mm）
        let data = TableData::from_delimited("中\n文\n甲\n乙");
        let art = layout_table(&data, &p, &font()).unwrap();
        assert!(art.pages.len() >= 2);
    }
}
