//! `wm` 命令行（替代原启动器与 `shptool` / `gfonttool` / `oldtool`）。
//!
//! 子命令：
//! - `version` / `help`
//! - `fonts <dir>`：列出字库目录中的 `.gfont`（标题、名称、字形数、版本、文件）
//! - `gcode <输入> -o <out.gcode>`：文本 → 排版 → G-code（支持四个固件方言）
//! - `render <输入> -o <out.png>`：文本 → 排版 → PNG 预览
//! - `sim [文件] --firmware grbl|marlin|kat|ebb`：把命令逐行喂给协议仿真器并打印应答
//! - `send <file.gcode> --port COM7`：经真实串口下发（需 `--features serial` 构建）
//! - `selfcheck [--runtime-dir DIR]`：资源与功能自检

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use wm_app::AppService;
use wm_core::{
    Align, Artwork, EdgeParams, Firmware, GridParams, ImageMode, ImageParams, LayoutParams,
    LinesParams, PageTemplate, SourceInput, SquiggleParams, TableParams, TextParams,
    ThinningParams, VectorParams,
};
use wm_font::FontLibrary;
use wm_layout::CopyTemplate;
use wm_machine::testing::MockTransport;
use wm_machine::Transport;
use wm_storage::Defaults;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_help() {
    println!(
        "writing-machine ({VERSION})

用法:
  wm version                                        显示版本
  wm fonts <dir>                                    列出字库目录中的 .gfont
  wm gcode <输入> -o <out.gcode> [选项]             生成 G-code
  wm render <输入> -o <out.png> [选项]              渲染 PNG 预览
  wm sim [文件] [--firmware grbl]                   用协议仿真器逐行应答（验证命令文本）
  wm send <file.gcode> --port COM7 [--baud 115200]  经串口下发（需 --features serial 构建）
  wm selfcheck [--runtime-dir DIR]                  资源与功能自检
  wm help                                           显示帮助

输入:
  文件路径 | `-` 从标准输入读取 | 其它字符串按字面文本处理
  按扩展名自动选择模式：png/jpg/bmp/gif/tif/webp→图像，svg/dxf→矢量，
  docx/xlsx→表格（仅红字），其余→文字。也可用下方标志显式指定。

排版选项（gcode / render 共用）:
  --font-dir DIR        字库目录（默认自动查找 ./gcodeFonts、runtime/gcodeFonts）
  --font NAME           指定字库（名称 / 标题 / 文件名片段）
  --font-text           使用字库回退模式（FontText：逐字找可用字库）
  --page WxH            页面尺寸 mm（默认 209x296）
  --left/--right/--top/--bottom MM   页边距（默认 31.8/31.8/25.4/25.4）
  --font-size PCT       字号百分比（默认 95）
  --line-height K       行高倍率（1.0 ≈ 10mm 行高，默认 1.0）
  --spacing MM          字间距 mm（默认 0）
  --align left|center|right|disperse 行对齐（默认 center）
  --first-indent MM / --hang-indent MM   首行 / 悬挂缩进

模式选项（显式覆盖自动检测）:
  --grid                格子排版：--rows N --cols N --row-gap MM --col-gap MM
  --table               表格排版：--cell-gap MM --no-grid --bg-alpha K
  --image-mode MODE     图像矢量化：edge|thinning|squiggle|lines
                        edge: --threshold 0..1 --turd N --thin --thin-thr 0..255
                        thinning: --smooth N --simplify PX --thin 0..255
                        squiggle: --lines-per-mm N --strength PX --detail PX --smooth PX --min/--max 0..255
                        lines: --lines-per-mm N --thin 0..255 --scan-mode horizontal|vertical|contour
                        共用: --max-size PX
  --vector              矢量导入：--simplify MM --curve-fit
  --template FILE       誊写模板 JSON（多文本框 + 缩进）

机器选项:
  --defaults FILE       读取 default.properties（默认自动查找 runtime/default.properties，否则内置默认）
  --firmware grbl|marlin|kat|ebb     覆盖固件方言
  --feed N / --jog N    覆盖走线 / 点动速度（mm/min）
  --start-gcode CODE / --end-gcode CODE   自定义起止代码（`;` 分隔多条）

render 选项:
  --width PX / --height PX           输出图尺寸（默认 900x1200）"
    );
}

/// 解析命令行：`--key value` / `--key=value` / `--flag`（布尔）。
fn parse_args(args: &[String]) -> Result<(HashMap<String, String>, Vec<String>), String> {
    // 注意："thin" 不是纯布尔：edge 模式当开关，thinning/lines 模式需要 0..255 数值，
    // 因此走通用值路径（裸 --thin 在末尾时取值 "true"，edge 的 contains_key 仍可用）。
    const BOOL_FLAGS: &[&str] = &[
        "font-text",
        "help",
        "grid",
        "table",
        "vector",
        "no-grid",
        "curve-fit",
    ];
    let mut opts = HashMap::new();
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        // 短选项：-o/--output 输出路径，-h，-V
        if arg == "-o" || arg == "--output" {
            let Some(value) = args.get(i + 1) else {
                return Err(format!("{arg} 缺少输出路径（用法：{arg} <文件>）"));
            };
            opts.insert("o".to_string(), value.clone());
            i += 2;
            continue;
        }
        if arg == "-h" {
            opts.insert("help".to_string(), "true".to_string());
            i += 1;
            continue;
        }
        if arg == "-V" {
            positional.insert(0, "--version".to_string());
            i += 1;
            continue;
        }
        if let Some(rest) = arg.strip_prefix("--") {
            if let Some((k, v)) = rest.split_once('=') {
                opts.insert(k.to_string(), v.to_string());
            } else if BOOL_FLAGS.contains(&rest) {
                opts.insert(rest.to_string(), "true".to_string());
            } else if i + 1 < args.len() && !args[i + 1].starts_with("--") {
                opts.insert(rest.to_string(), args[i + 1].clone());
                i += 1;
            } else {
                opts.insert(rest.to_string(), "true".to_string());
            }
        } else {
            positional.push(arg.clone());
        }
        i += 1;
    }
    Ok((opts, positional))
}

