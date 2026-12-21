//! 交互式矢量画布：直接用 `egui::Painter` 把当前页的 `Stroke` 折线画出来。
//!
//! 替代固定 640×840 位图纹理：任意缩放保持清晰，无需重渲染纹理；`wm-render` 只保留给
//! `export_png` 使用。支持滚轮以光标为中心缩放、中键/空格拖拽平移、适应页面、1:1 实际尺寸、
//! 页面边框/边距虚线/工作区域矩形（越界笔画标红）、空移虚线、方向箭头、网格、笔画拾取高亮，
//! 以及作业模拟回放叠层（已完成实线 / 当前笔尖 / 空移淡虚线 / 未绘制淡灰）。
//!
//! 大文档（笔画数 > 2 万）按视口 AABB 裁剪并限制单帧提交数量；点数过密的笔画在缩小时抽稀。

use eframe::egui::{
    self, Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke as EguiStroke, StrokeKind, Vec2,
};
use wm_app::{SimKind, Simulation};
use wm_core::{Artwork, CoordTransform, MachineLimits, MachineProfile, Point, Size};

const ZOOM_MIN: f32 = 0.1;
const ZOOM_MAX: f32 = 40.0;
/// 1:1 实际尺寸按 96 dpi：1 mm = 96/25.4 屏幕像素。
const ONE_TO_ONE_PX_PER_MM: f32 = 96.0 / 25.4;
/// 大文档（笔画数超过该值）启用单帧提交上限。
const LARGE_DOC_STROKES: usize = 20_000;
/// 单帧最多提交的笔画 shape 数（大文档防卡顿）。
const MAX_SHAPES_PER_FRAME: usize = 25_000;
/// 单帧最多绘制的方向箭头数。
const MAX_ARROWS_PER_FRAME: usize = 3_000;

const BG: Color32 = Color32::from_rgb(16, 18, 23);
const PAGE_FILL: Color32 = Color32::from_rgb(26, 29, 38);
const PAGE_BORDER: Color32 = Color32::from_rgb(74, 82, 106);
const GRID: Color32 = Color32::from_rgb(40, 46, 62);
const MARGIN_COLOR: Color32 = Color32::from_rgb(104, 114, 146);
const STROKE_COLOR: Color32 = Color32::from_rgb(205, 214, 240);
const SELECTED_COLOR: Color32 = Color32::from_rgb(255, 214, 102);
const HOVER_COLOR: Color32 = Color32::from_rgb(120, 230, 255);
const DANGER: Color32 = Color32::from_rgb(255, 110, 110);
const GREEN: Color32 = Color32::from_rgb(94, 211, 160);
const GREEN_BRIGHT: Color32 = Color32::from_rgb(150, 255, 195);
const RAPID: Color32 = Color32::from_rgb(120, 140, 200);
const RAPID_DONE: Color32 = Color32::from_rgb(160, 180, 240);
const FAINT_STROKE: Color32 = Color32::from_rgb(72, 78, 96);
const WARN: Color32 = Color32::from_rgb(240, 190, 90);
const MUTED: Color32 = Color32::from_rgb(150, 158, 178);
const PEN_COLOR: Color32 = Color32::from_rgb(255, 150, 80);

/// 画布渲染输入（每帧由 `WmApp` 组装）。
pub struct CanvasParams<'a> {
    pub artwork: &'a Artwork,
    pub artwork_gen: u64,
    pub page_index: usize,
    /// 页边距（mm）：左 / 右 / 上 / 下。
    pub margins: [f32; 4],
    pub profile: &'a MachineProfile,
    pub simulation: Option<&'a Simulation>,
    pub sim_cursor: f64,
    pub sim_mode: bool,
}

/// 画布交互输出。
#[derive(Debug, Clone, Copy, Default)]
pub struct CanvasOutput {
    /// 空格键轻按（未用于平移）：切换模拟播放/暂停。
    pub toggle_play: bool,
}

