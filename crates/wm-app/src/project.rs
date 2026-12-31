//! 项目文件 `.wmp`（zip 容器）、自动保存与最近打开列表。
//!
//! 一个项目 = 一份可重新打开的工作站状态：当前标签页、十个标签页的全部参数、
//! 已加载的字库名、固件、工作区（设置 + 机器档案含安全限位）以及内嵌的图像/矢量资产。
//!
//! 文件布局（与 `wm-font` / `wm-doc` 一致，复用 `zip = "2"`）：
//!
//! ```text
//! project.wmp
//! ├── project.json                       # Project（serde(default) 向前兼容）
//! └── assets/<sha256前16位>_<原文件名>    # 已加载的图像/SVG/DXF 字节，按 sha256 校验
//! ```
//!
//! [`ProjectTabState::file_data`] 保留在内存中，保存时由 [`ProjectService::save`] 剥离到
//! `assets/`，加载时按 `sha256` 校验并回填。

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wm_core::{
    Align, EdgeParams, Error, Firmware, GridParams, ImageMode, ImageParams, LayoutParams,
    LinesParams, PageTemplate, Result, SourceInput, SquiggleParams, TextParams, ThinningParams,
    VectorParams,
};
use wm_layout::CopyTemplate;
use wm_storage::JsonStore;

use crate::Workspace;

/// 项目文件格式版本（写入 `project.json` 的 `version` 字段）。
pub const PROJECT_VERSION: u32 = 1;
/// 项目文件扩展名（不含点）。
pub const PROJECT_EXTENSION: &str = "wmp";
/// 数据目录下的自动保存文件名。
pub const AUTOSAVE_FILE: &str = "autosave.wmp";
/// 最近打开列表上限。
pub const RECENT_LIMIT: usize = 10;
/// 记住的字库目录在数据目录下的文件名（不含扩展名，JsonStore 写入 `font_dir.json`）。
const FONT_DIR_FILE: &str = "font_dir";
/// `project.json` 在 zip 容器中的条目名。
const MANIFEST_ENTRY: &str = "project.json";
/// 项目清单大小上限（防恶意 `.wmp` 用超大/高压缩比条目耗尽内存）。
const MAX_MANIFEST_BYTES: u64 = 4 * 1024 * 1024;
/// 单个内嵌资产大小上限。
const MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;
/// 内嵌资产条目数量上限。
const MAX_ASSETS: usize = 8;

/// 十个处理标签页。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TabId {
    #[default]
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

impl TabId {
    pub const ALL: [TabId; 10] = [
        TabId::Note,
        TabId::Font,
        TabId::Template,
        TabId::Grid,
        TabId::Squiggle,
        TabId::Thinning,
        TabId::Edge,
        TabId::Lines,
        TabId::Svg,
        TabId::Dxf,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TabId::Note => "文字",
            TabId::Font => "字库",
            TabId::Template => "誊写模板",
            TabId::Grid => "格子",
            TabId::Squiggle => "波浪图",
            TabId::Thinning => "单线字",
            TabId::Edge => "边缘图",
            TabId::Lines => "实心图",
            TabId::Svg => "SVG 矢量",
            TabId::Dxf => "CAD 图纸",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            TabId::Note => "单字库流式排版：折行、对齐、缩进、自动分页",
            TabId::Font => "字库回退：逐字在多个字库中查找可用字形",
            TabId::Template => "誊写模板：多文本框 + 首行/悬挂缩进 + 背景透明度",
            TabId::Grid => "每格一字：标点定位、行尾悬挂、自动分页",
            TabId::Squiggle => "波浪线填充：按亮度调制振幅",
            TabId::Thinning => "Zhang–Suen 细化 → 骨架追踪（单线字）",
            TabId::Edge => "二值化 → 边界追踪 → 轮廓（可去杂点）",
            TabId::Lines => "轮廓 + 蛇形扫描线填充（实心图）",
            TabId::Svg => "导入 SVG：曲线自适应展平、96dpi→mm",
            TabId::Dxf => "导入 DXF：LINE/多段线/圆/弧/椭圆/样条/块",
        }
    }

    /// 当前标签页是否需要文件输入（图像 / SVG / DXF）。
    pub fn needs_file(self) -> bool {
        matches!(
            self,
            TabId::Squiggle
                | TabId::Thinning
                | TabId::Edge
                | TabId::Lines
                | TabId::Svg
                | TabId::Dxf
        )
    }

    /// 是否为矢量文件输入（SVG / DXF）。
    pub fn is_vector(self) -> bool {
        matches!(self, TabId::Svg | TabId::Dxf)
    }
}