fn first_existing(candidates: &[PathBuf]) -> Option<PathBuf> {
    candidates.iter().find(|p| p.exists()).cloned()
}

/// 默认值：`--defaults` 优先；否则自动查找 `runtime/default.properties`；再否则内置默认。
fn load_defaults(opts: &HashMap<String, String>) -> Defaults {
    if let Some(path) = opts.get("defaults") {
        match Defaults::load(Path::new(path)) {
            Ok(d) => return d,
            Err(e) => eprintln!("wm: 读取默认值 {path} 失败（改用内置默认）: {e}"),
        }
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let mut candidates = vec![
        PathBuf::from("runtime/default.properties"),
        PathBuf::from("default.properties"),
        PathBuf::from("../runtime/default.properties"),
    ];
    if let Some(dir) = exe_dir {
        candidates.push(dir.join("runtime/default.properties"));
        candidates.push(dir.join("../../../runtime/default.properties"));
    }
    match first_existing(&candidates) {
        Some(path) => Defaults::load(&path).unwrap_or_else(|_| Defaults::builtin()),
        None => Defaults::builtin(),
    }
}

fn find_font_dir(opts: &HashMap<String, String>) -> Option<PathBuf> {
    if let Some(dir) = opts.get("font-dir") {
        let p = PathBuf::from(dir);
        return if p.is_dir() { Some(p) } else { None };
    }
    // 环境变量 WM_FONT_DIR 优先于自动探测（便于脚本/安装包指定字库位置）
    if let Ok(dir) = std::env::var("WM_FONT_DIR") {
        let dir = dir.trim();
        if !dir.is_empty() {
            let p = PathBuf::from(dir);
            if p.is_dir() {
                return Some(p);
            }
        }
    }
    // GUI 记住的字库目录（数据目录 font_dir.json）
    let remembered =
        wm_app::ProjectService::new(wm_app::ProjectService::default_data_dir()).load_font_dir();
    if let Some(dir) = remembered {
        if dir.is_dir() {
            return Some(dir);
        }
    }
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let mut candidates = vec![
        PathBuf::from("gcodeFonts"),
        PathBuf::from("fonts"),
        PathBuf::from("runtime/gcodeFonts"),
        PathBuf::from("../gcodeFonts"),
        PathBuf::from("../runtime/gcodeFonts"),
    ];
    if let Some(dir) = exe_dir {
        candidates.push(dir.join("gcodeFonts"));
        candidates.push(dir.join("../../../runtime/gcodeFonts"));
    }
    first_existing(&candidates)
}

fn parse_align(text: &str) -> Align {
    match text.trim().to_ascii_lowercase().as_str() {
        "left" => Align::Left,
        "right" => Align::Right,
        "disperse" => Align::Disperse,
        _ => Align::Center,
    }
}

fn parse_firmware(text: &str) -> Result<Firmware, String> {
    Firmware::parse(text)
        .ok_or_else(|| format!("未知固件 `{text}`（可选 grbl / marlin / kat / ebb）"))
}

/// 组装应用与排版参数。
fn build_app(opts: &HashMap<String, String>) -> Result<(AppService, PageTemplate), String> {
    let defaults = load_defaults(opts);
    let mut app = AppService::with_defaults(&defaults);

    if let Some(fw) = opts.get("firmware") {
        let firmware = parse_firmware(fw)?;
        let name = app.workspace.profile.name.clone();
        let mut profile = wm_core::MachineProfile::for_firmware(firmware);
        profile.name = name;
        profile.feed_rate = app.workspace.profile.feed_rate;
        profile.jog_speed = app.workspace.profile.jog_speed;
        profile.tool_on_delay = app.workspace.profile.tool_on_delay;
        profile.tool_off_delay = app.workspace.profile.tool_off_delay;
        app.workspace.profile = profile;
    }
    if let Some(feed) = opts.get("feed") {
        let v: u32 = feed
            .parse()
            .map_err(|_| format!("--feed 需要整数: {feed}"))?;
        if v == 0 {
            return Err("--feed 必须大于 0（mm/min）".to_string());
        }
        app.workspace.profile.feed_rate = v;
        app.workspace.settings.feed_rate = v;
    }
    if let Some(jog) = opts.get("jog") {
        let v: u32 = jog.parse().map_err(|_| format!("--jog 需要整数: {jog}"))?;
        if v == 0 {
            return Err("--jog 必须大于 0（mm/min）".to_string());
        }
        app.workspace.profile.jog_speed = v;
        app.workspace.settings.jog_speed = v;
    }
    if let Some(code) = opts.get("start-gcode") {
        app.workspace.settings.start_gcode = code.clone();
    }
    if let Some(code) = opts.get("end-gcode") {
        app.workspace.settings.end_gcode = code.clone();
    }

    // 字库
    match find_font_dir(opts) {
        Some(dir) => {
            app.load_font_dir(&dir)
                .map_err(|e| format!("加载字库目录 {} 失败: {e}", dir.display()))?;
        }
        None => {
            if opts.contains_key("font-dir") {
                return Err(format!("--font-dir 指定的目录不存在: {}", opts["font-dir"]));
            }
        }
    }
    if let Some(name) = opts.get("font") {
        // 依次按 name、title、文件名片段匹配
        let library = &app.fonts;
        let matched = library
            .fonts
            .iter()
            .find(|f| f.name == *name || f.title == *name)
            .or_else(|| {
                library.fonts.iter().find(|f| {
                    f.path
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .and_then(|n| n.to_str())
                        .is_some_and(|file| file.contains(name.as_str()))
                })
            });
        match matched {
            Some(f) => app.font_name = Some(font_key(f)),
            None => return Err(format!("未找到字库 `{name}`（可用 `wm fonts <dir>` 查看）")),
        }
    }

    // 页面模板
    let mut template = PageTemplate::default();
    if let Some(page) = opts.get("page") {
        let (w, h) = page
            .split_once(['x', 'X', '*'])
            .ok_or_else(|| format!("--page 格式应为 WxH（如 209x296）: {page}"))?;
        template.width = w.parse().map_err(|_| format!("无效页宽: {w}"))?;
        template.height = h.parse().map_err(|_| format!("无效页高: {h}"))?;
    }
    let num = |key: &str, target: &mut f64| -> Result<(), String> {
        if let Some(v) = opts.get(key) {
            *target = v.parse().map_err(|_| format!("--{key} 需要数字: {v}"))?;
        }
        Ok(())
    };
    num("left", &mut template.left)?;
    num("right", &mut template.right)?;
    num("top", &mut template.top)?;
    num("bottom", &mut template.bottom)?;

    Ok((app, template))
}

/// CLI 作业：常规排版参数，或誊写模板。
enum CliJob {
    Layout(LayoutParams),
    Template(CopyTemplate),
}

/// 按显式标志或输入文件扩展名选择排版模式。
fn build_job(
    opts: &HashMap<String, String>,
    positional: &[String],
    template: PageTemplate,
) -> Result<CliJob, String> {
    if let Some(path) = opts.get("template") {
        let tpl = CopyTemplate::load(Path::new(path))
            .map_err(|e| format!("读取模板 {path} 失败: {e}"))?;
        return Ok(CliJob::Template(tpl));
    }

    let ext = positional
        .first()
        .map(|s| {
            Path::new(s)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase()
        })
        .unwrap_or_default();

    let numf = |key: &str, default: f32| -> Result<f32, String> {
        match opts.get(key) {
            Some(v) => v.parse().map_err(|_| format!("--{key} 需要数字: {v}")),
            None => Ok(default),
        }
    };
    let numu = |key: &str, default: u32| -> Result<u32, String> {
        match opts.get(key) {
            Some(v) => v.parse().map_err(|_| format!("--{key} 需要整数: {v}")),
            None => Ok(default),
        }
    };
    let numu8 = |key: &str, default: u8| -> Result<u8, String> {
        match opts.get(key) {
            Some(v) => v
                .parse()
                .map_err(|_| format!("--{key} 需要 0..255 整数: {v}")),
            None => Ok(default),
        }
    };

    // 显式模式标志优先
    if opts.contains_key("grid") {
        return Ok(CliJob::Layout(LayoutParams::Grid(GridParams {
            page: template,
            rows: numu("rows", 20)?,
            cols: numu("cols", 20)?,
            row_gap: numf("row-gap", 2.9)?,
            col_gap: numf("col-gap", 0.0)?,
            font_size: numf("font-size", 100.0)?,
        })));
    }
    if opts.contains_key("table") || matches!(ext.as_str(), "docx" | "xlsx") {
        return Ok(CliJob::Layout(LayoutParams::Table(TableParams {
            page: template,
            cell_gap: numf("cell-gap", 0.0)?,
            draw_grid: !opts.contains_key("no-grid"),
            background_alpha: numf("bg-alpha", 1.0)?,
            font_size: numf("font-size", 95.0)?,
            line_height: numf("line-height", 1.0)?,
            align: opts
                .get("align")
                .map(|s| parse_align(s))
                .unwrap_or(Align::Left),
        })));
    }
    if opts.contains_key("image-mode")
        || matches!(
            ext.as_str(),
            "png" | "jpg" | "jpeg" | "bmp" | "gif" | "tif" | "tiff" | "webp"
        )
    {
        let mode_name = opts.get("image-mode").map(|s| s.as_str()).unwrap_or("edge");
        let mode = match mode_name {
            "edge" => ImageMode::Edge(EdgeParams {
                denoise: numu("turd", 0)?,
                pdf_page: None,
                threshold: numf("threshold", 0.5)?,
                thin: opts.contains_key("thin"),
                thin_threshold: numu8("thin-thr", 127)?,
            }),
            "thinning" => ImageMode::Thinning(ThinningParams {
                smooth: numf("smooth", 2.0)?,
                simplify: numf("simplify", 0.015)?,
                gray_threshold: numu8("thin", 75)?,
            }),
            "squiggle" => ImageMode::Squiggle(SquiggleParams {
                lines_per_mm: numf("lines-per-mm", 2.0)?,
                strength: numf("strength", 6.0)?,
                detail: numf("detail", 1.475)?,
                smooth: numf("smooth", 130.5)?,
                brightness_min: numu8("min", 0)?,
                brightness_max: numu8("max", 255)?,
            }),
            "lines" => ImageMode::Lines(LinesParams {
                tool_size: numf("lines-per-mm", 3.0)?,
                scan_mode: match opts
                    .get("scan-mode")
                    .map(|s| s.as_str())
                    .unwrap_or("horizontal")
                {
                    "vertical" => wm_core::ScanMode::Vertical,
                    "contour" => wm_core::ScanMode::Contour,
                    _ => wm_core::ScanMode::Horizontal,
                },
                gray_threshold: numu8("thin", 153)?,
            }),
            other => {
                return Err(format!(
                    "未知 --image-mode `{other}`（edge/thinning/squiggle/lines）"
                ))
            }
        };
        return Ok(CliJob::Layout(LayoutParams::Image(ImageParams {
            page: template,
            max_size: numu("max-size", 4000)?,
            mode,
        })));
    }
    if opts.contains_key("vector") || matches!(ext.as_str(), "svg" | "dxf") {
        return Ok(CliJob::Layout(LayoutParams::Vector(VectorParams {
            page: template,
            simplify_tolerance: numf("simplify", 0.0)?,
            curve_fit: opts.contains_key("curve-fit"),
        })));
    }

    // 文字 / 字库回退
    let mut params = TextParams {
        page: template,
        font_size: numf("font-size", 95.0)?,
        line_height: numf("line-height", 1.0)?,
        letter_spacing: numf("spacing", 0.0)?,
        align: opts
            .get("align")
            .map(|s| parse_align(s))
            .unwrap_or(Align::Center),
        first_line_indent: numf("first-indent", 0.0)?,
        hanging_indent: numf("hang-indent", 0.0)?,
    };
    if let Some(v) = opts.get("font-size") {
        params.font_size = v
            .parse()
            .map_err(|_| format!("--font-size 需要数字: {v}"))?;
    }
    let layout = if opts.contains_key("font-text") {
        LayoutParams::FontText(params)
    } else {
        LayoutParams::Text(params)
    };
    Ok(CliJob::Layout(layout))
}

/// 构造输入：存在的文件 → `File`（图像/矢量/文档/文本通用）；`-`/缺省 → stdin 文本；否则字面文本。
fn build_input(positional: &[String]) -> Result<SourceInput, String> {
    match positional.first().map(String::as_str) {
        None | Some("-") => {
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| format!("读取标准输入失败: {e}"))?;
            Ok(SourceInput::Text(buf))
        }
        Some(arg) => {
            let path = Path::new(arg);
            if path.is_file() {
                Ok(SourceInput::File(path.to_path_buf()))
            } else {
                Ok(SourceInput::Text(arg.to_string()))
            }
        }
    }
}