/// 画布状态（缩放/平移/拾取/显示开关与大文档缓存）。
pub struct CanvasState {
    /// 相对「适应页面」的缩放倍数（1.0 = 适合窗口）。
    pub zoom: f32,
    /// 页面中心相对视口中心的像素偏移。
    pub pan: Vec2,
    /// 下一帧重新「适应页面」。
    pub fit_pending: bool,
    /// 下一帧切到 1:1 实际尺寸。
    pub one_to_one_pending: bool,
    pub selected_stroke: Option<usize>,
    pub hover_stroke: Option<usize>,
    pub show_travel: bool,
    pub show_arrows: bool,
    pub show_grid: bool,
    pub show_limits: bool,
    /// 最近一帧的每毫米像素数（状态栏/提示用）。
    pub px_per_mm: f32,
    last_key: Option<(u64, usize)>,
    last_page_size: Option<(f32, f32)>,
    /// 当前页各笔画的页面坐标 AABB 缓存（随 artwork_gen/page 重建）。
    bbox_cache: Option<(u64, usize, Vec<Rect>)>,
    space_pan_gesture: bool,
}

impl Default for CanvasState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: Vec2::ZERO,
            fit_pending: true,
            one_to_one_pending: false,
            selected_stroke: None,
            hover_stroke: None,
            show_travel: false,
            show_arrows: false,
            show_grid: false,
            show_limits: true,
            px_per_mm: 1.0,
            last_key: None,
            last_page_size: None,
            bbox_cache: None,
            space_pan_gesture: false,
        }
    }
}

impl CanvasState {
    pub fn request_fit(&mut self) {
        self.fit_pending = true;
    }

    pub fn request_one_to_one(&mut self) {
        self.one_to_one_pending = true;
    }

    /// 绘制画布并处理缩放、平移、拾取与空格快捷键。
    pub fn show(&mut self, ui: &mut egui::Ui, p: &CanvasParams<'_>) -> CanvasOutput {
        let mut output = CanvasOutput::default();
        let avail = ui.available_size();
        let size_px = Vec2::new(avail.x.max(120.0), avail.y.max(160.0));
        let (rect, response) = ui.allocate_exact_size(size_px, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 6u8, BG);

        let Some(page) = p.artwork.pages.get(p.page_index) else {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "暂无预览：调整左侧参数后点击「应用并预览」",
                FontId::proportional(14.0),
                MUTED,
            );
            return output;
        };
        let size = page.size;
        let w = size.width as f32;
        let h = size.height as f32;
        let page_size_key = (w, h);

        // 切换作品/页码：清除拾取，页面尺寸变化时重新适应窗口
        let key = (p.artwork_gen, p.page_index);
        if self.last_key != Some(key) {
            let first = self.last_key.is_none();
            let size_changed = self.last_page_size != Some(page_size_key);
            self.last_key = Some(key);
            self.selected_stroke = None;
            self.hover_stroke = None;
            if first || size_changed {
                self.fit_pending = true;
            }
            let bboxes = page
                .strokes
                .iter()
                .map(|s| stroke_bbox(&s.points))
                .collect();
            self.bbox_cache = Some((key.0, key.1, bboxes));
        }
        self.last_page_size = Some(page_size_key);

        // ---- 视图变换：适应页面基准比例 × zoom ----
        let pad = 24.0_f32;
        let fit_scale = ((rect.width() - 2.0 * pad).max(20.0) / w.max(0.01))
            .min((rect.height() - 2.0 * pad).max(20.0) / h.max(0.01));
        if self.fit_pending || self.one_to_one_pending {
            if self.one_to_one_pending && !self.fit_pending {
                self.zoom = (ONE_TO_ONE_PX_PER_MM / fit_scale).clamp(ZOOM_MIN, ZOOM_MAX);
            } else {
                self.zoom = 1.0;
            }
            self.pan = Vec2::ZERO;
            self.fit_pending = false;
            self.one_to_one_pending = false;
        }
        self.zoom = self.zoom.clamp(ZOOM_MIN, ZOOM_MAX);

        let center = rect.center();
        let page_center = egui::vec2(w * 0.5, h * 0.5);
        let mut ppm = fit_scale * self.zoom;
        let mut map = Mapping {
            center,
            pan: self.pan,
            page_center,
            ppm,
        };

