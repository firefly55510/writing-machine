//! 十个处理标签页的参数状态与界面（对照原 `KenjoyDraw` 的 10 个 `IProcessTab`）。
//!
//! 每个标签页持有自己的参数；[`TabState::job`] 把当前标签页转换为排版作业。

use eframe::egui;
use wm_app::{CopyTemplate, IndentKind, TextItem};
use wm_core::{
    Align, EdgeParams, GridParams, ImageMode, ImageParams, LayoutParams, LinesParams, PageTemplate,
    SourceInput, SquiggleParams, TextParams, ThinningParams, VectorParams,
};

/// 十个处理标签页。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Note,
    Font,
    Template,
    Grid,
    Squiggle,
    Thinning,
    Edge,
    Lines,
    Svg,
    Dxf,
}

impl Tab {
    pub const ALL: [Tab; 10] = [
        Tab::Note,
        Tab::Font,
        Tab::Template,
        Tab::Grid,
        Tab::Squiggle,
        Tab::Thinning,
        Tab::Edge,
        Tab::Lines,
        Tab::Svg,
        Tab::Dxf,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tab::Note => "文字",
            Tab::Font => "字库",
            Tab::Template => "誊写模板",
            Tab::Grid => "格子",
            Tab::Squiggle => "波浪图",
            Tab::Thinning => "单线字",
            Tab::Edge => "边缘图",
            Tab::Lines => "实心图",
            Tab::Svg => "SVG 矢量",
            Tab::Dxf => "CAD 图纸",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Tab::Note => "单字库流式排版：折行、对齐、缩进、自动分页",
            Tab::Font => "字库回退：逐字在多个字库中查找可用字形",
            Tab::Template => "誊写模板：多文本框 + 首行/悬挂缩进 + 背景透明度",
            Tab::Grid => "每格一字：标点定位、行尾悬挂、自动分页",
            Tab::Squiggle => "波浪线填充：按亮度调制振幅",
            Tab::Thinning => "Zhang–Suen 细化 → 骨架追踪（单线字）",
            Tab::Edge => "二值化 → 边界追踪 → 轮廓（可去杂点）",
            Tab::Lines => "轮廓 + 蛇形扫描线填充（实心图）",
            Tab::Svg => "导入 SVG：曲线自适应展平、96dpi→mm",
            Tab::Dxf => "导入 DXF：LINE/多段线/圆/弧/椭圆/样条/块",
        }
    }

    fn needs_file(self) -> bool {
        matches!(
            self,
            Tab::Squiggle | Tab::Thinning | Tab::Edge | Tab::Lines | Tab::Svg | Tab::Dxf
        )
    }

    fn is_vector(self) -> bool {
        matches!(self, Tab::Svg | Tab::Dxf)
    }
}

/// 排版作业：常规布局或誊写模板。
pub enum Job {
    Layout(LayoutParams, SourceInput),
    Template(CopyTemplate),
    /// 缺少输入（如未加载图像/矢量文件）。
    Missing(&'static str),
}

/// 所有标签页共享 + 各自的参数状态。
pub struct TabState {
    // 文字 / 字库 / 格子 共用文本
    pub text: String,
    pub font_size: f32,
    pub line_height: f32,
    pub spacing: f32,
    pub align: Align,
    pub first_indent: f32,
    pub hang_indent: f32,

    // 页面（全局）
    pub page_w: f32,
    pub page_h: f32,
    pub margin_left: f32,
    pub margin_right: f32,
    pub margin_top: f32,
    pub margin_bottom: f32,

    // 格子
    pub grid_rows: u32,
    pub grid_cols: u32,
    pub grid_row_gap: f32,
    pub grid_col_gap: f32,
    pub grid_font_size: f32,

    // 誊写模板
    pub template: CopyTemplate,
    pub tpl_sel: usize,

    // 图像四模式
    pub edge: EdgeParams,
    pub thinning: ThinningParams,
    pub squiggle: SquiggleParams,
    pub lines: LinesParams,
    pub max_size: u32,

    // 矢量
    pub simplify: f32,
    pub curve_fit: bool,