/// 字库选择键：优先显示名（`title`，样本中唯一），为空时用文件名（不含扩展名）。
fn font_key(font: &wm_font::Gfont) -> String {
    if !font.title.is_empty() {
        return font.title.clone();
    }
    font.path
        .as_ref()
        .and_then(|p| p.file_stem())
        .and_then(|n| n.to_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| font.name.clone())
}

fn cmd_fonts(opts: &HashMap<String, String>, positional: &[String]) -> Result<(), String> {
    let dir = positional
        .first()
        .map(PathBuf::from)
        .or_else(|| opts.get("font-dir").map(PathBuf::from))
        .ok_or_else(|| "用法: wm fonts <dir>".to_string())?;
    let (library, report) = FontLibrary::scan_dir_reporting(&dir).map_err(|e| e.to_string())?;
    println!(
        "字库目录: {}（成功 {}，失败 {}）",
        dir.display(),
        library.len(),
        report.len()
    );
    for font in &library.fonts {
        let file = font
            .path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("-");
        println!(
            "  {:<10}\t{:<12}\t{} glyphs\tv{}\t{}",
            font.name,
            font.title,
            font.glyph_count(),
            font.version,
            file
        );
    }
    for (path, err) in &report {
        println!("  [跳过] {}: {err}", path.display());
    }
    Ok(())
}