        // 滚轮以光标为中心缩放
        if response.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.01 {
                let cursor = ui.input(|i| i.pointer.hover_pos());
                let old_ppm = ppm;
                let new_zoom = (self.zoom * (scroll * 0.0018).exp()).clamp(ZOOM_MIN, ZOOM_MAX);
                self.zoom = new_zoom;
                ppm = fit_scale * new_zoom;
                if let Some(cursor) = cursor {
                    // 保持光标下的页面点位置不变：先求旧偏移（页面中心为原点的毫米偏移）
                    let off = egui::vec2(
                        (cursor.x - center.x - self.pan.x) / old_ppm,
                        (cursor.y - center.y - self.pan.y) / old_ppm,
                    );
                    self.pan = egui::vec2(
                        cursor.x - center.x - off.x * ppm,
                        cursor.y - center.y - off.y * ppm,
                    );
                }
                map.pan = self.pan;
                map.ppm = ppm;
            }
        }
        self.px_per_mm = ppm;

        // 中键或 空格+左键 拖拽平移
        let space_down = ui.input(|i| i.key_down(egui::Key::Space));
        let primary_down = ui.input(|i| i.pointer.primary_down());
        if space_down && primary_down {
            self.space_pan_gesture = true;
        }
        let pan_drag = response.dragged_by(egui::PointerButton::Middle)
            || (space_down && response.dragged_by(egui::PointerButton::Primary));
        if pan_drag {
            self.pan += response.drag_delta();
            map.pan = self.pan;
        }
        // 空格轻按（未用于平移、且不在输入框内）→ 切换模拟播放
        if ui.input(|i| i.key_released(egui::Key::Space)) {
            if self.space_pan_gesture {
                self.space_pan_gesture = false;
            } else if !ui.ctx().wants_keyboard_input() {
                output.toggle_play = true;
            }
        }

        // ---- 页面背景、网格、边框、边距、工作区域 ----
        let page_rect = Rect::from_two_pos(
            map.to_screen(Point::ZERO),
            map.to_screen(Point::new(size.width, size.height)),
        );
        painter.rect_filled(page_rect, 2u8, PAGE_FILL);
        if self.show_grid {
            draw_grid(&painter, &map, size);
        }
        painter.rect_stroke(
            page_rect,
            2u8,
            EguiStroke::new(1.0_f32, PAGE_BORDER),
            StrokeKind::Inside,
        );
        draw_margins(&painter, &map, size, p.margins);

        let limits = &p.profile.limits;
        let limits_area = limits.has_area();
        if self.show_limits && limits_area {
            if let Some(rect) = limits_page_rect(limits, &p.profile.transform, size) {
                let screen = Rect::from_two_pos(
                    map.to_screen(Point::new(rect.0 as f64, rect.1 as f64)),
                    map.to_screen(Point::new(rect.2 as f64, rect.3 as f64)),
                );
                let stroke =
                    EguiStroke::new(1.2_f32, Color32::from_rgba_unmultiplied(94, 211, 160, 170));
                painter.rect_stroke(screen, 0u8, stroke, StrokeKind::Inside);
                painter.text(
                    screen.left_top() + egui::vec2(4.0, 2.0),
                    Align2::LEFT_TOP,
                    format!("工作区域 {}×{} mm", limits.width, limits.height),
                    FontId::proportional(10.0),
                    Color32::from_rgba_unmultiplied(94, 211, 160, 190),
                );
            }
        }

        // ---- 可见页面范围（用于 AABB 裁剪与拾取） ----
        let view_a = map.to_page(rect.left_top());
        let view_b = map.to_page(rect.right_bottom());
        let visible = Rect::from_min_max(
            egui::pos2(view_a.x as f32, view_a.y as f32),
            egui::pos2(view_b.x as f32, view_b.y as f32),
        )
        .expand((8.0 / ppm).max(0.05));

        let bboxes: &[Rect] = self
            .bbox_cache
            .as_ref()
            .map(|(_, _, b)| b.as_slice())
            .unwrap_or(&[]);
        let total_strokes = page.strokes.len();
        let large_doc = total_strokes > LARGE_DOC_STROKES;
        let sim_active = p.sim_mode && p.simulation.is_some();
        let stride = decimate_stride(ppm);

        // ---- 笔画主体 ----
        let mut shapes: Vec<Shape> = Vec::with_capacity(total_strokes.min(MAX_SHAPES_PER_FRAME));
        let mut arrows_left = MAX_ARROWS_PER_FRAME;
        let mut submitted = 0usize;
        let mut truncated = false;
        for (i, stroke) in page.strokes.iter().enumerate() {
            let bbox = bboxes
                .get(i)
                .copied()
                .unwrap_or_else(|| stroke_bbox(&stroke.points));
            if !bbox.intersects(visible) {
                continue;
            }
            if large_doc && submitted >= MAX_SHAPES_PER_FRAME {
                truncated = true;
                break;
            }
            submitted += 1;

            let selected = self.selected_stroke == Some(i);
            let hovered = self.hover_stroke == Some(i);
            let oob = limits_area
                && stroke_out_of_bounds(&stroke.points, limits, &p.profile.transform, size);
            let (color, width): (Color32, f32) = if sim_active {
                if selected {
                    (SELECTED_COLOR, 2.0)
                } else {
                    (FAINT_STROKE, 1.0)
                }
            } else if selected {
                (SELECTED_COLOR, 2.6)
            } else if hovered {
                (HOVER_COLOR, 2.0)
            } else if oob {
                (DANGER, 1.5)
            } else {
                (STROKE_COLOR, 1.2)
            };

            let pts = stroke_to_screen(stroke, &map, stride, total_strokes);
            if pts.is_empty() {
                continue;
            }
            if pts.len() == 1 {
                painter.circle_filled(pts[0], (width * 0.6).max(1.5), color);
                continue;
            }
            if self.show_arrows && !sim_active && arrows_left > 0 {
                if let Some(arrow) = arrow_head(&pts) {
                    shapes.extend(arrow);
                    arrows_left -= 1;
                }
            }
            shapes.push(Shape::line(pts, EguiStroke::new(width, color)));
        }
        painter.extend(shapes);

        // ---- 模拟叠层 / 空移虚线 ----
        if let Some(sim) = p.simulation {
            if sim_active {
                draw_simulation(&painter, &map, p, sim, size, self.show_travel);
            } else if self.show_travel {
                draw_rapids(&painter, &map, p, sim, size, None, p.page_index);
            }
        }

        // ---- 拾取（悬停 / 点击选中） ----
        if !pan_drag {
            let pointer = ui
                .input(|i| i.pointer.hover_pos())
                .filter(|q| rect.contains(*q));
            let picked = pointer.and_then(|pos| {
                let pp = map.to_page(pos);
                let pt = egui::pos2(pp.x as f32, pp.y as f32);
                let tol_mm = (7.0 / ppm).max(0.05);
                let mut best: Option<(usize, f64)> = None;
                for (i, stroke) in page.strokes.iter().enumerate() {
                    let Some(bbox) = bboxes.get(i) else {
                        continue;
                    };
                    if !bbox.expand(tol_mm).contains(pt) {
                        continue;
                    }
                    let d = distance_to_stroke(pp, stroke, stroke.closed);
                    if d <= f64::from(tol_mm) && best.is_none_or(|(_, bd)| d < bd) {
                        best = Some((i, d));
                    }
                }
                best.map(|(i, _)| i)
            });
            self.hover_stroke = picked;
            if response.clicked() {
                self.selected_stroke = picked;
            }
        }

        // ---- 角标：页面尺寸 / 笔画数 / 缩放 / 抽稀提示 ----
        let mut badge = format!(
            "{:.1}×{:.1} mm · {} 笔画 · {:.0}%",
            size.width,
            size.height,
            total_strokes,
            self.zoom * 100.0
        );
        if truncated {
            badge.push_str(&format!(
                " · 大文档已按视口裁剪（单帧上限 {} 笔画）",
                MAX_SHAPES_PER_FRAME
            ));
        } else if stride > 1 {
            badge.push_str(&format!(" · 1/{stride} 抽稀"));
        }
        painter.text(
            rect.left_top() + egui::vec2(8.0, 6.0),
            Align2::LEFT_TOP,
            badge,
            FontId::proportional(11.0),
            MUTED,
        );
        if sim_active {
            painter.text(
                rect.right_top() + egui::vec2(-8.0, 6.0),
                Align2::RIGHT_TOP,
                "模拟回放中",
                FontId::proportional(11.0),
                GREEN,
            );
        }

        output
    }
}