    // 已加载文件（图像/矢量/文档）
    pub file_name: Option<String>,
    pub file_data: Option<Vec<u8>>,
    pub file_path: String,
}

impl Default for TabState {
    fn default() -> Self {
        let page = PageTemplate::default();
        Self {
            text: "中文测试\nwriting machine".to_string(),
            font_size: 95.0,
            line_height: 1.0,
            spacing: 0.0,
            align: Align::Center,
            first_indent: 0.0,
            hang_indent: 0.0,
            page_w: page.width as f32,
            page_h: page.height as f32,
            margin_left: page.left as f32,
            margin_right: page.right as f32,
            margin_top: page.top as f32,
            margin_bottom: page.bottom as f32,
            grid_rows: 20,
            grid_cols: 20,
            grid_row_gap: 2.9,
            grid_col_gap: 0.0,
            grid_font_size: 100.0,
            template: CopyTemplate::default(),
            tpl_sel: 0,
            edge: EdgeParams::default(),
            thinning: ThinningParams::default(),
            squiggle: SquiggleParams::default(),
            lines: LinesParams::default(),
            max_size: 4000,
            simplify: 0.0,
            curve_fit: false,
            file_name: None,
            file_data: None,
            file_path: String::new(),
        }
    }
}

impl TabState {
    pub fn page(&self) -> PageTemplate {
        PageTemplate {
            width: f64::from(self.page_w),
            height: f64::from(self.page_h),
            left: f64::from(self.margin_left),
            right: f64::from(self.margin_right),
            top: f64::from(self.margin_top),
            bottom: f64::from(self.margin_bottom),
            rotation: 0.0,
        }
    }

    fn text_params(&self) -> TextParams {
        TextParams {
            page: self.page(),
            font_size: self.font_size,
            line_height: self.line_height,
            letter_spacing: self.spacing,
            align: self.align,
            first_line_indent: self.first_indent,
            hanging_indent: self.hang_indent,
        }
    }

    /// 构造当前标签页的排版作业。
    pub fn job(&self, tab: Tab, font_fallback: bool) -> Job {
        let page = self.page();
        match tab {
            Tab::Note => Job::Layout(
                LayoutParams::Text(self.text_params()),
                SourceInput::Text(self.text.clone()),
            ),
            Tab::Font => {
                let p = if font_fallback {
                    LayoutParams::FontText(self.text_params())
                } else {
                    LayoutParams::Text(self.text_params())
                };
                Job::Layout(p, SourceInput::Text(self.text.clone()))
            }
            Tab::Grid => Job::Layout(
                LayoutParams::Grid(GridParams {
                    page,
                    rows: self.grid_rows,
                    cols: self.grid_cols,
                    row_gap: self.grid_row_gap,
                    col_gap: self.grid_col_gap,
                    font_size: self.grid_font_size,
                }),
                SourceInput::Text(self.text.clone()),
            ),
            Tab::Template => Job::Template(self.template.clone()),
            Tab::Edge | Tab::Thinning | Tab::Squiggle | Tab::Lines | Tab::Svg | Tab::Dxf => {
                let Some(data) = self.file_data.clone() else {
                    return Job::Missing(if tab.is_vector() {
                        "请先加载 SVG/DXF 文件"
                    } else {
                        "请先加载图像文件"
                    });
                };
                let name = self.file_name.clone();
                let input = SourceInput::Bytes { name, data };
                if tab.is_vector() {
                    Job::Layout(
                        LayoutParams::Vector(VectorParams {
                            page,
                            simplify_tolerance: self.simplify,
                            curve_fit: self.curve_fit,
                        }),
                        input,
                    )
                } else {
                    let mode = match tab {
                        Tab::Edge => ImageMode::Edge(self.edge.clone()),
                        Tab::Thinning => ImageMode::Thinning(self.thinning.clone()),
                        Tab::Squiggle => ImageMode::Squiggle(self.squiggle.clone()),
                        Tab::Lines => ImageMode::Lines(self.lines.clone()),
                        _ => unreachable!(),
                    };
                    Job::Layout(
                        LayoutParams::Image(ImageParams {
                            page,
                            max_size: self.max_size,
                            mode,
                        }),
                        input,
                    )
                }
            }
        }
    }