fn cmd_gcode(opts: &HashMap<String, String>, positional: &[String]) -> Result<(), String> {
    let (mut app, template) = build_app(opts)?;
    let job = build_job(opts, positional, template)?;
    let input = build_input(positional)?;
    if app.fonts.is_empty() {
        eprintln!("wm: 未找到字库（用 --font-dir 指定 gcodeFonts 目录）");
    }
    let gcode = match job {
        CliJob::Layout(layout) => app
            .export_gcode(&input, &layout)
            .map_err(|e| format!("生成 G-code 失败: {e}"))?,
        CliJob::Template(tpl) => {
            let artwork = app
                .process_template(&tpl)
                .map_err(|e| format!("模板排版失败: {e}"))?;
            let text = app.export_artwork_gcode(&artwork);
            app.last_gcode = Some(text.clone());
            text
        }
    };
    let out = opts
        .get("o")
        .or_else(|| opts.get("output"))
        .cloned()
        .unwrap_or_else(|| "out.gcode".to_string());
    std::fs::write(&out, gcode.as_bytes()).map_err(|e| format!("写入 {out} 失败: {e}"))?;
    let artwork = app.artwork.as_ref().expect("export 成功必有 artwork");
    let actions = app.toolpath.as_ref().map(|t| t.actions.len()).unwrap_or(0);
    let lines = gcode.lines().count();
    println!(
        "已生成 {out}：固件 {}，{} 页 / {} 笔画，{} 个动作，{} 行，{} 字节",
        app.workspace.profile.firmware.as_str(),
        artwork.pages.len(),
        artwork.stroke_count(),
        actions,
        lines,
        gcode.len()
    );
    Ok(())
}