/// 页面坐标（mm）↔ 屏幕坐标的映射。
struct Mapping {
    center: Pos2,
    pan: Vec2,
    page_center: Vec2,
    ppm: f32,
}

impl Mapping {
    fn to_screen(&self, pt: Point) -> Pos2 {
        Pos2::new(
            self.center.x + self.pan.x + (pt.x as f32 - self.page_center.x) * self.ppm,
            self.center.y + self.pan.y + (pt.y as f32 - self.page_center.y) * self.ppm,
        )
    }

    fn to_page(&self, pos: Pos2) -> Point {
        Point::new(
            f64::from((pos.x - self.center.x - self.pan.x) / self.ppm + self.page_center.x),
            f64::from((pos.y - self.center.y - self.pan.y) / self.ppm + self.page_center.y),
        )
    }
}

/// 机器坐标反算回页面坐标（`CoordTransform::apply_page` 的逆变换）。
pub fn machine_to_page(p: Point, size: Size, t: &CoordTransform) -> Point {
    // 逆序撤销 apply_page：先撤销轴反转，再撤销轴交换，最后撤销原点镜像
    let tx = if t.invert_x { -p.x } else { p.x };
    let ty = if t.invert_y { -p.y } else { p.y };
    let (x1, y1) = if t.swap_xy { (ty, tx) } else { (tx, ty) };
    let (flip_x, flip_y) = t.origin.mirror();
    Point::new(
        if flip_x { size.width - x1 } else { x1 },
        if flip_y { size.height - y1 } else { y1 },
    )
}