/// 排版作业：常规布局或誊写模板。
#[derive(Debug, Clone)]
pub enum Job {
    Layout(LayoutParams, SourceInput),
    Template(CopyTemplate),
    /// 缺少输入（如未加载图像/矢量文件）。
    Missing(&'static str),
}

/// 十个标签页共享 + 各自参数（纯数据，serde 化；界面渲染在 `wm-gui`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectTabState {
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

    // 已加载文件（图像/矢量/文档）：字节只保留在内存，保存时剥离到 zip 的 assets/
    pub file_name: Option<String>,
    #[serde(skip)]
    pub file_data: Option<Vec<u8>>,
    pub file_path: String,
}

impl Default for ProjectTabState {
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

impl ProjectTabState {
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
    pub fn job(&self, tab: TabId, font_fallback: bool) -> Job {
        let page = self.page();
        match tab {
            TabId::Note => Job::Layout(
                LayoutParams::Text(self.text_params()),
                SourceInput::Text(self.text.clone()),
            ),
            TabId::Font => {
                let p = if font_fallback {
                    LayoutParams::FontText(self.text_params())
                } else {
                    LayoutParams::Text(self.text_params())
                };
                Job::Layout(p, SourceInput::Text(self.text.clone()))
            }
            TabId::Grid => Job::Layout(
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
            TabId::Template => Job::Template(self.template.clone()),
            TabId::Edge
            | TabId::Thinning
            | TabId::Squiggle
            | TabId::Lines
            | TabId::Svg
            | TabId::Dxf => {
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
                        TabId::Edge => ImageMode::Edge(self.edge.clone()),
                        TabId::Thinning => ImageMode::Thinning(self.thinning.clone()),
                        TabId::Squiggle => ImageMode::Squiggle(self.squiggle.clone()),
                        TabId::Lines => ImageMode::Lines(self.lines.clone()),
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
    pub fn load_file(&mut self, path: &str) -> Result<()> {
        let p = Path::new(path);
        let data = std::fs::read(p)
            .map_err(|e| Error::Storage(format!("读取 {} 失败: {e}", p.display())))?;
        self.file_name = p.file_name().and_then(|s| s.to_str()).map(str::to_string);
        self.file_data = Some(data);
        self.file_path = path.to_string();
        Ok(())
    }
}

/// 项目内嵌资产清单条目（字节本身存放于 zip 的 `assets/` 条目）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectResource {
    pub name: String,
    pub sha256: String,
    /// 资产字节；序列化时跳过，保存/加载时经 zip 条目传递。
    #[serde(skip)]
    pub bytes: Vec<u8>,
}

/// 一个完整项目（`project.json` 的内容）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub version: u32,
    pub tab: TabId,
    pub tabs: ProjectTabState,
    /// 记录字库 title/name（不记索引，换机器/缺字库时不越界）。
    pub selected_font: Option<String>,
    pub font_fallback: bool,
    pub firmware: Firmware,
    pub workspace: Workspace,
    /// asset_key -> 最近一次原始路径（仅提示/重载用）。
    pub source_paths: BTreeMap<String, String>,
    /// 内嵌资产清单（保存时由 `tabs.file_data` 生成，加载后按 sha256 校验回填）。
    pub assets: Vec<ProjectResource>,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            version: PROJECT_VERSION,
            tab: TabId::default(),
            tabs: ProjectTabState::default(),
            selected_font: None,
            font_fallback: false,
            firmware: Firmware::default(),
            workspace: Workspace::default(),
            source_paths: BTreeMap::new(),
            assets: Vec::new(),
        }
    }
}

/// 计算字节的 SHA-256（小写十六进制）。
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// 清理资产文件名中的路径分隔符与保留字符，避免 zip 条目越界。
fn sanitize_asset_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').to_string();
    if trimmed.is_empty() {
        "asset.bin".to_string()
    } else {
        trimmed
    }
}

/// 资产在 zip 容器中的条目路径：`assets/<sha256前16位>_<原文件名>`。
pub fn asset_entry(resource: &ProjectResource) -> String {
    let prefix: String = resource.sha256.chars().take(16).collect();
    format!("assets/{prefix}_{}", sanitize_asset_name(&resource.name))
}

fn zip_err(context: &str) -> impl Fn(zip::result::ZipError) -> Error + '_ {
    move |e| Error::Storage(format!("{context}: {e}"))
}