fn cmd_render(opts: &HashMap<String, String>, positional: &[String]) -> Result<(), String> {
    let (mut app, template) = build_app(opts)?;
    let job = build_job(opts, positional, template)?;
    let input = build_input(positional)?;
    let artwork = match job {
        CliJob::Layout(layout) => app
            .process(&input, &layout)
            .map_err(|e| format!("排版失败: {e}"))?,
        CliJob::Template(tpl) => app
            .process_template(&tpl)
            .map_err(|e| format!("模板排版失败: {e}"))?,
    };
    let width: u32 = opts
        .get("width")
        .map(|s| s.parse())
        .transpose()
        .map_err(|_| "--width 需要整数".to_string())?
        .unwrap_or(900);
    let height: u32 = opts
        .get("height")
        .map(|s| s.parse())
        .transpose()
        .map_err(|_| "--height 需要整数".to_string())?
        .unwrap_or(1200);
    let png = app
        .render_png(&artwork, width, height)
        .map_err(|e| format!("渲染失败: {e}"))?;
    let out = opts
        .get("o")
        .or_else(|| opts.get("output"))
        .cloned()
        .unwrap_or_else(|| "out.png".to_string());
    std::fs::write(&out, &png).map_err(|e| format!("写入 {out} 失败: {e}"))?;
    println!(
        "已生成 {out}：{}×{}，{} 页 / {} 笔画，{} 字节",
        width,
        height,
        artwork.pages.len(),
        artwork.stroke_count(),
        png.len()
    );
    Ok(())
}

fn cmd_sim(opts: &HashMap<String, String>, positional: &[String]) -> Result<(), String> {
    let firmware = opts
        .get("firmware")
        .map(|s| parse_firmware(s))
        .transpose()?
        .unwrap_or(Firmware::Grbl);
    let script = match positional.first() {
        Some(path) if Path::new(path).is_file() => {
            std::fs::read_to_string(path).map_err(|e| format!("读取 {path} 失败: {e}"))?
        }
        _ => {
            let mut buf = String::new();
            std::io::stdin()
                .read_to_string(&mut buf)
                .map_err(|e| format!("读取标准输入失败: {e}"))?;
            buf
        }
    };
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let mut transport: Box<dyn Transport> = match firmware {
            Firmware::Grbl => Box::new(MockTransport::grbl()),
            Firmware::Marlin => Box::new(MockTransport::marlin()),
            Firmware::Kat => Box::new(MockTransport::kat()),
            Firmware::Ebb => Box::new(MockTransport::ebb()),
        };
        let mut commands = 0usize;
        let mut responses = 0usize;
        for raw in script.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            println!(">>> {line}");
            transport
                .write_line(line)
                .await
                .map_err(|e| e.to_string())?;
            commands += 1;
            loop {
                match tokio::time::timeout(Duration::from_millis(20), transport.read_line()).await {
                    Ok(Ok(resp)) => {
                        println!("<<< {resp}");
                        responses += 1;
                    }
                    Ok(Err(e)) => return Err(format!("传输错误: {e}")),
                    Err(_) => break,
                }
            }
        }
        println!("仿真完成：{firmware:?} 应答 {responses} 行 / 命令 {commands} 条");
        Ok::<(), String>(())
    })
}