fn in_axis(value: f64, max: f64, inverted: bool) -> bool {
    const EPS: f64 = 1e-6;
    if inverted {
        value <= EPS && value >= -max - EPS
    } else {
        value >= -EPS && value <= max + EPS
    }
}

/// 笔画是否有任一顶点越出工作区域（与 `wm-gcode::validate_job` 同口径）。
fn stroke_out_of_bounds(
    points: &[Point],
    limits: &MachineLimits,
    t: &CoordTransform,
    size: Size,
) -> bool {
    points.iter().any(|&pt| {
        let m = t.apply_page(pt, size);
        !(m.x.is_finite()
            && m.y.is_finite()
            && in_axis(m.x, limits.width, t.invert_x)
            && in_axis(m.y, limits.height, t.invert_y))
    })
}

/// 工作区域在页面坐标中的轴对齐矩形 (min_x, min_y, max_x, max_y)。
fn limits_page_rect(
    limits: &MachineLimits,
    t: &CoordTransform,
    size: Size,
) -> Option<(f32, f32, f32, f32)> {
    if !limits.has_area() {
        return None;
    }
    let xs = if t.invert_x {
        (-limits.width, 0.0)
    } else {
        (0.0, limits.width)
    };
    let ys = if t.invert_y {
        (-limits.height, 0.0)
    } else {
        (0.0, limits.height)
    };
    let corners = [
        machine_to_page(Point::new(xs.0, ys.0), size, t),
        machine_to_page(Point::new(xs.0, ys.1), size, t),
        machine_to_page(Point::new(xs.1, ys.0), size, t),
        machine_to_page(Point::new(xs.1, ys.1), size, t),
    ];
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for c in corners {
        if !(c.x.is_finite() && c.y.is_finite()) {
            return None;
        }
        min_x = min_x.min(c.x);
        min_y = min_y.min(c.y);
        max_x = max_x.max(c.x);
        max_y = max_y.max(c.y);
    }
    Some((min_x as f32, min_y as f32, max_x as f32, max_y as f32))
}

/// 笔画在页面坐标下的 AABB（空笔画返回 `Rect::NOTHING`）。
fn stroke_bbox(points: &[Point]) -> Rect {
    if points.is_empty() {
        return Rect::NOTHING;
    }
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (
        f32::INFINITY,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NEG_INFINITY,
    );
    for pt in points {
        let (x, y) = (pt.x as f32, pt.y as f32);
        if !(x.is_finite() && y.is_finite()) {
            continue;
        }
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }
    if !min_x.is_finite() {
        return Rect::NOTHING;
    }
    Rect::from_min_max(egui::pos2(min_x, min_y), egui::pos2(max_x, max_y))
}

/// 每帧提交前的抽稀步长：点数多且缩放较小时跳过中间点。
fn decimate_stride(ppm: f32) -> usize {
    if ppm < 0.5 {
        4
    } else if ppm < 1.5 {
        2
    } else {
        1
    }
}

