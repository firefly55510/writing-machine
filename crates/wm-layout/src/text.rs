//! 文字排版引擎：把字符串按页面模板排成笔画（单位 mm）。
//!
//! 逐项对照原 `g_pkg/a.java`（静态文本排版）与 `word/entites/b.java`、`c.java`（字形实体与行对齐）：
//!
//! | 原实现 | 本引擎 |
//! | --- | --- |
//! | `rowHeight = (页高px - top - bottom) / lineNum` | `row_height = 内容区高 / rows`，`rows = floor(内容区高 / (10mm × line_height))`（至少 1 行） |
//! | `scale = rowHeight / font.d * fontSize%` | `scale = row_height / font.font_size * font_size%` |
//! | 字形变换 `c(max(0,-minX), baseline + ...)` | 笔位 `x = 内容区左 + 对齐偏移 + 行内偏移 + left_bearing` |
//! | `advance = bbox宽 + max(0, minX) + 标点加宽` | `advance = bbox宽 + max(0, 本地minX)`，另加 `letter_spacing` |
//! | 基线 `行顶 + rowHeight/4*3*baseLine`（baseLine=1） | `baseline = top + row*row_height + row_height*0.75` |
//! | 换行：`x + advance > right` 且非「行尾禁则」标点（或前一字为禁则标点） | 同左 |
//! | 空格/制表/缺字：`rowHeight * fontSize% * 0.3` | 同左 |
//! | 行对齐 `Left/Center/Right/Disperse` | `Left/Center/Right`（`Align` 枚举） |
//!
//! 差异：原实现以像素（`mm2px`）运算后在导出时换回 mm；本引擎直接用 mm，数值等价。
//! 原实现一个页面排满后停止（返回已消费的字符下标，由上层续排）；本引擎自动分页为多个 [`Page`]。

use wm_core::Error;
use wm_core::{Align, Artwork, Page, PageTemplate, Point, Result, Size, Stroke, TextParams};
use wm_font::metrics::place_glyph;
use wm_font::Gfont;

/// 行尾禁则标点：这些字符不允许出现在行首（原 `g_pkg.a.a(char, ",，;；…：:\n")`）。
pub const TAIL_FORBIDDEN: &str = ",，;；.。!！?？>》}}]】)）、……”°%：:\n";

/// 行高倍率 `1.0` 对应的名义行高（mm）。
pub const NOMINAL_ROW_MM: f64 = 10.0;

/// 基线与行顶的比例（原 `rowHeight / 4 * 3 * baseLine`，`baseLine = 1.0`）。
pub const BASELINE_RATIO: f64 = 0.75;

/// 空格、制表符与缺字的前进宽度（相对行高 × 字号百分比）。
pub const SPACE_RATIO: f64 = 0.3;

/// 由模板与参数计算每页行数（至少 1 行）。
pub fn rows_for_page(template: &PageTemplate, params: &TextParams) -> usize {
    let content_h = template.content_size().height;
    if content_h <= 0.0 {
        return 1;
    }
    let line_height = f64::from(params.line_height).max(0.05);
    let nominal = NOMINAL_ROW_MM * line_height;
    // 加一个极小相对容差，避免 f32→f64 的表示误差（如 0.4f32）把整行数算少一行
    let ratio = content_h / nominal;
    ((ratio + 1e-6).floor() as usize).max(1)
}

/// 判断字符是否属于行尾禁则标点。
pub fn is_tail_forbidden(c: char) -> bool {
    TAIL_FORBIDDEN.contains(c)
}

#[derive(Debug, Clone)]
struct Item {
    font_index: usize,
    glyph_index: usize,
    /// 行内起始偏移（mm，不含对齐偏移）。
    x: f64,
    /// 左伸补偿（mm）：扫描阶段已算好，排版时直接复用，避免重复 place_glyph。
    left_bearing: f64,
}

#[derive(Debug, Clone, Default)]
struct Line {
    /// 页内行号（0 起）。
    row: usize,
    items: Vec<Item>,
    /// 行宽（含字间距与末字后的字间距，与原 `c.e()` 一致）。
    width: f64,
}