#[cfg(feature = "serial")]
fn cmd_send(opts: &HashMap<String, String>, positional: &[String]) -> Result<(), String> {
    use wm_app::event_channel;
    use wm_machine::SerialTransport;

    let file = positional
        .first()
        .ok_or_else(|| "用法: wm send <file.gcode> --port COM7 [--baud 115200]".to_string())?;
    let port = opts
        .get("port")
        .ok_or_else(|| "缺少 --port（如 COM7 或 /dev/ttyUSB0）".to_string())?;
    let (mut app, _layout) = build_app(opts)?;
    let baud: u32 = opts
        .get("baud")
        .map(|s| s.parse())
        .transpose()
        .map_err(|_| "--baud 需要整数".to_string())?
        .unwrap_or(app.workspace.profile.baud);
    let script = std::fs::read_to_string(file).map_err(|e| format!("读取 {file} 失败: {e}"))?;
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let transport =
            SerialTransport::open(port, baud).map_err(|e| format!("打开串口 {port} 失败: {e}"))?;
        let (tx, mut rx) = event_channel();
        let pump = tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                match event {
                    wm_machine::MachineEvent::CommandSent(l) => println!(">>> {l}"),
                    wm_machine::MachineEvent::Response(r) => println!("<<< {r}"),
                    wm_machine::MachineEvent::Progress { sent, total }
                        if sent % 50 == 0 || sent == total =>
                    {
                        println!("[进度] {sent}/{total}");
                    }
                    wm_machine::MachineEvent::JobFinished(outcome) => {
                        println!("[完成] {outcome:?}")
                    }
                    _ => {}
                }
            }
        });
        let info = app
            .connect(Box::new(transport), tx)
            .await
            .map_err(|e| e.to_string())?;
        println!("已连接：{} 版本 {:?}", info.firmware.as_str(), info.version);
        // 文件已是完整 G-code 程序：逐行原样发送（不走 run_job 的 begin/end 包装）
        for line in script.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            app.send_raw(line)
                .await
                .map_err(|e| format!("发送 `{line}` 失败: {e}"))?;
        }
        let _ = app.disconnect().await;
        let _ = pump.await;
        Ok::<(), String>(())
    })
}

#[cfg(not(feature = "serial"))]
fn cmd_send(_opts: &HashMap<String, String>, _positional: &[String]) -> Result<(), String> {
    Err("当前构建未启用真实串口支持；请用 `cargo build -p wm-cli --features serial` 重新构建，或先用 `wm sim` 通过内置仿真器验证。".to_string())
}

fn discover_runtime_dir(opts: &HashMap<String, String>) -> Option<PathBuf> {
    if let Some(dir) = opts.get("runtime-dir") {
        return Some(PathBuf::from(dir));
    }
    let candidates = vec![
        PathBuf::from("runtime"),
        PathBuf::from("../runtime"),
        PathBuf::from("../../runtime"),
    ];
    first_existing(&candidates)
}