/// 把笔画转成屏幕折线；`stride > 1` 时按步长抽稀并始终保留末点与闭合边。
fn stroke_to_screen(
    stroke: &wm_core::Stroke,
    map: &Mapping,
    stride: usize,
    total_strokes: usize,
) -> Vec<Pos2> {
    let points = &stroke.points;
    if points.is_empty() {
        return Vec::new();
    }
    // 仅笔画数不多时抽稀，避免丢失大文档的整体形态（大文档本身已按视口裁剪）
    let stride = if total_strokes > 5_000 { 1 } else { stride };
    let mut pts: Vec<Pos2> = Vec::with_capacity(points.len() / stride + 2);
    let mut k = 0usize;
    while k < points.len() {
        let s = map.to_screen(points[k]);
        if pts.last() != Some(&s) {
            pts.push(s);
        }
        k += stride;
    }
    let last = map.to_screen(*points.last().unwrap_or(&Point::ZERO));
    if pts.last() != Some(&last) {
        pts.push(last);
    }
    if stroke.closed && pts.len() > 2 {
        let first = pts[0];
        if pts.last() != Some(&first) {
            pts.push(first);
        }
    }
    pts
}

/// 笔画起点处的小箭头（指向行走方向），最多 2 条线段。
fn arrow_head(pts: &[Pos2]) -> Option<Vec<Shape>> {
    let p0 = pts[0];
    let p1 = *pts.iter().skip(1).find(|p| p.distance(p0) >= 1.0)?;
    let dir = (p1 - p0).normalized();
    let tip = p0 + dir * 7.0;
    let perp = egui::vec2(-dir.y, dir.x) * 3.0;
    let base = tip - dir * 5.5;
    let stroke = EguiStroke::new(1.4_f32, WARN);
    Some(vec![
        Shape::line_segment([tip, base + perp], stroke),
        Shape::line_segment([tip, base - perp], stroke),
    ])
}

fn draw_grid(painter: &egui::Painter, map: &Mapping, size: Size) {
    let step = if map.ppm >= 1.5 {
        5.0
    } else if map.ppm >= 0.5 {
        10.0
    } else {
        50.0
    };
    let stroke = EguiStroke::new(1.0_f32, GRID);
    let mut x = step;
    while x < size.width {
        painter.line_segment(
            [
                map.to_screen(Point::new(x, 0.0)),
                map.to_screen(Point::new(x, size.height)),
            ],
            stroke,
        );
        x += step;
    }
    let mut y = step;
    while y < size.height {
        painter.line_segment(
            [
                map.to_screen(Point::new(0.0, y)),
                map.to_screen(Point::new(size.width, y)),
            ],
            stroke,
        );
        y += step;
    }
}

fn draw_margins(painter: &egui::Painter, map: &Mapping, size: Size, margins: [f32; 4]) {
    let [left, right, top, bottom] = margins;
    let (x0, x1) = (f64::from(left), size.width - f64::from(right));
    let (y0, y1) = (f64::from(top), size.height - f64::from(bottom));
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let pts = [
        map.to_screen(Point::new(x0, y0)),
        map.to_screen(Point::new(x1, y0)),
        map.to_screen(Point::new(x1, y1)),
        map.to_screen(Point::new(x0, y1)),
        map.to_screen(Point::new(x0, y0)),
    ];
    let stroke = EguiStroke::new(1.0_f32, MARGIN_COLOR);
    painter.extend(Shape::dashed_line(&pts, stroke, 5.0, 4.0));
}

/// 把仿真段的机器坐标转成屏幕坐标。
fn sim_seg_screen(
    seg: &wm_app::SimSegment,
    map: &Mapping,
    p: &CanvasParams<'_>,
    size: Size,
) -> (Pos2, Pos2) {
    let a = machine_to_page(seg.from, size, &p.profile.transform);
    let b = machine_to_page(seg.to, size, &p.profile.transform);
    (map.to_screen(a), map.to_screen(b))
}