struct FontRef<'a> {
    font: &'a Gfont,
    scale: f64,
    usable: bool,
}

/// 用给定的字体（按优先级排列）排版一段文字。
///
/// - `fonts` 中第一个含某字符的字库负责该字符；若都不含，则按缺字处理（只前进、不落笔）。
/// - 自动分页：每页 `rows_for_page` 行。
pub fn layout_text_with(text: &str, params: &TextParams, fonts: &[&Gfont]) -> Result<Artwork> {
    let template = &params.page;
    let content = template.content_size();
    if content.width <= 0.0 || content.height <= 0.0 {
        return Err(Error::InvalidData(format!(
            "页面内容区尺寸无效: {:.2}×{:.2}mm",
            content.width, content.height
        )));
    }
    if fonts.is_empty() {
        return Err(Error::InvalidData("未提供字库".into()));
    }
    let size_pct = f64::from(params.font_size) / 100.0;
    if size_pct <= 0.0 {
        return Err(Error::InvalidData("字号必须大于 0".into()));
    }
    let rows = rows_for_page(template, params);
    let row_height = content.height / rows as f64;
    let spacing = f64::from(params.letter_spacing);

    let font_refs: Vec<FontRef<'_>> = fonts
        .iter()
        .map(|font| {
            let fs = font.font_size;
            let usable = fs > 0;
            let scale = if usable {
                row_height / f64::from(fs) * size_pct
            } else {
                0.0
            };
            FontRef {
                font,
                scale,
                usable,
            }
        })
        .collect();

    let space_advance = row_height * size_pct * SPACE_RATIO;
    let content_width = content.width;

    let mut pages: Vec<Page> = Vec::new();
    let mut page_lines: Vec<Line> = Vec::new();
    let mut current = Line {
        row: 0,
        items: Vec::new(),
        width: 0.0,
    };
    let chars = text.chars();
    let mut prev_char: Option<char> = None;

    // 行游标：当前行内已占用的前进量（含缩进）。
    let first_indent = f64::from(params.first_line_indent).max(0.0);
    let hang_indent = f64::from(params.hanging_indent).max(0.0);
    let indent_for = |row: usize| -> f64 {
        if row == 0 {
            first_indent
        } else {
            hang_indent
        }
    };
    let mut x = indent_for(0);

    for ch in chars {
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            // 显式换行：结束当前行
            let finished = std::mem::take(&mut current);
            page_lines.push(finished);
            prev_char = Some(ch);
            // 检查是否需要翻页：新行行号 = 已收集行数（含空行）
            let next_row = page_lines.len();
            if next_row >= rows {
                pages.push(build_page(
                    template,
                    params,
                    content_width,
                    row_height,
                    &font_refs,
                    &page_lines,
                ));
                page_lines.clear();
            }
            current.row = page_lines.len();
            x = indent_for(current.row);
            continue;
        }

        // 计算本字符的前进量与所属字形
        let is_space = ch == ' ' || ch == '\t' || ch.is_whitespace();
        let mut found: Option<(usize, usize, f64, f64)> = None; // (font_idx, glyph_idx, advance, left_bearing)
        if !is_space {
            for (fi, fr) in font_refs.iter().enumerate() {
                if !fr.usable {
                    continue;
                }
                // 索引查找 O(log n)，避免对数千字形逐字线性扫描
                if let Some(gi) = fr.font.glyph_index(ch) {
                    let glyph = &fr.font.glyphs[gi];
                    // 仅含 moveTo 的占位字形（无轮廓）按缺字处理
                    let m = place_glyph(glyph, Point::ZERO, fr.scale);
                    if m.outlines_are_empty() {
                        continue;
                    }
                    found = Some((fi, gi, m.advance, m.left_bearing));
                    break;
                }
            }
        }
        let advance = match &found {
            Some((_, _, adv, _)) => *adv,
            None => space_advance,
        };
        let cell = advance + spacing;

        // 换行判断：超出行宽且当前/前一个字不是行尾禁则标点
        let prev_is_tail = prev_char.is_some_and(is_tail_forbidden);
        let wrap_forbidden = is_tail_forbidden(ch) || prev_is_tail;
        if !wrap_forbidden && x + cell > content_width && !current.items.is_empty() {
            let finished = std::mem::take(&mut current);
            page_lines.push(finished);
            if page_lines.len() >= rows {
                pages.push(build_page(
                    template,
                    params,
                    content_width,
                    row_height,
                    &font_refs,
                    &page_lines,
                ));
                page_lines.clear();
            }
            current.row = page_lines.len();
            x = indent_for(current.row);
        }

        if let Some((fi, gi, _, lb)) = &found {
            current.items.push(Item {
                font_index: *fi,
                glyph_index: *gi,
                x,
                left_bearing: *lb,
            });
        }
        x += cell;
        current.width = x;
        prev_char = Some(ch);
    }

    // 收尾：最后一行与最后一页（即使为空也输出一页，便于预览）
    if !current.items.is_empty() {
        page_lines.push(current);
    }
    if !page_lines.is_empty() || pages.is_empty() {
        pages.push(build_page(
            template,
            params,
            content_width,
            row_height,
            &font_refs,
            &page_lines,
        ));
    }

    Ok(Artwork { pages })
}