fn cmd_selfcheck(opts: &HashMap<String, String>) -> i32 {
    let mut failures = 0usize;
    let mut report = |ok: bool, label: &str, detail: &str| {
        if ok {
            println!("[ok]   {label:<26} {detail}");
        } else {
            println!("[FAIL] {label:<26} {detail}");
            failures += 1;
        }
    };

    println!("== writing-machine selfcheck {} ==", VERSION);

    // 1) 默认值
    let runtime_dir = discover_runtime_dir(opts);
    let defaults_path = runtime_dir.as_ref().map(|d| d.join("default.properties"));
    let defaults = match defaults_path.as_ref().filter(|p| p.is_file()) {
        Some(path) => match Defaults::load(path) {
            Ok(d) => {
                report(true, "defaults", &format!("读取 {}", path.display()));
                d
            }
            Err(e) => {
                report(
                    false,
                    "defaults",
                    &format!("{} 解析失败: {e}（改用内置默认）", path.display()),
                );
                Defaults::builtin()
            }
        },
        None => {
            report(true, "defaults", "未找到 default.properties，使用内置默认");
            Defaults::builtin()
        }
    };
    let mut app = AppService::with_defaults(&defaults);
    report(
        app.workspace.profile.pen_up_pos == 12000 && app.workspace.settings.feed_rate == 1500,
        "defaults values",
        &format!(
            "固件={} pen_up={} pen_down={} feed={} jog={}",
            app.workspace.profile.firmware.as_str(),
            app.workspace.profile.pen_up_pos,
            app.workspace.profile.pen_down_pos,
            app.workspace.settings.feed_rate,
            app.workspace.settings.jog_speed
        ),
    );

    // 2) 字库
    let font_dir = find_font_dir(opts).or_else(|| {
        runtime_dir
            .as_ref()
            .map(|d| d.join("gcodeFonts"))
            .filter(|p| p.is_dir())
    });
    match &font_dir {
        Some(dir) => match FontLibrary::scan_dir_reporting(dir) {
            Ok((library, bad)) => {
                let total_glyphs: usize = library.fonts.iter().map(|f| f.glyph_count()).sum();
                report(
                    !library.is_empty(),
                    "fonts",
                    &format!(
                        "{}：成功 {} 个，损坏 {} 个，字形合计 {}",
                        dir.display(),
                        library.len(),
                        bad.len(),
                        total_glyphs
                    ),
                );
                app.set_fonts(library);
            }
            Err(e) => report(false, "fonts", &format!("扫描 {} 失败: {e}", dir.display())),
        },
        None => report(
            false,
            "fonts",
            "未找到 gcodeFonts 目录（可用 --runtime-dir 或 --font-dir 指定）",
        ),
    }

    // 3) 排版（选含「中」「文」的字库，找不到则任选第一个）
    let pick = app
        .fonts
        .fonts
        .iter()
        .find(|f| f.has_char('中') && f.has_char('文'))
        .or_else(|| app.fonts.fonts.iter().max_by_key(|f| f.glyph_count()));
    let sample_text: String = match pick {
        Some(font) => {
            app.font_name = Some(font_key(font));
            let mut sample = String::new();
            for candidate in ['中', '文', '字', 'A', '1'] {
                if font.has_char(candidate) {
                    sample.push(candidate);
                }
            }
            if sample.is_empty() {
                "中".to_string()
            } else {
                sample
            }
        }
        None => "中文".to_string(),
    };
    let params = TextParams::default();
    let layout = LayoutParams::FontText(params.clone());
    let artwork: Option<Artwork> =
        match app.process(&SourceInput::Text(sample_text.clone()), &layout) {
            Ok(a) => {
                report(
                    !a.is_empty(),
                    "layout",
                    &format!(
                        "文本「{sample_text}」→ {} 页 / {} 笔画",
                        a.pages.len(),
                        a.stroke_count()
                    ),
                );
                Some(a)
            }
            Err(e) => {
                report(false, "layout", &format!("排版失败: {e}"));
                None
            }
        };

    // 4) G-code 导出（四个固件）
    for fw in [
        Firmware::Grbl,
        Firmware::Marlin,
        Firmware::Kat,
        Firmware::Ebb,
    ] {
        let mut probe = AppService::with_defaults(&defaults);
        probe.workspace.profile = wm_core::MachineProfile::for_firmware(fw);
        probe.workspace.profile.feed_rate = defaults.get_i32("feed_rate", 1500).max(0) as u32;
        probe.workspace.profile.jog_speed = defaults.get_i32("jog_speed", 2500).max(0) as u32;
        probe.workspace.profile.pen_up_pos = defaults.get_i32("pen_up_pos", 12000);
        probe.workspace.profile.pen_down_pos = defaults.get_i32("pen_down_pos", 18000);
        probe.workspace.profile.tool_on_delay = defaults.get_f64("tool_on_delay", 0.2);
        probe.workspace.profile.tool_off_delay = defaults.get_f64("tool_off_delay", 0.2);
        probe.workspace.settings.feed_rate = probe.workspace.profile.feed_rate;
        probe.workspace.settings.jog_speed = probe.workspace.profile.jog_speed;
        probe.set_fonts(app.fonts.clone());
        probe.font_name = app.font_name.clone();
        if artwork.is_none() {
            probe.workspace = app.workspace.clone();
        }
        let label = format!("gcode:{}", fw.as_str());
        match probe.export_gcode(&SourceInput::Text(sample_text.clone()), &layout) {
            Ok(gcode) => {
                let ok = gcode.lines().count() > 4 && gcode.len() > 40;
                report(
                    ok,
                    &label,
                    &format!("{} 行 / {} 字节", gcode.lines().count(), gcode.len()),
                );
            }
            Err(e) => report(false, &label, &format!("导出失败: {e}")),
        }
    }

    // 5) 渲染
    if let Some(art) = &artwork {
        match app.render_png(art, 600, 800) {
            Ok(png) => {
                let ok = png.starts_with(b"\x89PNG\r\n\x1a\n");
                report(ok, "render png", &format!("{} 字节", png.len()));
            }
            Err(e) => report(false, "render png", &format!("渲染失败: {e}")),
        }
    } else {
        report(false, "render png", "无排版结果可渲染");
    }

    // 5b) M4/M5 功能自检（合成输入，无需外部文件）
    {
        let page = PageTemplate::default();
        // 格子排版
        let grid = LayoutParams::Grid(GridParams {
            page: page.clone(),
            rows: 4,
            cols: 4,
            ..Default::default()
        });
        match app.process(&SourceInput::Text(sample_text.clone()), &grid) {
            Ok(a) => report(
                !a.is_empty(),
                "grid",
                &format!(
                    "「{sample_text}」→ {} 页 / {} 笔画",
                    a.pages.len(),
                    a.stroke_count()
                ),
            ),
            Err(e) => report(false, "grid", &format!("失败: {e}")),
        }
        // 表格排版（TSV）
        let table = LayoutParams::Table(TableParams {
            page: page.clone(),
            draw_grid: true,
            ..Default::default()
        });
        match app.process(&SourceInput::Text("中\t文\n字\tA".into()), &table) {
            Ok(a) => report(
                !a.is_empty(),
                "table",
                &format!(
                    "2×2 表格 → {} 页 / {} 笔画",
                    a.pages.len(),
                    a.stroke_count()
                ),
            ),
            Err(e) => report(false, "table", &format!("失败: {e}")),
        }
        // 图像矢量化（内嵌 16×16 PNG，四模式）
        const PNG: &[u8] = &[
            137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 16, 0, 0, 0, 16,
            8, 0, 0, 0, 0, 58, 152, 160, 189, 0, 0, 0, 19, 73, 68, 65, 84, 120, 156, 99, 96, 32, 2,
            252, 71, 2, 67, 93, 128, 0, 0, 0, 57, 4, 143, 113, 63, 71, 76, 13, 0, 0, 0, 0, 73, 69,
            78, 68, 174, 66, 96, 130,
        ];
        for (name, mode) in [
            ("edge", ImageMode::Edge(EdgeParams::default())),
            ("thinning", ImageMode::Thinning(ThinningParams::default())),
            ("squiggle", ImageMode::Squiggle(SquiggleParams::default())),
            ("lines", ImageMode::Lines(LinesParams::default())),
        ] {
            let p = LayoutParams::Image(ImageParams {
                page: page.clone(),
                max_size: 4000,
                mode,
            });
            let label = format!("image:{name}");
            match app.process(
                &SourceInput::Bytes {
                    name: Some("t.png".into()),
                    data: PNG.to_vec(),
                },
                &p,
            ) {
                Ok(a) => report(!a.is_empty(), &label, &format!("{} 笔画", a.stroke_count())),
                Err(e) => report(false, &label, &format!("失败: {e}")),
            }
        }
        // 矢量导入（内嵌 SVG）
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="20mm" height="20mm"><path d="M0 0 L20 0 L20 20 L0 20 Z"/></svg>"#;
        let vec = LayoutParams::Vector(VectorParams {
            page: page.clone(),
            ..Default::default()
        });
        match app.process(
            &SourceInput::Bytes {
                name: Some("t.svg".into()),
                data: svg.to_vec(),
            },
            &vec,
        ) {
            Ok(a) => report(
                !a.is_empty(),
                "vector:svg",
                &format!("{} 笔画", a.stroke_count()),
            ),
            Err(e) => report(false, "vector:svg", &format!("失败: {e}")),
        }
    }

    // 6) 仿真器连接 + 下发
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            report(false, "simulator", &format!("无法创建异步运行时: {e}"));
            return finish_selfcheck(failures);
        }
    };
    rt.block_on(async {
        for fw in [
            Firmware::Grbl,
            Firmware::Marlin,
            Firmware::Ebb,
            Firmware::Kat,
        ] {
            let label = format!("sim:{}", fw.as_str());
            let mut probe = AppService::with_defaults(&defaults);
            probe.workspace.profile = wm_core::MachineProfile::for_firmware(fw);
            probe.workspace.profile.feed_rate = 1500;
            probe.workspace.profile.jog_speed = 2500;
            probe.workspace.settings.feed_rate = 1500;
            probe.workspace.settings.jog_speed = 2500;
            probe.set_fonts(app.fonts.clone());
            probe.font_name = app.font_name.clone();
            let (tx, mut rx) = wm_app::event_channel();
            let transport = match fw {
                Firmware::Grbl => MockTransport::grbl(),
                Firmware::Marlin => MockTransport::marlin(),
                Firmware::Kat => MockTransport::kat(),
                Firmware::Ebb => MockTransport::ebb(),
            };
            let connect = probe.connect(Box::new(transport), tx.clone()).await;
            let info = match connect {
                Ok(info) => info,
                Err(e) => {
                    report(false, &label, &format!("握手失败: {e}"));
                    continue;
                }
            };
            match probe.export_gcode(&SourceInput::Text(sample_text.clone()), &layout) {
                Ok(gcode) => {
                    let outcome = probe.send_last_job().await;
                    let mut events = 0usize;
                    while rx.try_recv().is_ok() {
                        events += 1;
                    }
                    match outcome {
                        Ok(o) => report(
                            o == wm_machine::JobOutcome::Completed,
                            &label,
                            &format!(
                                "版本 {:?}，{} 行程序下发 {:?}，事件 {} 条",
                                info.version,
                                gcode.lines().count(),
                                o,
                                events
                            ),
                        ),
                        Err(e) => report(false, &label, &format!("下发失败: {e}")),
                    }
                }
                Err(e) => report(false, &label, &format!("导出失败: {e}")),
            }
            let _ = probe.disconnect().await;
        }
    });

    finish_selfcheck(failures)
}

