//! 处理参数、输入与排版引擎 trait（替代原 `processTabs.IProcessTab` 的 UI 无关部分）。

use serde::{Deserialize, Serialize};

use crate::artwork::{Artwork, Size};
use crate::config::{Align, AppSettings, MachineProfile};
use crate::error::Result;

/// 页面模板（对应原 `data.PageInfo` 的排版相关字段）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PageTemplate {
    pub width: f64,
    pub height: f64,
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
    pub rotation: f64,
}

impl Default for PageTemplate {
    /// 原 `PageInfo.defaultPapers()` 中的「A4 普通边距」：209×296mm，左右 31.8，上下 25.4。
    fn default() -> Self {
        Self {
            width: 209.0,
            height: 296.0,
            left: 31.8,
            right: 31.8,
            top: 25.4,
            bottom: 25.4,
            rotation: 0.0,
        }
    }
}

impl PageTemplate {
    /// 可书写区域尺寸。
    pub fn content_size(&self) -> Size {
        Size::new(
            (self.width - self.left - self.right).max(0.0),
            (self.height - self.top - self.bottom).max(0.0),
        )
    }
}

/// 文字排版参数（NoteTab / 字库排版 `processTabs.k`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TextParams {
    pub page: PageTemplate,
    /// 字号（相对高度百分比，原「字体大小 h%」，默认 95）。
    pub font_size: f32,
    /// 行距倍率。
    pub line_height: f32,
    /// 字间隔（mm）。
    pub letter_spacing: f32,
    pub align: Align,
    /// 首行缩进（mm，原 `word/entites/f` speType=1）。
    pub first_line_indent: f32,
    /// 悬挂缩进（mm，其余行左缩进，原 speType=2）。
    pub hanging_indent: f32,
}

impl Default for TextParams {
    fn default() -> Self {
        Self {
            page: PageTemplate::default(),
            font_size: 95.0,
            line_height: 1.0,
            letter_spacing: 0.0,
            align: Align::Center,
            first_line_indent: 0.0,
            hanging_indent: 0.0,
        }
    }
}

/// 表格排版参数（ExcelTab）。字段在 M5 对照 `excel/` 逐项补齐。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TableParams {
    pub page: PageTemplate,
    pub cell_gap: f32,
    pub draw_grid: bool,
    pub background_alpha: f32,
    /// 单元格内文字字号（相对单元格行高百分比）。
    pub font_size: f32,
    /// 单元格内行高倍率。
    pub line_height: f32,
    /// 单元格内行对齐。
    pub align: Align,
}

impl Default for TableParams {
    fn default() -> Self {
        Self {
            page: PageTemplate::default(),
            cell_gap: 0.0,
            draw_grid: true,
            background_alpha: 1.0,
            font_size: 95.0,
            line_height: 1.0,
            align: Align::Left,
        }
    }
}

/// 网格排版参数（GridTab）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GridParams {
    pub page: PageTemplate,
    pub rows: u32,
    pub cols: u32,
    pub row_gap: f32,
    pub col_gap: f32,
    /// 字号（相对格子边长百分比，原 `PageInfo.fontSize`，默认 100）。
    pub font_size: f32,
}

impl Default for GridParams {
    fn default() -> Self {
        Self {
            page: PageTemplate::default(),
            rows: 20,
            cols: 20,
            row_gap: 2.9,
            col_gap: 0.0,
            font_size: 100.0,
        }
    }
}

/// 边缘提取参数（EdgeTab）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EdgeParams {
    /// 去杂点阈值（连通域面积，px²，原 potrace `--turdsize`）。
    pub denoise: u32,
    /// 仅处理 PDF 的指定页；`None` 表示全部页。
    pub pdf_page: Option<u32>,
    /// 二值化阈值（0..1，原 potrace `-k`，默认 0.5）。
    pub threshold: f32,
    /// 先细化再描边（原「细化（单线字也可以用此方法）」复选框）。
    pub thin: bool,
    /// 细化分支的灰度阈值（0..255，默认 127）。
    pub thin_threshold: u8,
}

impl Default for EdgeParams {
    fn default() -> Self {
        Self {
            denoise: 0,
            pdf_page: None,
            threshold: 0.5,
            thin: false,
            thin_threshold: 127,
        }
    }
}