trait PlacedExt {
    fn outlines_are_empty(&self) -> bool;
}
impl PlacedExt for wm_font::metrics::PlacedGlyph {
    fn outlines_are_empty(&self) -> bool {
        self.outlines.is_empty()
    }
}

fn build_page(
    template: &PageTemplate,
    params: &TextParams,
    content_width: f64,
    row_height: f64,
    fonts: &[FontRef<'_>],
    lines: &[Line],
) -> Page {
    let mut strokes: Vec<Stroke> = Vec::new();
    for line in lines {
        if line.items.is_empty() {
            continue;
        }
        let offset = match params.align {
            Align::Left | Align::Disperse => 0.0,
            Align::Center => (content_width - line.width) / 2.0,
            Align::Right => content_width - line.width,
        };
        // 分散对齐：把剩余宽度均分到字间（原 `word/entites/c.java` Disperse 分支）。
        let disperse_gap = if params.align == Align::Disperse && line.items.len() > 1 {
            ((content_width - line.width) / (line.items.len() - 1) as f64).max(0.0)
        } else {
            0.0
        };
        let baseline = template.top + line.row as f64 * row_height + row_height * BASELINE_RATIO;
        for (i, item) in line.items.iter().enumerate() {
            let fr = &fonts[item.font_index];
            let glyph = &fr.font.glyphs[item.glyph_index];
            let pen_x =
                template.left + offset + item.x + item.left_bearing + i as f64 * disperse_gap;
            let placed = place_glyph(glyph, Point::new(pen_x, baseline), fr.scale);
            for outline in placed.outlines {
                if outline.points.len() >= 2 {
                    strokes.push(Stroke::new(outline.points, outline.closed));
                }
            }
        }
    }
    Page {
        label: None,
        size: Size::new(template.width, template.height),
        strokes,
    }
}

/// 用单一字库排版（`Text` 标签页路径）。
pub fn layout_text(text: &str, params: &TextParams, font: &Gfont) -> Result<Artwork> {
    layout_text_with(text, params, &[font])
}

#[cfg(test)]
mod tests {
    use super::*;
    use wm_core::Polyline;
    use wm_font::Glyph;

    /// 造一个字库：每个字形是 `w×h` 方块，`min.x = -1`（左伸），字体基准高 `font_size = 100`。
    fn test_font() -> Gfont {
        let glyph = |c: char, w: f32, h: f32, x0: f32| -> Glyph {
            let f = [x0, -h, x0 + w, -h, x0 + w, 0.0, x0, 0.0, x0, -h];
            Glyph::from_raw(c, &f, &[0, 1, 1, 1, 1])
        };
        Gfont::from_glyphs(
            "test",
            "测试",
            100,
            vec![
                glyph('A', 10.0, 10.0, -1.0), // 本地 x∈[-1,9]，宽10，advance=10，left_bearing=1
                glyph('B', 10.0, 10.0, -1.0),
                glyph('C', 10.0, 10.0, 0.0), // 本地 x∈[0,10]，advance=10，left_bearing=0
            ],
        )
    }

    fn params(width: f64, height: f64) -> TextParams {
        TextParams {
            page: PageTemplate {
                width,
                height,
                left: 10.0,
                right: 10.0,
                top: 5.0,
                bottom: 5.0,
                rotation: 0.0,
            },
            font_size: 100.0,
            line_height: 1.0,
            letter_spacing: 0.0,
            first_line_indent: 0.0,
            hanging_indent: 0.0,
            align: Align::Left,
        }
    }

    fn bboxes(art: &Artwork) -> Vec<(f64, f64, f64, f64)> {
        art.pages[0]
            .strokes
            .iter()
            .map(|s| {
                let xs: Vec<f64> = s.points.iter().map(|p| p.x).collect();
                let ys: Vec<f64> = s.points.iter().map(|p| p.y).collect();
                (
                    xs.iter().cloned().fold(f64::INFINITY, f64::min),
                    ys.iter().cloned().fold(f64::INFINITY, f64::min),
                    xs.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
                    ys.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
                )
            })
            .collect()
    }

    #[test]
    fn single_char_metrics_follow_reference_formulas() {
        let font = test_font();
        // 内容区 100×100，行高倍率 1.0 → 10 行，行高 10mm；字号 100% → scale = 10/100 = 0.1
        let art = layout_text("A", &params(120.0, 110.0), &font).unwrap();
        assert_eq!(art.pages.len(), 1);
        assert_eq!(art.pages[0].strokes.len(), 1);
        let (min_x, min_y, max_x, max_y) = bboxes(&art)[0];
        // 左伸补偿：笔位 = left(10) + 0 + 0 + left_bearing(1*0.1=0.1) = 10.1；字形本地 -1..9 → 10.0..11.0
        assert!((min_x - 10.0).abs() < 1e-9, "min_x={min_x}");
        assert!((max_x - 11.0).abs() < 1e-9, "max_x={max_x}");
        // 基线 = top(5) + 0 + 7.5 = 12.5；字形本地 y∈[-10,0]*0.1 → 高 1mm
        assert!((min_y - 11.5).abs() < 1e-9, "min_y={min_y}");
        assert!((max_y - 12.5).abs() < 1e-9, "max_y={max_y}");
    }

    #[test]
    fn second_char_advances_by_advance_plus_spacing() {
        let font = test_font();
        let mut p = params(120.0, 110.0);
        p.letter_spacing = 2.0;
        let art = layout_text("AC", &p, &font).unwrap();
        let b = bboxes(&art);
        assert_eq!(b.len(), 2);
        // A: x ∈ [10, 11]；前进量 = advance 1.0 + spacing 2.0 = 3 → C（left_bearing=0）: x ∈ [13, 14]
        assert!((b[0].0 - 10.0).abs() < 1e-9);
        assert!((b[1].0 - 13.0).abs() < 1e-9, "C min_x={}", b[1].0);
        assert!((b[1].2 - 14.0).abs() < 1e-9);
    }

    #[test]
    fn alignment_offsets_center_and_right() {
        let font = test_font();
        // 内容区宽 100；"AC" 行宽 = 1.0+1.0 = 2.0（末字后的字间距为 0）
        let mut p = params(120.0, 110.0);
        p.align = Align::Center;
        let center = bboxes(&layout_text("AC", &p, &font).unwrap());
        // offset = (100-2)/2 = 49 → A 起点应在 10 + 49 = 59
        assert!(
            (center[0].0 - 59.0).abs() < 1e-9,
            "center min_x={}",
            center[0].0
        );

        p.align = Align::Right;
        let right = bboxes(&layout_text("AC", &p, &font).unwrap());
        // offset = 100-2 = 98 → A 起点 108，C 起点 109，结束 110（= 左 10 + 内容宽 100）
        assert!(
            (right[0].0 - 108.0).abs() < 1e-9,
            "right min_x={}",
            right[0].0
        );
        assert!(
            (right[1].2 - 110.0).abs() < 1e-9,
            "right max_x={}",
            right[1].2
        );
    }

    #[test]
    fn explicit_newline_moves_to_next_row_baseline() {
        let font = test_font();
        let art = layout_text("A\nB", &params(120.0, 110.0), &font).unwrap();
        let b = bboxes(&art);
        assert_eq!(b.len(), 2);
        // 两行都在左边界
        assert!((b[0].0 - 10.0).abs() < 1e-9);
        assert!((b[1].0 - 10.0).abs() < 1e-9);
        // 第二行基线 = 5 + 10 + 7.5 = 22.5，字形纵向 [21.5, 22.5]
        assert!((b[1].3 - 22.5).abs() < 1e-9, "baseline2={}", b[1].3);
        assert!((b[1].1 - 21.5).abs() < 1e-9);
    }

    #[test]
    fn wraps_when_exceeding_content_width() {
        let font = test_font();
        // 内容区宽 15mm；每字前进 1mm（字号 100%，行高 10mm → scale 0.1）→ 15 字一行
        let text: String = "A".repeat(16);
        let art = layout_text(&text, &params(35.0, 110.0), &font).unwrap();
        let b = bboxes(&art);
        assert_eq!(b.len(), 16);
        // 前 15 个在第一行（基线 12.5），第 16 个换行（基线 22.5）
        assert!((b[14].3 - 12.5).abs() < 1e-9);
        assert!((b[15].1 - 21.5).abs() < 1e-9, "16th min_y={}", b[15].1);
        assert!((b[15].0 - 10.0).abs() < 1e-9);
    }

    #[test]
    fn tail_forbidden_punctuation_stays_on_current_line() {
        let font = test_font();
        // 内容区宽 15mm，每字 1mm。"AAAAAAAAAAAAAAAA←14 字满行" 后接 15 个 A 再跟 '，' 不允许落行首……
        // 简化验证：15 个 A 占满第 1 行（x=15），再来一个 ASCII ','（缺字，按空格前进 3mm）：
        // 因为 ',' 是行尾禁则标点 → 不换行，留在第一行。
        let text = format!("{}{},", "A".repeat(15), "A");
        let art = layout_text(&text, &params(35.0, 110.0), &font).unwrap();
        let b = bboxes(&art);
        // 16 个 A：第 16 个换到第二行；随后 ',' 缺字不落笔 → 仍只有 16 笔
        assert_eq!(b.len(), 16);
        assert!((b[15].1 - 21.5).abs() < 1e-9);

        // 单独的 ',' 紧随满行的 15 个 A：不换行（第一行 15 笔都在同一基线）
        let text2 = format!("{},", "A".repeat(15));
        let art2 = layout_text(&text2, &params(35.0, 110.0), &font).unwrap();
        let b2 = bboxes(&art2);
        assert_eq!(b2.len(), 15);
        assert!(b2.iter().all(|r| (r.3 - 12.5).abs() < 1e-9));
    }

    #[test]
    fn paginates_after_rows_exhausted() {
        let font = test_font();
        // 内容区高 20mm，行高倍率 0.4 → nominal 4mm → rows = 5，row_height = 4mm；字号 100% → scale 0.04
        // 每字前进 0.4mm，内容区宽 10mm → 每行 25 字。
        let mut p = params(30.0, 30.0); // top/bottom 5 → content_h = 20
        p.line_height = 0.4;
        p.page.left = 10.0;
        p.page.right = 10.0;
        let text = format!("{}{}\n{}", "A\n".repeat(4), "A", "B"); // 5 行 A，再一行 B → 6 行 → 2 页
        let art = layout_text(&text, &p, &font).unwrap();
        assert_eq!(art.pages.len(), 2);
        assert_eq!(art.pages[0].strokes.len(), 5);
        assert_eq!(art.pages[1].strokes.len(), 1);
        // 第二页首行基线复位：top 5 + 3.0 = 8.0 → min_y = 7.6
        let (_, min_y, _, max_y) = bboxes(&art)[0];
        assert!((max_y - 8.0).abs() < 1e-9);
        assert!((min_y - 7.6).abs() < 1e-9);
        let second = &art.pages[1];
        let max_y2 = second.strokes[0]
            .points
            .iter()
            .map(|q| q.y)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!((max_y2 - 8.0).abs() < 1e-9, "second page baseline={max_y2}");
    }

    #[test]
    fn missing_glyph_and_space_only_advance() {
        let font = test_font();
        // "A ZA"：空格与缺字 Z 各前进 0.3*10 = 3mm
        let art = layout_text("A ZA", &params(120.0, 110.0), &font).unwrap();
        let b = bboxes(&art);
        // 空格与缺字 Z 都不落笔：只应有 2 个笔画
        assert_eq!(b.len(), 2);
        assert!((b[0].0 - 10.0).abs() < 1e-9); // A: 10..11，然后空格 +3 → 14
        assert!((b[1].0 - 17.0).abs() < 1e-9, "Z后A min_x={}", b[1].0); // 缺字 Z +3 → 17
    }

    #[test]
    fn empty_page_is_still_returned_for_blank_text() {
        let font = test_font();
        let art = layout_text("", &params(120.0, 110.0), &font).unwrap();
        assert_eq!(art.pages.len(), 1);
        assert!(art.pages[0].strokes.is_empty());
        assert_eq!(art.pages[0].size, Size::new(120.0, 110.0));
    }

    #[test]
    fn falls_back_across_multiple_fonts() {
        let f1 = test_font();
        let mut f2_glyphs = test_font().glyphs;
        f2_glyphs.push(Glyph::from_raw(
            'D',
            &[0.0f32, -10.0, 10.0, -10.0, 10.0, 0.0, 0.0, 0.0],
            &[0, 1, 1, 1, 1],
        ));
        let f2 = Gfont::from_glyphs("test", "测试", 100, f2_glyphs);
        let art = layout_text_with("AD", &params(120.0, 110.0), &[&f1, &f2]).unwrap();
        let b = bboxes(&art);
        assert_eq!(b.len(), 2);
        // A 用 f1（10..11），D 用 f2（x0=0 → 本地 0..10，scale 0.1 → 起点 11*? ）：
        // A 前进 1mm → D 笔位 11.0（left_bearing 0）→ x∈[11,12]
        assert!((b[1].0 - 11.0).abs() < 1e-9, "D min_x={}", b[1].0);
    }

    #[test]
    fn rows_for_page_respects_line_height() {
        let mut p = params(120.0, 296.0); // 296 - 25.4×2 = 245.2mm
        p.page.top = 25.4;
        p.page.bottom = 25.4;
        let content_h = p.page.content_size().height;
        assert!((content_h - 245.2).abs() < 1e-9);
        assert_eq!(rows_for_page(&p.page, &p), 24); // floor(245.2/10) = 24
        p.line_height = 2.0;
        assert_eq!(rows_for_page(&p.page, &p), 12); // floor(245.2/20) = 12
    }

    #[test]
    fn rejects_invalid_page_or_empty_fonts() {
        let font = test_font();
        let mut p = params(20.0, 110.0); // 内容宽 = 0
        p.page.left = 10.0;
        p.page.right = 10.0;
        assert!(layout_text("A", &p, &font).is_err());
        assert!(layout_text_with("A", &params(120.0, 110.0), &[]).is_err());
    }

    #[test]
    fn stroke_closed_flag_preserved() {
        let font = test_font();
        let art = layout_text("A", &params(120.0, 110.0), &font).unwrap();
        let s = &art.pages[0].strokes[0];
        assert!(s.closed);
        let _ = Polyline {
            points: vec![],
            closed: true,
        };
    }
}