    /// 从路径加载文件字节。
    pub fn load_file(&mut self, path: &str) -> Result<(), String> {
        let p = std::path::Path::new(path);
        let data = std::fs::read(p).map_err(|e| format!("读取 {} 失败: {e}", p.display()))?;
        self.file_name = p.file_name().and_then(|s| s.to_str()).map(str::to_string);
        self.file_data = Some(data);
        self.file_path = path.to_string();
        Ok(())
    }

    /// 当前标签页是否需要文件输入。
    pub fn tab_needs_file(tab: Tab) -> bool {
        tab.needs_file()
    }
}

// ---------------------------------------------------------------------------
// 界面
// ---------------------------------------------------------------------------

fn align_ui(ui: &mut egui::Ui, align: &mut Align) {
    ui.horizontal(|ui| {
        ui.label("对齐");
        ui.selectable_value(align, Align::Left, "左");
        ui.selectable_value(align, Align::Center, "中");
        ui.selectable_value(align, Align::Right, "右");
        ui.selectable_value(align, Align::Disperse, "分散");
    });
}

fn text_input(ui: &mut egui::Ui, text: &mut String) {
    ui.add(
        egui::TextEdit::multiline(text)
            .desired_rows(6)
            .desired_width(f32::INFINITY)
            .hint_text("输入要书写的文字"),
    );
}

/// 绘制当前标签页的参数控件。
pub fn params_ui(tab: Tab, s: &mut TabState, ui: &mut egui::Ui) {
    ui.label(egui::RichText::new(tab.hint()).small().weak());
    ui.add_space(4.0);
    match tab {
        Tab::Note | Tab::Font => {
            text_input(ui, &mut s.text);
            ui.add(egui::Slider::new(&mut s.font_size, 10.0..=150.0).text("字号 %"));
            ui.add(egui::Slider::new(&mut s.line_height, 0.2..=4.0).text("行高倍率"));
            ui.add(egui::Slider::new(&mut s.spacing, -1.0..=8.0).text("字间距 mm"));
            align_ui(ui, &mut s.align);
            ui.add(egui::Slider::new(&mut s.first_indent, 0.0..=40.0).text("首行缩进 mm"));
            ui.add(egui::Slider::new(&mut s.hang_indent, 0.0..=40.0).text("悬挂缩进 mm"));
        }
        Tab::Grid => {
            text_input(ui, &mut s.text);
            ui.horizontal(|ui| {
                ui.label("行×列");
                ui.add(
                    egui::DragValue::new(&mut s.grid_rows)
                        .speed(1.0)
                        .range(1.0..=100.0),
                );
                ui.label("×");
                ui.add(
                    egui::DragValue::new(&mut s.grid_cols)
                        .speed(1.0)
                        .range(1.0..=100.0),
                );
            });
            ui.add(egui::Slider::new(&mut s.grid_row_gap, 0.0..=20.0).text("行间隔 mm"));
            ui.add(egui::Slider::new(&mut s.grid_col_gap, 0.0..=20.0).text("列间隔 mm"));
            ui.add(egui::Slider::new(&mut s.grid_font_size, 20.0..=150.0).text("字号 %"));
        }
        Tab::Template => template_ui(s, ui),
        Tab::Edge => {
            file_ui(s, ui, "图像文件（png/jpg/bmp/gif/tif/webp）");
            ui.add(egui::Slider::new(&mut s.edge.threshold, 0.0..=1.0).text("二值化阈值"));
            ui.add(egui::Slider::new(&mut s.edge.denoise, 0..=200).text("去杂点 px²"));
            ui.checkbox(&mut s.edge.thin, "先细化再描边");
            if s.edge.thin {
                ui.add(egui::Slider::new(&mut s.edge.thin_threshold, 0..=255).text("细化灰度阈值"));
            }
            ui.add(egui::Slider::new(&mut s.max_size, 256..=8000).text("最长边 px"));
        }
        Tab::Thinning => {
            file_ui(s, ui, "图像文件（png/jpg/bmp/gif/tif/webp）");
            ui.add(egui::Slider::new(&mut s.thinning.smooth, 0.0..=10.0).text("平滑次数"));
            ui.add(egui::Slider::new(&mut s.thinning.simplify, 0.0..=2.0).text("简化容差 px"));
            ui.add(egui::Slider::new(&mut s.thinning.gray_threshold, 0..=255).text("灰度阈值"));
            ui.add(egui::Slider::new(&mut s.max_size, 256..=8000).text("最长边 px"));
        }
        Tab::Squiggle => {
            file_ui(s, ui, "图像文件（png/jpg/bmp/gif/tif/webp）");
            ui.add(egui::Slider::new(&mut s.squiggle.lines_per_mm, 0.5..=10.0).text("每毫米行数"));
            ui.add(egui::Slider::new(&mut s.squiggle.strength, 0.0..=20.0).text("弯曲强度 px"));
            ui.add(egui::Slider::new(&mut s.squiggle.detail, 0.5..=8.0).text("水平细节 px"));
            ui.add(egui::Slider::new(&mut s.squiggle.smooth, 1.0..=300.0).text("亮度平滑 px"));
            ui.add(egui::Slider::new(&mut s.squiggle.brightness_min, 0..=255).text("亮度下限"));
            ui.add(egui::Slider::new(&mut s.squiggle.brightness_max, 0..=255).text("亮度上限"));
            ui.add(egui::Slider::new(&mut s.max_size, 256..=8000).text("最长边 px"));
        }
        Tab::Lines => {
            file_ui(s, ui, "图像文件（png/jpg/bmp/gif/tif/webp）");
            // tool_size 语义是笔尖直径（mm），扫描行距 = PX_PER_MM / tool_size
            ui.add(egui::Slider::new(&mut s.lines.tool_size, 0.5..=10.0).text("笔尖直径 mm"));
            ui.add(egui::Slider::new(&mut s.lines.gray_threshold, 0..=255).text("灰度阈值"));
            ui.horizontal(|ui| {
                ui.label("扫描方向");
                ui.selectable_value(
                    &mut s.lines.scan_mode,
                    wm_core::ScanMode::Horizontal,
                    "水平",
                );
                ui.selectable_value(&mut s.lines.scan_mode, wm_core::ScanMode::Vertical, "垂直");
                ui.selectable_value(&mut s.lines.scan_mode, wm_core::ScanMode::Contour, "轮廓");
            });
            ui.add(egui::Slider::new(&mut s.max_size, 256..=8000).text("最长边 px"));
        }
        Tab::Svg | Tab::Dxf => {
            let accept = if tab == Tab::Svg {
                "SVG 文件（.svg）"
            } else {
                "DXF 文件（.dxf）"
            };
            file_ui(s, ui, accept);
            ui.add(egui::Slider::new(&mut s.simplify, 0.0..=2.0).text("简化容差 mm"));
            // 曲线拟合（curve_fit）尚未在矢量引擎中实现：隐藏开关避免误导，
            // 参数字段保留，待引擎支持后再恢复控件。
        }
    }
}

fn file_ui(s: &mut TabState, ui: &mut egui::Ui, accept: &str) {
    ui.label(egui::RichText::new(accept).small().weak());
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut s.file_path)
                .desired_width(180.0)
                .hint_text("文件路径"),
        );
        if ui.button("加载").clicked() {
            match s.load_file(&s.file_path.clone()) {
                Ok(()) => {}
                Err(e) => {
                    ui.label(
                        egui::RichText::new(e)
                            .small()
                            .color(egui::Color32::from_rgb(255, 120, 120)),
                    );
                }
            }
        }
    });
    ui.label(egui::RichText::new("或将文件拖入窗口").small().weak());
    if let Some(name) = &s.file_name {
        let size = s.file_data.as_ref().map(|d| d.len()).unwrap_or(0);
        ui.label(egui::RichText::new(format!("已加载：{name}（{size} 字节）")).small());
    }
}