fn finish_selfcheck(failures: usize) -> i32 {
    if failures == 0 {
        println!("== selfcheck 全部通过 ==");
        0
    } else {
        println!("== selfcheck 完成：{failures} 项失败 ==");
        1
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (opts, positional) = match parse_args(&args) {
        Ok(v) => v,
        Err(message) => {
            eprintln!("wm: {message}");
            return ExitCode::from(2);
        }
    };
    let command = positional.first().map(String::as_str);
    let rest: Vec<String> = if positional.len() > 1 {
        positional[1..].to_vec()
    } else {
        Vec::new()
    };

    let result: Result<i32, String> = match command {
        None | Some("help") | Some("--help") | Some("-h") => {
            print_help();
            Ok(0)
        }
        Some("version") | Some("--version") | Some("-V") => {
            println!("writing-machine {VERSION}");
            Ok(0)
        }
        Some("fonts") => cmd_fonts(&opts, &rest).map(|_| 0),
        Some("gcode") => cmd_gcode(&opts, &rest).map(|_| 0),
        Some("render") => cmd_render(&opts, &rest).map(|_| 0),
        Some("sim") => cmd_sim(&opts, &rest).map(|_| 0),
        Some("send") => cmd_send(&opts, &rest).map(|_| 0),
        Some("selfcheck") => Ok(cmd_selfcheck(&opts)),
        Some(other) => Err(format!("未知子命令 `{other}`（运行 `wm help` 查看用法）")),
    };
    match result {
        Ok(code) => ExitCode::from(code as u8),
        Err(message) => {
            eprintln!("wm: {message}");
            ExitCode::from(2)
        }
    }
}