/// 非模拟模式下的「显示空移」：只画当前页的 Rapid 段（时间轴覆盖整份作业）。
fn draw_rapids(
    painter: &egui::Painter,
    map: &Mapping,
    p: &CanvasParams<'_>,
    sim: &Simulation,
    size: Size,
    cursor: Option<f64>,
    page_index: usize,
) {
    let mut t0 = 0.0;
    let mut shapes: Vec<Shape> = Vec::new();
    for seg in &sim.segments {
        let t1 = t0 + seg.duration_secs;
        if seg.kind == SimKind::Rapid && seg.page == page_index {
            let (a, b) = sim_seg_screen(seg, map, p, size);
            let done = cursor.is_some_and(|c| c >= t1);
            let color = if done { RAPID_DONE } else { RAPID };
            shapes.extend(Shape::dashed_line(
                &[a, b],
                EguiStroke::new(1.0_f32, color),
                4.0,
                4.0,
            ));
        }
        t0 = t1;
    }
    painter.extend(shapes);
}

/// 模拟叠层：已完成绘制实线、当前笔尖位置、空移淡虚线；未绘制部分由淡灰底图表示。
///
/// 时间轴覆盖整份作业（所有页），但只绘制属于当前页的段；笔尖也只在当前页时显示。
fn draw_simulation(
    painter: &egui::Painter,
    map: &Mapping,
    p: &CanvasParams<'_>,
    sim: &Simulation,
    size: Size,
    show_travel: bool,
) {
    let cursor = p.sim_cursor.max(0.0);
    let page_index = p.page_index;
    let mut t0 = 0.0;
    let mut shapes: Vec<Shape> = Vec::new();
    let mut pen_pos: Option<Pos2> = None;

    for seg in &sim.segments {
        let t1 = t0 + seg.duration_secs;
        if t0 >= cursor {
            break;
        }
        let on_page = seg.page == page_index;
        if cursor >= t1 {
            if on_page {
                let (a, b) = sim_seg_screen(seg, map, p, size);
                match seg.kind {
                    SimKind::Draw => {
                        shapes.push(Shape::line_segment([a, b], EguiStroke::new(1.8_f32, GREEN)))
                    }
                    SimKind::Rapid => {
                        if show_travel {
                            shapes.extend(Shape::dashed_line(
                                &[a, b],
                                EguiStroke::new(1.0_f32, RAPID_DONE),
                                4.0,
                                4.0,
                            ));
                        }
                    }
                }
                pen_pos = Some(b);
            } else {
                // 已完成的是其他页的段：笔尖已离开当前页
                pen_pos = None;
            }
        } else {
            if on_page {
                let (a, _) = sim_seg_screen(seg, map, p, size);
                let frac = if seg.duration_secs > 0.0 {
                    ((cursor - t0) / seg.duration_secs).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let cur_machine = seg.point_at(frac);
                let cur_page = machine_to_page(cur_machine, size, &p.profile.transform);
                let cur = map.to_screen(cur_page);
                match seg.kind {
                    SimKind::Draw => shapes.push(Shape::line_segment(
                        [a, cur],
                        EguiStroke::new(2.2_f32, GREEN_BRIGHT),
                    )),
                    SimKind::Rapid => {
                        if show_travel {
                            shapes.extend(Shape::dashed_line(
                                &[a, cur],
                                EguiStroke::new(1.0_f32, RAPID_DONE),
                                4.0,
                                4.0,
                            ));
                        }
                    }
                }
                pen_pos = Some(cur);
            } else {
                pen_pos = None;
            }
            break;
        }
        t0 = t1;
    }
    // cursor == 0 时笔尖停在当前页首个运动段的起点
    if pen_pos.is_none() && cursor <= 0.0 {
        if let Some(first) = sim.segments.iter().find(|s| s.page == page_index) {
            let start = machine_to_page(first.from, size, &p.profile.transform);
            pen_pos = Some(map.to_screen(start));
        }
    }
    painter.extend(shapes);
    if let Some(pos) = pen_pos {
        painter.circle_filled(pos, 4.5, PEN_COLOR);
        painter.circle_stroke(
            pos,
            4.5,
            EguiStroke::new(1.5_f32, Color32::from_rgb(30, 20, 12)),
        );
    }
}

fn distance_to_segment(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    if len2 <= 1e-18 {
        return p.distance(a);
    }
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0);
    let q = Point::new(a.x + dx * t, a.y + dy * t);
    p.distance(q)
}