/// 细化参数（ThinningTab / 单线字）。默认值对应原滑块默认位：平滑 2 次、简化 0.015px、灰度阈值 75。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThinningParams {
    /// 路径平滑次数（移动平均窗口迭代）。
    pub smooth: f32,
    /// RDP 简化容差（px）。
    pub simplify: f32,
    pub gray_threshold: u8,
}

impl Default for ThinningParams {
    fn default() -> Self {
        Self {
            smooth: 2.0,
            simplify: 0.015,
            gray_threshold: 75,
        }
    }
}

/// 波浪线参数（SquiggleTab / 波浪图）。默认值对应原滑块默认位。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SquiggleParams {
    /// 每毫米行数（1..10，默认 2）。
    pub lines_per_mm: f32,
    /// 弯曲强度（最大振幅，px，0..20，默认 6）。
    pub strength: f32,
    /// 水平细节（采样步长，px，越小越细，默认 1.475）。
    pub detail: f32,
    /// 亮度平滑窗口（px，默认 130.5）。
    pub smooth: f32,
    pub brightness_min: u8,
    pub brightness_max: u8,
}

impl Default for SquiggleParams {
    fn default() -> Self {
        Self {
            lines_per_mm: 2.0,
            strength: 6.0,
            detail: 1.475,
            smooth: 130.5,
            brightness_min: 0,
            brightness_max: 255,
        }
    }
}

/// 扫描线参数（LinesTab / 实心图）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LinesParams {
    /// 每毫米行数（原「每毫米行数」滑块 1..10，默认 3）。
    pub tool_size: f32,
    pub scan_mode: ScanMode,
    /// 灰度阈值（0..255，默认 153，对应原滑块 60）。
    pub gray_threshold: u8,
}

impl Default for LinesParams {
    fn default() -> Self {
        Self {
            tool_size: 3.0,
            scan_mode: ScanMode::Horizontal,
            gray_threshold: 153,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScanMode {
    #[default]
    Horizontal,
    Vertical,
    Contour,
}

/// 图像类标签页的模式与参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ImageMode {
    Edge(EdgeParams),
    Thinning(ThinningParams),
    Squiggle(SquiggleParams),
    Lines(LinesParams),
}

/// 图像处理参数（共用部分 + 模式）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageParams {
    pub page: PageTemplate,
    pub max_size: u32,
    pub mode: ImageMode,
}

impl Default for ImageParams {
    fn default() -> Self {
        Self {
            page: PageTemplate::default(),
            max_size: 4000,
            mode: ImageMode::Edge(EdgeParams::default()),
        }
    }
}

/// 矢量导入参数（SvgTab / DxfTab）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VectorParams {
    pub page: PageTemplate,
    pub simplify_tolerance: f32,
    pub curve_fit: bool,
}

impl Default for VectorParams {
    fn default() -> Self {
        Self {
            page: PageTemplate::default(),
            simplify_tolerance: 0.0,
            curve_fit: false,
        }
    }
}

/// 标签页处理的参数集合。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "tab", rename_all = "snake_case")]
pub enum LayoutParams {
    Text(TextParams),
    FontText(TextParams),
    Table(TableParams),
    Grid(GridParams),
    Image(ImageParams),
    Vector(VectorParams),
}

/// 处理输入（解码之前或之后）。
#[derive(Debug, Clone)]
pub enum SourceInput {
    Text(String),
    File(std::path::PathBuf),
    Bytes { name: Option<String>, data: Vec<u8> },
}

/// 排版上下文：只读的全局设置与机器配置。
#[derive(Debug, Clone, Copy)]
pub struct ProcessContext<'a> {
    pub settings: &'a AppSettings,
    pub profile: &'a MachineProfile,
}

/// 排版引擎：对应原 `IProcessTab.process()` 的纯函数部分。
///
/// 具体实现位于 `wm-layout` / `wm-raster` / `wm-vector`。
pub trait LayoutEngine: Send + Sync {
    fn name(&self) -> &'static str;
    fn supports(&self, params: &LayoutParams) -> bool;
    fn layout(
        &self,
        input: &SourceInput,
        params: &LayoutParams,
        ctx: &ProcessContext<'_>,
    ) -> Result<Artwork>;
}