/// 把项目编码为 `.wmp` 字节（zip：`project.json` + `assets/...`）。
pub fn encode_project(project: &Project) -> Result<Vec<u8>> {
    let mut manifest = project.clone();
    let mut resources = Vec::new();
    if let Some(data) = &project.tabs.file_data {
        let name = project
            .tabs
            .file_name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| "asset.bin".to_string());
        resources.push(ProjectResource {
            name,
            sha256: sha256_hex(data),
            bytes: Vec::new(),
        });
    }
    manifest.assets = resources.clone();
    manifest.tabs.file_data = None;
    manifest.version = PROJECT_VERSION;
    let json = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| Error::Storage(format!("项目序列化失败: {e}")))?;

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let opts: zip::write::FileOptions<'_, ()> =
            zip::write::FileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        zip.start_file(MANIFEST_ENTRY, opts)
            .map_err(zip_err("写入项目清单失败"))?;
        zip.write_all(&json)?;
        if let (Some(data), Some(resource)) = (&project.tabs.file_data, resources.first()) {
            zip.start_file(asset_entry(resource), opts)
                .map_err(zip_err("写入项目资产失败"))?;
            zip.write_all(data)?;
        }
        zip.finish().map_err(zip_err("打包项目失败"))?;
    }
    Ok(cursor.into_inner())
}

/// 按上限读取一个 zip 条目：入口检查声明的未压缩大小，读取时再截断校验，
/// 防止伪造大小或高压缩比条目导致一次性分配巨量内存。
fn read_entry_limited<R: Read>(
    entry: &mut zip::read::ZipFile<'_, R>,
    limit: u64,
    what: &str,
) -> Result<Vec<u8>> {
    let declared = entry.size();
    if declared > limit {
        return Err(Error::InvalidData(format!(
            "{what}过大（{declared} 字节，上限 {limit} 字节）"
        )));
    }
    let mut buf = Vec::with_capacity(declared.min(1024 * 1024) as usize);
    entry.take(limit + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > limit {
        return Err(Error::InvalidData(format!(
            "{what}超过大小上限（上限 {limit} 字节）"
        )));
    }
    Ok(buf)
}

/// 从 `.wmp` 字节解码项目；资产缺失或 sha256 不匹配时返回可读错误。
pub fn decode_project(bytes: &[u8]) -> Result<Project> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|e| {
        Error::InvalidData(format!("不是有效的项目文件（.wmp 应为 ZIP 容器）: {e}"))
    })?;
    let json_buf = {
        let mut entry = archive
            .by_name(MANIFEST_ENTRY)
            .map_err(|_| Error::InvalidData("项目文件缺少 project.json".to_string()))?;
        read_entry_limited(&mut entry, MAX_MANIFEST_BYTES, "项目清单 project.json")?
    };
    let mut project: Project = serde_json::from_slice(&json_buf)
        .map_err(|e| Error::InvalidData(format!("项目清单 project.json 解析失败: {e}")))?;
    if project.version > PROJECT_VERSION {
        return Err(Error::InvalidData(format!(
            "项目文件版本 {} 高于当前支持的版本 {}，请升级软件后再打开",
            project.version, PROJECT_VERSION
        )));
    }
    project.tabs.file_data = None;
    if project.assets.len() > MAX_ASSETS {
        return Err(Error::InvalidData(format!(
            "项目资产条目过多（{} 个，上限 {} 个）",
            project.assets.len(),
            MAX_ASSETS
        )));
    }

    // 回填内嵌资产：按 file_name 匹配优先，否则取第一项；逐项校验 sha256。
    let target = project
        .tabs
        .file_name
        .clone()
        .or_else(|| project.assets.first().map(|r| r.name.clone()));
    let mut chosen: Option<(String, Vec<u8>)> = None;
    for resource in &project.assets {
        let entry_name = asset_entry(resource);
        let buf = match archive.by_name(&entry_name) {
            Ok(mut entry) => {
                let what = format!("项目资产 {}", resource.name);
                read_entry_limited(&mut entry, MAX_ASSET_BYTES, &what)?
            }
            Err(_) => {
                return Err(Error::InvalidData(format!(
                    "项目资产缺失: {entry_name}（{}）",
                    resource.name
                )))
            }
        };
        let actual = sha256_hex(&buf);
        if actual != resource.sha256 {
            return Err(Error::InvalidData(format!(
                "项目资产 sha256 校验失败：{}（期望 {}，实际 {}）",
                resource.name, resource.sha256, actual
            )));
        }
        if chosen.is_none() || target.as_deref() == Some(resource.name.as_str()) {
            chosen = Some((resource.name.clone(), buf));
            if target.as_deref() == Some(resource.name.as_str()) {
                break;
            }
        }
    }
    if let Some((name, data)) = chosen {
        project.tabs.file_name = Some(name);
        project.tabs.file_data = Some(data);
    }
    if project.tabs.file_path.is_empty() {
        project.tabs.file_path = project
            .source_paths
            .get("file")
            .cloned()
            .unwrap_or_default();
    }
    Ok(project)
}