fn template_ui(s: &mut TabState, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label("纸张");
        if ui.button("A4").clicked() {
            set_page(&mut s.template.page, 210.0, 297.0);
        }
        if ui.button("A5").clicked() {
            set_page(&mut s.template.page, 148.0, 210.0);
        }
        if ui.button("16开").clicked() {
            set_page(&mut s.template.page, 184.0, 260.0);
        }
        if ui.button("32开").clicked() {
            set_page(&mut s.template.page, 130.0, 184.0);
        }
    });
    ui.checkbox(&mut s.template.vertical, "纵向");
    ui.add(egui::Slider::new(&mut s.template.background_alpha, 0.0..=1.0).text("背景透明度"));
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("文本框").strong());
        if ui.button("＋ 添加").clicked() {
            s.template.items.push(TextItem {
                y: 10.0 + s.template.items.len() as f64 * 45.0,
                ..Default::default()
            });
            s.tpl_sel = s.template.items.len() - 1;
        }
        if ui.button("－ 删除").clicked() && !s.template.items.is_empty() {
            let i = s.tpl_sel.min(s.template.items.len() - 1);
            s.template.items.remove(i);
            s.tpl_sel = s.tpl_sel.min(s.template.items.len().saturating_sub(1));
        }
    });
    if s.template.items.is_empty() {
        ui.label(egui::RichText::new("暂无文本框，点击「＋ 添加」").weak());
        return;
    }
    egui::ComboBox::from_id_salt("tpl_item")
        .selected_text(format!("文本框 {}", s.tpl_sel + 1))
        .show_ui(ui, |ui| {
            for i in 0..s.template.items.len() {
                let preview: String = s.template.items[i].text.chars().take(8).collect();
                ui.selectable_value(&mut s.tpl_sel, i, format!("#{} {preview}", i + 1));
            }
        });
    let sel = s.tpl_sel.min(s.template.items.len() - 1);
    let item = &mut s.template.items[sel];
    ui.add(
        egui::TextEdit::multiline(&mut item.text)
            .desired_rows(3)
            .desired_width(f32::INFINITY)
            .hint_text("文本框内容"),
    );
    ui.horizontal(|ui| {
        ui.label("位置");
        ui.add(egui::DragValue::new(&mut item.x).speed(1.0).prefix("x "));
        ui.add(egui::DragValue::new(&mut item.y).speed(1.0).prefix("y "));
    });
    ui.horizontal(|ui| {
        ui.label("尺寸");
        ui.add(
            egui::DragValue::new(&mut item.w)
                .speed(1.0)
                .range(1.0..=1000.0)
                .prefix("宽 "),
        );
        ui.add(
            egui::DragValue::new(&mut item.h)
                .speed(1.0)
                .range(1.0..=1000.0)
                .prefix("高 "),
        );
    });
    ui.add(egui::Slider::new(&mut item.font_size, 10.0..=150.0).text("字号 %"));
    ui.add(egui::Slider::new(&mut item.line_height, 0.2..=4.0).text("行高"));
    align_ui(ui, &mut item.align);
    ui.horizontal(|ui| {
        ui.label("缩进");
        ui.selectable_value(&mut item.indent.kind, IndentKind::None, "无");
        ui.selectable_value(&mut item.indent.kind, IndentKind::FirstLine, "首行");
        ui.selectable_value(&mut item.indent.kind, IndentKind::Hanging, "悬挂");
    });
    if item.indent.kind != IndentKind::None {
        ui.add(egui::Slider::new(&mut item.indent.value, 0.0..=40.0).text("缩进量 mm"));
    }
    ui.horizontal(|ui| {
        ui.label("左右边距");
        ui.add(
            egui::DragValue::new(&mut item.indent.left)
                .speed(0.5)
                .prefix("左 "),
        );
        ui.add(
            egui::DragValue::new(&mut item.indent.right)
                .speed(0.5)
                .prefix("右 "),
        );
    });
}

fn set_page(p: &mut PageTemplate, w: f64, h: f64) {
    p.width = w;
    p.height = h;
}