fn distance_to_stroke(p: Point, stroke: &wm_core::Stroke, closed: bool) -> f64 {
    let pts = &stroke.points;
    match pts.len() {
        0 => f64::INFINITY,
        1 => p.distance(pts[0]),
        _ => {
            let mut best = f64::INFINITY;
            for pair in pts.windows(2) {
                best = best.min(distance_to_segment(p, pair[0], pair[1]));
            }
            if closed && pts.len() > 2 {
                best = best.min(distance_to_segment(p, *pts.last().unwrap(), pts[0]));
            }
            best
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wm_core::Origin;

    #[test]
    fn machine_to_page_inverts_apply_page_for_all_transforms() {
        let size = Size::new(120.0, 200.0);
        let origins = [
            Origin::TopLeft,
            Origin::TopRight,
            Origin::BottomLeft,
            Origin::BottomRight,
        ];
        let p = Point::new(17.5, 42.25);
        for origin in origins {
            for swap_xy in [false, true] {
                for invert_x in [false, true] {
                    for invert_y in [false, true] {
                        let t = CoordTransform {
                            swap_xy,
                            invert_x,
                            invert_y,
                            origin,
                        };
                        let machine = t.apply_page(p, size);
                        let back = machine_to_page(machine, size, &t);
                        assert!(
                            (back.x - p.x).abs() < 1e-9 && (back.y - p.y).abs() < 1e-9,
                            "origin={origin:?} swap={swap_xy} ix={invert_x} iy={invert_y}: {p:?} -> {machine:?} -> {back:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn limits_rect_and_oob_checks_follow_inverted_axes() {
        let size = Size::new(100.0, 80.0);
        let limits = MachineLimits {
            width: 100.0,
            height: 80.0,
            ..Default::default()
        };
        // 默认变换：工作区与页面完全重合
        let t = CoordTransform::default();
        let rect = limits_page_rect(&limits, &t, size).expect("rect");
        assert!((rect.0 - 0.0).abs() < 1e-4 && (rect.1 - 0.0).abs() < 1e-4);
        assert!((rect.2 - 100.0).abs() < 1e-4 && (rect.3 - 80.0).abs() < 1e-4);
        assert!(!stroke_out_of_bounds(
            &[Point::new(10.0, 10.0), Point::new(90.0, 70.0)],
            &limits,
            &t,
            size
        ));
        // 反转 X：机器坐标为负，页面坐标仍应全部落在工作区内
        let t_rev = CoordTransform {
            invert_x: true,
            ..CoordTransform::default()
        };
        let rect = limits_page_rect(&limits, &t_rev, size).expect("rect");
        assert!((rect.0 - 0.0).abs() < 1e-4 && (rect.2 - 100.0).abs() < 1e-4);
        assert!(!stroke_out_of_bounds(
            &[Point::new(10.0, 10.0), Point::new(90.0, 70.0)],
            &limits,
            &t_rev,
            size
        ));
        // 页面比工作区大：越界点被识别
        let big_page = Size::new(200.0, 80.0);
        assert!(stroke_out_of_bounds(
            &[Point::new(150.0, 10.0)],
            &limits,
            &CoordTransform::default(),
            big_page
        ));
    }

    #[test]
    fn stroke_picking_and_bbox_basics() {
        let stroke = wm_core::Stroke::new(
            vec![
                Point::new(0.0, 0.0),
                Point::new(10.0, 0.0),
                Point::new(10.0, 10.0),
            ],
            false,
        );
        let bbox = stroke_bbox(&stroke.points);
        assert_eq!(bbox.min, egui::pos2(0.0, 0.0));
        assert_eq!(bbox.max, egui::pos2(10.0, 10.0));
        // 线段上的点距离为 0，折角外点按最近线段计算
        assert!(distance_to_stroke(Point::new(5.0, 0.0), &stroke, false) < 1e-9);
        assert!((distance_to_stroke(Point::new(13.0, 5.0), &stroke, false) - 3.0).abs() < 1e-9);
        assert!(distance_to_stroke(Point::new(50.0, 50.0), &stroke, false) > 10.0);
        // 单点笔画按点距离拾取
        let dot = wm_core::Stroke::new(vec![Point::new(3.0, 4.0)], false);
        assert!((distance_to_stroke(Point::new(3.0, 0.0), &dot, false) - 4.0).abs() < 1e-9);
    }
}