/// 项目保存、自动保存与最近打开列表（数据目录下 `autosave.wmp` / `recent.json`）。
#[derive(Debug, Clone)]
pub struct ProjectService {
    data_dir: PathBuf,
}

impl ProjectService {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    /// 默认数据目录：可用环境变量 `WM_DATA_DIR` 覆盖；否则取平台用户数据目录。
    pub fn default_data_dir() -> PathBuf {
        if let Ok(dir) = std::env::var("WM_DATA_DIR") {
            if !dir.trim().is_empty() {
                return PathBuf::from(dir);
            }
        }
        if let Ok(appdata) = std::env::var("APPDATA") {
            if !appdata.trim().is_empty() {
                return PathBuf::from(appdata).join("writing-machine");
            }
        }
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.trim().is_empty() {
                return PathBuf::from(xdg).join("writing-machine");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                return PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("writing-machine");
            }
        }
        std::env::temp_dir().join("writing-machine")
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    fn recent_store(&self) -> JsonStore {
        JsonStore::new(&self.data_dir)
    }

    /// 保存项目到 `path`（原子写入：先写 `.tmp` 再重命名）。
    pub fn save(project: &Project, path: &Path) -> Result<()> {
        let bytes = encode_project(project)?;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut tmp = path.as_os_str().to_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, &bytes)
            .map_err(|e| Error::Storage(format!("写入项目 {} 失败: {e}", path.display())))?;
        std::fs::rename(&tmp, path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            Error::Storage(format!("保存项目 {} 失败: {e}", path.display()))
        })
    }

    /// 读取项目文件。
    pub fn load(path: &Path) -> Result<Project> {
        let bytes = std::fs::read(path)
            .map_err(|e| Error::Storage(format!("读取项目 {} 失败: {e}", path.display())))?;
        decode_project(&bytes)
    }

    pub fn autosave_path(&self) -> PathBuf {
        self.data_dir.join(AUTOSAVE_FILE)
    }

    /// 写入自动保存文件。
    pub fn save_autosave(&self, project: &Project) -> Result<()> {
        Self::save(project, &self.autosave_path())
    }

    pub fn has_autosave(&self) -> bool {
        self.autosave_path().is_file()
    }

    /// 存在则读取自动保存（不改动文件）。
    pub fn load_autosave(&self) -> Result<Option<Project>> {
        if !self.has_autosave() {
            return Ok(None);
        }
        Self::load(&self.autosave_path()).map(Some)
    }

    /// 取出自动保存：读取成功后删除文件；读取失败时保留文件并返回错误。
    pub fn take_autosave(&self) -> Result<Option<Project>> {
        let loaded = self.load_autosave()?;
        if loaded.is_some() {
            self.clear_autosave();
        }
        Ok(loaded)
    }

    /// 清空自动保存。
    pub fn clear_autosave(&self) {
        let _ = std::fs::remove_file(self.autosave_path());
    }

    /// 记住的字库目录（`font_dir.json`）；未记住或内容为空返回 `None`。
    pub fn load_font_dir(&self) -> Option<PathBuf> {
        let stored: Option<String> = self.recent_store().load(FONT_DIR_FILE).ok().flatten();
        stored
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
    }

    /// 记住字库目录（下次启动优先探测）。
    pub fn save_font_dir(&self, dir: &Path) -> Result<()> {
        self.recent_store()
            .save(FONT_DIR_FILE, &dir.to_string_lossy().into_owned())
    }

    /// 清除记住的字库目录。
    pub fn clear_font_dir(&self) {
        let _ = std::fs::remove_file(self.data_dir.join(format!("{FONT_DIR_FILE}.json")));
    }

    /// 最近打开列表：剔除已失效路径、去重、最多 [`RECENT_LIMIT`] 条。
    pub fn recent(&self) -> Vec<PathBuf> {
        let stored: Vec<String> = self
            .recent_store()
            .load("recent")
            .ok()
            .flatten()
            .unwrap_or_default();
        let mut out: Vec<PathBuf> = Vec::new();
        let mut pruned = false;
        for item in stored {
            if item.trim().is_empty() {
                pruned = true;
                continue;
            }
            let path = PathBuf::from(item);
            if !path.is_file() {
                pruned = true;
                continue;
            }
            if !out.contains(&path) {
                out.push(path);
            }
        }
        if out.len() > RECENT_LIMIT {
            out.truncate(RECENT_LIMIT);
            pruned = true;
        }
        if pruned {
            let _ = self.write_recent(&out);
        }
        out
    }

    /// 把 `path` 置顶写入最近打开列表。
    pub fn add_recent(&self, path: &Path) -> Result<()> {
        let mut list = self.recent();
        list.retain(|p| p != path);
        list.insert(0, path.to_path_buf());
        list.truncate(RECENT_LIMIT);
        self.write_recent(&list)
    }

    fn write_recent(&self, list: &[PathBuf]) -> Result<()> {
        let items: Vec<String> = list
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        self.recent_store().save("recent", &items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use wm_core::{PenMode, ScanMode};
    use wm_layout::{Indent, IndentKind, TextItem};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, AtomicOrdering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "wm-project-test-{}-{}-{}",
            std::process::id(),
            n,
            tag
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建测试目录");
        dir
    }

    fn sample_project() -> Project {
        let edge = EdgeParams {
            threshold: 0.42,
            denoise: 17,
            thin: true,
            thin_threshold: 120,
            ..Default::default()
        };
        let thinning = ThinningParams {
            smooth: 3.0,
            simplify: 0.75,
            gray_threshold: 140,
        };
        let squiggle = SquiggleParams {
            lines_per_mm: 4.5,
            strength: 6.0,
            detail: 2.0,
            smooth: 42.0,
            brightness_min: 30,
            brightness_max: 220,
        };
        let lines = LinesParams {
            tool_size: 2.5,
            gray_threshold: 160,
            scan_mode: ScanMode::Vertical,
        };
        let template = CopyTemplate {
            vertical: false,
            background_alpha: 0.35,
            items: vec![
                TextItem {
                    text: "文本框一".into(),
                    x: 15.0,
                    y: 20.0,
                    w: 120.0,
                    h: 40.0,
                    font_size: 85.0,
                    line_height: 1.3,
                    align: Align::Left,
                    indent: Indent {
                        kind: IndentKind::FirstLine,
                        value: 4.0,
                        left: 2.0,
                        right: 3.0,
                    },
                    ..Default::default()
                },
                TextItem {
                    text: "文本框二".into(),
                    y: 80.0,
                    indent: Indent {
                        kind: IndentKind::Hanging,
                        value: 2.0,
                        left: 1.0,
                        right: 1.0,
                    },
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let tabs = ProjectTabState {
            text: "项目往返测试\n第二行".to_string(),
            font_size: 77.0,
            line_height: 1.6,
            spacing: 2.5,
            align: Align::Right,
            first_indent: 6.0,
            hang_indent: 3.0,
            page_w: 180.0,
            page_h: 260.0,
            margin_left: 12.0,
            margin_right: 13.0,
            margin_top: 14.0,
            margin_bottom: 15.0,
            grid_rows: 7,
            grid_cols: 9,
            grid_row_gap: 4.5,
            grid_col_gap: 1.5,
            grid_font_size: 88.0,
            template,
            tpl_sel: 1,
            edge,
            thinning,
            squiggle,
            lines,
            max_size: 3200,
            simplify: 0.4,
            curve_fit: true,
            file_name: Some("示例 图纸.svg".to_string()),
            file_data: Some(b"<svg>asset-bytes</svg>".to_vec()),
            file_path: "C:/tmp/示例 图纸.svg".to_string(),
        };

        let mut workspace = Workspace::from_defaults(&wm_storage::Defaults::builtin());
        workspace.settings.feed_rate = 1234;
        workspace.profile.name = "我的写字机".into();
        workspace.profile.firmware = Firmware::Kat;
        workspace.profile.pen_mode = PenMode::Stepper;
        workspace.profile.limits.width = 300.0;
        workspace.profile.limits.height = 400.0;
        workspace.profile.limits.max_feed_rate = 5000;

        Project {
            version: PROJECT_VERSION,
            tab: TabId::Svg,
            tabs,
            selected_font: Some("测试字库".into()),
            font_fallback: true,
            firmware: Firmware::Kat,
            workspace,
            source_paths: BTreeMap::from([("file".to_string(), "C:/tmp/示例 图纸.svg".into())]),
            assets: Vec::new(),
        }
    }

    #[test]
    fn project_roundtrip_preserves_all_tabs_and_embedded_asset() {
        let dir = temp_dir("roundtrip");
        let path = dir.join("往返 项目.wmp");
        let project = sample_project();
        let bytes = encode_project(&project).expect("编码项目");
        std::fs::write(&path, &bytes).expect("写入");
        let loaded = ProjectService::load(&path).expect("解码项目");

        assert_eq!(loaded.version, PROJECT_VERSION);
        assert_eq!(loaded.tab, TabId::Svg);
        assert_eq!(
            loaded.tabs, project.tabs,
            "十个标签页参数/模板/资产应完全一致"
        );
        assert_eq!(
            loaded.tabs.file_data.as_deref(),
            Some(b"<svg>asset-bytes</svg>".as_slice())
        );
        assert_eq!(loaded.tabs.file_name.as_deref(), Some("示例 图纸.svg"));
        assert_eq!(loaded.tabs.file_path, "C:/tmp/示例 图纸.svg");
        assert_eq!(loaded.selected_font.as_deref(), Some("测试字库"));
        assert!(loaded.font_fallback);
        assert_eq!(loaded.firmware, Firmware::Kat);
        assert_eq!(loaded.workspace, project.workspace);
        assert_eq!(loaded.workspace.profile.limits.width, 300.0);
        assert_eq!(
            loaded.source_paths.get("file").map(String::as_str),
            Some("C:/tmp/示例 图纸.svg")
        );
        assert_eq!(loaded.assets.len(), 1);
        let expected_sha = sha256_hex(b"<svg>asset-bytes</svg>");
        assert_eq!(loaded.assets[0].sha256, expected_sha);
        assert_eq!(
            asset_entry(&loaded.assets[0]),
            format!("assets/{}_示例 图纸.svg", &expected_sha[..16])
        );

        // zip 内确实含 project.json 与 assets/<sha16>_<name>
        let mut zip = zip::ZipArchive::new(Cursor::new(&bytes)).expect("读取 zip");
        assert!(zip.by_name("project.json").is_ok());
        assert!(zip
            .by_name(&format!("assets/{}_示例 图纸.svg", &expected_sha[..16]))
            .is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_json_missing_fields_fall_back_to_defaults() {
        // 旧版/精简的 project.json：只写了 tab 与少量参数，其余字段应回落默认值
        let legacy =
            r#"{"version":1,"tab":"grid","tabs":{"text":"旧项目","font_size":80.0,"grid_rows":5}}"#;
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();
            zip.start_file("project.json", opts).unwrap();
            zip.write_all(legacy.as_bytes()).unwrap();
            zip.finish().unwrap();
        }
        let project = decode_project(cursor.get_ref()).expect("解析旧 JSON");
        let defaults = ProjectTabState::default();
        assert_eq!(project.tab, TabId::Grid);
        assert_eq!(project.tabs.text, "旧项目");
        assert_eq!(project.tabs.font_size, 80.0);
        assert_eq!(project.tabs.grid_rows, 5);
        // 缺失字段回落默认
        assert_eq!(project.tabs.line_height, defaults.line_height);
        assert_eq!(project.tabs.grid_cols, defaults.grid_cols);
        assert_eq!(project.tabs.template, defaults.template);
        assert_eq!(project.tabs.edge, defaults.edge);
        assert_eq!(project.tabs.file_data, None);
        assert_eq!(project.selected_font, None);
        assert!(!project.font_fallback);
        assert_eq!(project.firmware, Firmware::Grbl);
        assert_eq!(project.workspace, Workspace::default());
        assert!(project.assets.is_empty());

        // 完全空对象也应回落默认
        let empty = decode_project(&{
            let mut c = Cursor::new(Vec::new());
            {
                let mut zip = zip::ZipWriter::new(&mut c);
                let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();
                zip.start_file("project.json", opts).unwrap();
                zip.write_all(b"{}").unwrap();
                zip.finish().unwrap();
            }
            c.into_inner()
        })
        .expect("空 JSON 回落默认");
        assert_eq!(empty.version, PROJECT_VERSION);
        assert_eq!(empty.tab, TabId::Note);
        assert_eq!(empty.tabs, ProjectTabState::default());
    }

    #[test]
    fn tampered_asset_reports_readable_error() {
        let project = sample_project();
        let bytes = encode_project(&project).expect("编码项目");
        let sha = sha256_hex(b"<svg>asset-bytes</svg>");
        let entry = format!("assets/{}_示例 图纸.svg", &sha[..16]);

        // 用被篡改的资产字节重新打包（保留原 project.json）
        let mut src = zip::ZipArchive::new(Cursor::new(&bytes)).unwrap();
        let mut manifest = Vec::new();
        src.by_name("project.json")
            .unwrap()
            .read_to_end(&mut manifest)
            .unwrap();
        let mut forged = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut forged);
            let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();
            zip.start_file("project.json", opts).unwrap();
            zip.write_all(&manifest).unwrap();
            zip.start_file(&entry, opts).unwrap();
            zip.write_all(b"<svg>tampered!!!!</svg>").unwrap();
            zip.finish().unwrap();
        }
        let err = decode_project(forged.get_ref()).expect_err("篡改资产应失败");
        let message = err.to_string();
        assert!(
            message.contains("sha256 校验失败"),
            "错误信息应可读：{message}"
        );
        assert!(message.contains("示例 图纸.svg"), "应指明资产：{message}");
        assert!(message.contains(&sha), "应给出期望值：{message}");

        // 缺少资产条目也给出可读错误
        let mut missing = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut missing);
            let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();
            zip.start_file("project.json", opts).unwrap();
            zip.write_all(&manifest).unwrap();
            zip.finish().unwrap();
        }
        let err = decode_project(missing.get_ref()).expect_err("缺资产应失败");
        assert!(err.to_string().contains("项目资产缺失"));
    }

    #[test]
    fn oversized_manifest_and_asset_list_are_rejected() {
        // 超过上限的 project.json：按声明大小直接拒绝
        let huge = vec![b' '; (MAX_MANIFEST_BYTES + 1) as usize];
        let mut c = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut c);
            let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();
            zip.start_file("project.json", opts).unwrap();
            zip.write_all(&huge).unwrap();
            zip.finish().unwrap();
        }
        let err = decode_project(c.get_ref()).expect_err("超大清单应被拒绝");
        assert!(err.to_string().contains("过大"), "{err}");

        // 资产条目数量超限：在读取任何资产前拒绝
        let mut project = sample_project();
        project.tabs.file_data = None;
        project.assets = (0..=MAX_ASSETS)
            .map(|i| ProjectResource {
                name: format!("a{i}.png"),
                sha256: "0".repeat(64),
                bytes: Vec::new(),
            })
            .collect();
        let manifest = serde_json::to_vec(&project).unwrap();
        let mut c = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut c);
            let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();
            zip.start_file("project.json", opts).unwrap();
            zip.write_all(&manifest).unwrap();
            zip.finish().unwrap();
        }
        let err = decode_project(c.get_ref()).expect_err("资产过多应被拒绝");
        assert!(err.to_string().contains("资产条目过多"), "{err}");
    }

    #[test]
    fn future_version_and_non_zip_are_rejected() {
        let err = decode_project(b"not a zip").expect_err("非 zip 应失败");
        assert!(err.to_string().contains("不是有效的项目文件"));

        let mut c = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut c);
            let opts: zip::write::FileOptions<'_, ()> = zip::write::FileOptions::default();
            zip.start_file("project.json", opts).unwrap();
            zip.write_all(br#"{"version":99}"#).unwrap();
            zip.finish().unwrap();
        }
        let err = decode_project(c.get_ref()).expect_err("高版本应失败");
        let message = err.to_string();
        assert!(
            message.contains("版本 99") && message.contains("请升级软件"),
            "{message}"
        );
    }

    #[test]
    fn autosave_save_take_and_clear() {
        let dir = temp_dir("autosave");
        let service = ProjectService::new(&dir);
        assert!(!service.has_autosave());
        assert_eq!(service.load_autosave().unwrap(), None);
        assert_eq!(service.take_autosave().unwrap(), None);

        let mut project = sample_project();
        project.tab = TabId::Edge;
        project.tabs.file_name = Some("图.png".into());
        project.tabs.file_data = Some(vec![1, 2, 3, 4, 5]);
        service.save_autosave(&project).expect("写入自动保存");
        assert!(service.has_autosave());
        assert_eq!(service.autosave_path(), dir.join(AUTOSAVE_FILE));

        // load 不删除；take 读取后删除
        let peek = service.load_autosave().unwrap().expect("存在自动保存");
        assert_eq!(peek.tab, TabId::Edge);
        assert_eq!(
            peek.tabs.file_data.as_deref(),
            Some([1u8, 2, 3, 4, 5].as_slice())
        );
        assert_eq!(peek.tabs, project.tabs);
        assert!(service.has_autosave());

        let taken = service.take_autosave().unwrap().expect("取出自动保存");
        assert_eq!(taken.tabs, project.tabs);
        assert!(!service.has_autosave());
        assert_eq!(service.take_autosave().unwrap(), None);

        service.save_autosave(&project).unwrap();
        service.clear_autosave();
        assert!(!service.has_autosave());

        // 损坏的自动保存：返回错误且不静默删除
        std::fs::write(service.autosave_path(), b"corrupted").unwrap();
        assert!(service.take_autosave().is_err());
        assert!(service.has_autosave());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_list_dedups_caps_and_prunes_missing() {
        let dir = temp_dir("recent");
        let data = dir.join("data");
        let service = ProjectService::new(&data);
        assert!(service.recent().is_empty());

        let files_dir = dir.join("projects");
        std::fs::create_dir_all(&files_dir).unwrap();
        let mut paths = Vec::new();
        for i in 0..12 {
            let p = files_dir.join(format!("项目{i}.wmp"));
            std::fs::write(&p, b"x").unwrap();
            service.add_recent(&p).unwrap();
            paths.push(p);
        }
        let recent = service.recent();
        assert_eq!(recent.len(), RECENT_LIMIT);
        // 最新在前，最旧的 2 条被截断
        assert_eq!(recent[0], paths[11]);
        assert_eq!(recent[9], paths[2]);

        // 重复打开已存在项目：置顶且不重复
        service.add_recent(&paths[5]).unwrap();
        let recent = service.recent();
        assert_eq!(recent.len(), RECENT_LIMIT);
        assert_eq!(recent[0], paths[5]);
        assert_eq!(recent.iter().filter(|p| **p == paths[5]).count(), 1);

        // 文件被删除后自动剔除，并回写 recent.json
        std::fs::remove_file(&paths[5]).unwrap();
        let recent = service.recent();
        assert!(!recent.contains(&paths[5]));
        assert_eq!(recent.len(), RECENT_LIMIT - 1);
        let stored: Vec<String> = JsonStore::new(&data).load("recent").unwrap().unwrap();
        assert_eq!(stored.len(), recent.len());
        assert!(!stored.iter().any(|s| s.ends_with("项目5.wmp")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remembered_font_dir_roundtrip_and_clear() {
        let dir = temp_dir("fontdir");
        let data = dir.join("data");
        let service = ProjectService::new(&data);
        assert_eq!(service.load_font_dir(), None);

        let fonts = dir.join("gcodeFonts");
        std::fs::create_dir_all(&fonts).unwrap();
        service.save_font_dir(&fonts).unwrap();
        assert_eq!(service.load_font_dir().as_deref(), Some(fonts.as_path()));
        assert!(data.join("font_dir.json").is_file());

        // 空字符串视为未记住
        JsonStore::new(&data)
            .save(FONT_DIR_FILE, &"   ".to_string())
            .unwrap();
        assert_eq!(service.load_font_dir(), None);

        service.save_font_dir(&fonts).unwrap();
        service.clear_font_dir();
        assert_eq!(service.load_font_dir(), None);
        assert!(!data.join("font_dir.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tab_state_job_roundtrip_after_serde() {
        // TabState 迁入 wm-app 后仍能正常构造作业（文字 / 图像缺文件 / 矢量）
        let project = sample_project();
        let tabs = &project.tabs;
        assert!(
            matches!(tabs.job(TabId::Note, false), Job::Layout(LayoutParams::Text(_), SourceInput::Text(t)) if t == tabs.text)
        );
        assert!(matches!(
            tabs.job(TabId::Font, true),
            Job::Layout(LayoutParams::FontText(_), _)
        ));
        assert!(matches!(
            tabs.job(TabId::Grid, false),
            Job::Layout(LayoutParams::Grid(_), _)
        ));
        assert!(matches!(tabs.job(TabId::Template, false), Job::Template(_)));
        assert!(
            matches!(tabs.job(TabId::Svg, false), Job::Layout(LayoutParams::Vector(_), SourceInput::Bytes { data, .. }) if data == b"<svg>asset-bytes</svg>")
        );

        let empty = ProjectTabState::default();
        assert!(matches!(empty.job(TabId::Edge, false), Job::Missing(msg) if msg.contains("图像")));
        assert!(
            matches!(empty.job(TabId::Dxf, false), Job::Missing(msg) if msg.contains("SVG/DXF"))
        );

        assert!(TabId::Edge.needs_file());
        assert!(!TabId::Note.needs_file());
        assert!(TabId::Svg.is_vector());
        assert!(!TabId::Lines.is_vector());
        assert_eq!(TabId::ALL.len(), 10);
    }
}
