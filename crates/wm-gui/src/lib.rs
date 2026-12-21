//! `wm-gui`：基于 eframe/egui 的桌面界面（替代原 Swing + JOGL 界面）。
//!
//! 顶部为十个处理标签页（文字 / 字库 / 誊写模板 / 格子 / 波浪图 / 单线字 / 边缘图 /
//! 实心图 / SVG 矢量 / CAD 图纸），左侧为当前标签页参数与页面设置，中间为实时预览
//! （支持多页翻页），右侧为机器连接 / 点动 / 命令日志。整体采用深色靛蓝主题。
//!
//! 本 crate 只做界面：排版、渲染、导出、串口连接等耗时操作全部交给 `wm-app` 的
//! 后台 worker / 设备任务执行，UI 线程只负责提交任务、取回结果和刷新状态。
#![forbid(unsafe_code)]

mod tabs;

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use eframe::egui;
use tabs::{Job, Tab, TabState};
use wm_app::{
    list_serial_ports, AppService, ConnectRequest, ConnectTarget, Defaults, DeviceCommand,
    DeviceOutcome, DeviceResult, DeviceSession, JobOutcome, JobValidation, MachineEvent,
    PreviewWorker, ProcessJob, SessionState, Toolpath, WorkerOutcome, Workspace,
};
use wm_core::{CoordTransform, Firmware, PenMode};

const PREVIEW_W: u32 = 640;
const PREVIEW_H: u32 = 840;

const ACCENT: egui::Color32 = egui::Color32::from_rgb(124, 140, 248);
const PANEL: egui::Color32 = egui::Color32::from_rgb(24, 27, 34);
const CANVAS: egui::Color32 = egui::Color32::from_rgb(16, 18, 23);
const TEXT: egui::Color32 = egui::Color32::from_rgb(226, 230, 240);
const MUTED: egui::Color32 = egui::Color32::from_rgb(150, 158, 178);
const BORDER: egui::Color32 = egui::Color32::from_rgb(58, 64, 80);
const DANGER: egui::Color32 = egui::Color32::from_rgb(255, 120, 120);
const OK: egui::Color32 = egui::Color32::from_rgb(94, 211, 160);

/// 后台设备任务的返回值：会话（若仍持有）与结局。
type DeviceTask = (Option<DeviceSession>, Result<DeviceOutcome, String>);

/// 机器面板的连接方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectMode {
    Simulator,
    Serial,
}

/// 串口常用波特率。
const COMMON_BAUDS: [u32; 5] = [115_200, 250_000, 9_600, 57_600, 230_400];

const WARN: egui::Color32 = egui::Color32::from_rgb(240, 190, 90);

fn firmware_label(fw: Firmware) -> &'static str {
    match fw {
        Firmware::Grbl => "Grbl",
        Firmware::Marlin => "Marlin",
        Firmware::Ebb => "EBB",
        Firmware::Kat => "KAT",
    }
}

fn firmware_choices() -> [(Firmware, &'static str); 4] {
    [
        (Firmware::Grbl, "Grbl"),
        (Firmware::Marlin, "Marlin"),
        (Firmware::Ebb, "EBB"),
        (Firmware::Kat, "KAT"),
    ]
}

fn pen_mode_label(mode: PenMode) -> &'static str {
    match mode {
        PenMode::Servo => "舵机",
        PenMode::ServoBachin => "舵机(霸琴)",
        PenMode::Stepper => "步进(Z 轴)",
        PenMode::Extruder => "挤出机",
        PenMode::Laser => "激光",
        PenMode::Fan => "风扇",
    }
}

fn format_duration(secs: f64) -> String {
    if !secs.is_finite() || secs <= 0.0 {
        return "0 秒".into();
    }
    let total = secs.round() as u64;
    if total >= 60 {
        format!("{} 分 {:02} 秒", total / 60, total % 60)
    } else {
        format!("{secs:.1} 秒")
    }
}

/// 传输层 I/O 失败（通常意味着串口被拔出或设备掉线）。
fn is_io_failure(message: &str) -> bool {
    message.contains("传输错误")
}

/// 启动桌面应用。
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1360.0, 880.0])
            .with_min_inner_size([1040.0, 640.0])
            .with_title("writing-machine · 奎享书写"),
        ..Default::default()
    };
    eframe::run_native(
        "writing-machine",
        options,
        Box::new(|cc| Ok(Box::new(WmApp::new(cc)))),
    )?;
    Ok(())
}

/// 深色靛蓝主题。
fn apply_theme(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    let mut v = egui::Visuals::dark();
    v.dark_mode = true;
    v.override_text_color = Some(TEXT);
    v.panel_fill = PANEL;
    v.window_fill = egui::Color32::from_rgb(30, 34, 42);
    v.extreme_bg_color = CANVAS;
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(200, 208, 255));
    v.hyperlink_color = ACCENT;
    v.warn_fg_color = egui::Color32::from_rgb(240, 190, 90);
    v.error_fg_color = DANGER;

    let widget_bg = egui::Color32::from_rgb(38, 42, 52);
    let widget_hover = egui::Color32::from_rgb(52, 58, 72);
    let widget_active = egui::Color32::from_rgb(64, 72, 92);
    for wv in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        wv.corner_radius = 6u8.into();
        wv.bg_stroke = egui::Stroke::new(1.0_f32, BORDER);
        wv.fg_stroke = egui::Stroke::new(1.0_f32, TEXT);
        wv.expansion = 0.0;
    }
    v.widgets.noninteractive.bg_fill = egui::Color32::from_rgb(30, 34, 42);
    v.widgets.noninteractive.weak_bg_fill = PANEL;
    v.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, MUTED);
    v.widgets.inactive.weak_bg_fill = widget_bg;
    v.widgets.inactive.bg_fill = widget_bg;
    v.widgets.hovered.weak_bg_fill = widget_hover;
    v.widgets.hovered.bg_fill = widget_hover;
    v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, ACCENT);
    v.widgets.active.weak_bg_fill = widget_active;
    v.widgets.active.bg_fill = widget_active;
    v.widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, ACCENT);
    v.widgets.open.weak_bg_fill = widget_bg;
    v.widgets.open.bg_fill = widget_bg;

    style.visuals = v;
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    ctx.set_style(style);
}

/// 尝试加载系统中文字体作为 egui 回退字体。
fn install_cjk_font(ctx: &egui::Context) {
    let candidates = [
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\msyh.ttf",
        "C:\\Windows\\Fonts\\simhei.ttf",
        "C:\\Windows\\Fonts\\simsun.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "cjk".to_owned(),
                Arc::new(egui::FontData::from_owned(bytes)),
            );
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .push("cjk".to_owned());
            }
            ctx.set_fonts(fonts);
            return;
        }
    }
}

struct WmApp {
    app: AppService,
    rt: tokio::runtime::Runtime,
    rx: Option<tokio::sync::mpsc::UnboundedReceiver<MachineEvent>>,
    connected: bool,
    /// 后台设备任务（连接 / 断开 / 点动 / 回零 / 下发作业）；同一时刻只允许一个。
    device_rx: Option<tokio::sync::oneshot::Receiver<DeviceTask>>,
    /// 当前设备任务的取消标志（下发作业时可点「取消作业」置位）。
    device_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// G-code 生成完成后是否自动下发（「下发作业」时尚未生成动作序列）。
    pending_send: bool,
    /// 等待导出后自动下发的请求是否已确认过预检告警。
    pending_send_ack: bool,
    /// 连接方式与串口参数。
    connect_mode: ConnectMode,
    serial_ports: Vec<String>,
    serial_port: String,
    serial_port_error: Option<String>,
    /// 后台串口枚举任务（避免在 UI 线程做系统串口 I/O）。
    serial_ports_rx:
        Option<tokio::sync::oneshot::Receiver<std::result::Result<Vec<String>, String>>>,
    serial_baud: u32,
    serial_firmware: Option<Firmware>,
    /// 当前后台设备任务的中文描述（连接中 / 断开中 / 下发中…），空闲为 None。
    device_activity: Option<&'static str>,
    /// 已连接设备的固件横幅（固件 + 版本）。
    device_banner: Option<String>,
    /// 当前作业的安全预检结果（缓存，随工作区/结果变化刷新）。
    validation: Option<JobValidation>,
    validation_dirty: bool,
    validation_workspace: Workspace,
    /// 预检缓存：无 toolpath 时复用按 artwork 规划的动作序列，避免拖动限位时每帧重规划。
    validation_plan: Option<Toolpath>,
    validation_plan_key: Option<(u64, u32, CoordTransform)>,
    /// 是否正在显示「预检警告」确认框。
    confirm_send: bool,

    /// 后台排版 / 渲染 / 导出 worker。
    worker: PreviewWorker,
    /// 最近一次提交的预览编号，用于丢弃过期结果。
    preview_gen: u64,
    preview_pending: bool,
    /// 最近一次预览结果（共享给翻页渲染与 PNG 导出）。
    artwork: Option<Arc<wm_core::Artwork>>,
    /// `artwork` 对应的预览编号；0 表示当前没有有效结果。
    artwork_gen: u64,
    /// 在途 G-code / PNG 导出请求编号；`None` 表示当前没有对应导出。
    gcode_export_id: Option<u64>,
    png_export_id: Option<u64>,

    tab: Tab,
    tabs: TabState,
    selected_font: usize,
    font_fallback: bool,

    firmware: Firmware,
    jog_step: f64,
    gcode_path: String,
    png_path: String,

    preview: Option<egui::TextureHandle>,
    preview_page: usize,
    page_count: usize,
    last_file_sig: Option<usize>,
    status: String,
    log: Vec<String>,
}

impl WmApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_theme(&cc.egui_ctx);
        install_cjk_font(&cc.egui_ctx);

        let mut defaults = Defaults::builtin();
        for candidate in [
            "runtime/default.properties",
            "../runtime/default.properties",
            "default.properties",
        ] {
            if std::path::Path::new(candidate).is_file() {
                if let Ok(d) = Defaults::load(std::path::Path::new(candidate)) {
                    defaults = d;
                    break;
                }
            }
        }
        let mut app = AppService::with_defaults(&defaults);
        let mut loaded_fonts = 0usize;
        for dir in [
            "gcodeFonts",
            "../gcodeFonts",
            "runtime/gcodeFonts",
            "../runtime/gcodeFonts",
        ] {
            let path = std::path::Path::new(dir);
            if path.is_dir() {
                if let Ok(n) = app.load_font_dir(path) {
                    loaded_fonts = n;
                    break;
                }
            }
        }
        let mut selected_font = 0usize;
        if let Some((i, font)) = app
            .fonts
            .fonts
            .iter()
            .enumerate()
            .find(|(_, f)| f.has_char('中') && f.has_char('文'))
            .or_else(|| app.fonts.fonts.iter().enumerate().next())
        {
            selected_font = i;
            app.font_name = Some(font.title.clone());
        }
        let firmware = app.workspace.profile.firmware;
        let status = if loaded_fonts > 0 {
            format!(
                "就绪：已加载 {loaded_fonts} 个字库，固件 {}",
                firmware.as_str()
            )
        } else {
            format!(
                "就绪：未找到字库目录（gcodeFonts）；固件 {}",
                firmware.as_str()
            )
        };

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("创建 tokio 运行时失败");
        let worker = PreviewWorker::new(rt.handle().clone());
        let initial_workspace = app.workspace.clone();
        let (ports_tx, ports_rx) = tokio::sync::oneshot::channel();
        rt.spawn_blocking(move || {
            let _ = ports_tx.send(list_serial_ports().map_err(|e| e.to_string()));
        });
        let serial_port = app
            .workspace
            .profile
            .port
            .clone()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_default();
        let serial_baud = app.workspace.profile.baud;

        let mut me = Self {
            app,
            rt,
            rx: None,
            connected: false,
            device_rx: None,
            device_cancel: None,
            pending_send: false,
            pending_send_ack: false,
            connect_mode: ConnectMode::Simulator,
            serial_ports: Vec::new(),
            serial_port,
            serial_port_error: None,
            serial_ports_rx: Some(ports_rx),
            serial_baud,
            serial_firmware: None,
            device_activity: None,
            device_banner: None,
            validation: None,
            validation_dirty: true,
            validation_workspace: initial_workspace,
            validation_plan: None,
            validation_plan_key: None,
            confirm_send: false,
            worker,
            preview_gen: 0,
            preview_pending: false,
            artwork: None,
            artwork_gen: 0,
            gcode_export_id: None,
            png_export_id: None,
            tab: Tab::Note,
            tabs: TabState::default(),
            selected_font,
            font_fallback: false,
            firmware,
            jog_step: 1.0,
            gcode_path: "output.gcode".to_string(),
            png_path: "preview.png".to_string(),
            preview: None,
            preview_page: 0,
            page_count: 0,
            last_file_sig: None,
            status,
            log: Vec::new(),
        };
        me.refresh_preview();
        me
    }

    fn select_font(&mut self) {
        if let Some(font) = self.app.fonts.fonts.get(self.selected_font) {
            self.app.font_name = Some(if font.title.is_empty() {
                font.name.clone()
            } else {
                font.title.clone()
            });
        }
    }

    fn push_log(&mut self, line: String) {
        self.log.push(line);
        if self.log.len() > 400 {
            let overflow = self.log.len() - 400;
            self.log.drain(..overflow);
        }
    }

    /// 组装当前标签页的排版任务快照。
    fn current_job(&mut self) -> Result<ProcessJob, &'static str> {
        self.select_font();
        match self.tabs.job(self.tab, self.font_fallback) {
            Job::Layout(params, input) => Ok(self.app.process_job(input, params)),
            Job::Template(tpl) => Ok(self.app.template_job(tpl)),
            Job::Missing(msg) => Err(msg),
        }
    }

    /// 使旧的 Toolpath / 导出请求失效：提交新预览或缺少输入时调用。
    fn invalidate_outputs(&mut self) {
        self.pending_send = false;
        self.pending_send_ack = false;
        self.gcode_export_id = None;
        self.png_export_id = None;
        self.validation_dirty = true;
        self.app.invalidate_toolpath();
    }

    fn apply_serial_ports(&mut self, ports: Vec<String>) {
        if self.serial_port.is_empty() || !ports.contains(&self.serial_port) {
            self.serial_port = ports.first().cloned().unwrap_or_default();
        }
        self.serial_ports = ports;
        self.serial_port_error = None;
    }

    /// 在后台重新枚举系统串口（「刷新」按钮 / 启动时调用）。
    fn refresh_serial_ports(&mut self) {
        if self.serial_ports_rx.is_some() {
            return;
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.serial_ports_rx = Some(rx);
        self.rt.spawn_blocking(move || {
            let _ = tx.send(list_serial_ports().map_err(|e| e.to_string()));
        });
    }

    fn poll_serial_ports(&mut self) {
        let Some(rx) = self.serial_ports_rx.as_mut() else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => return,
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                Err("串口枚举任务异常结束".to_string())
            }
        };
        self.serial_ports_rx = None;
        match result {
            Ok(ports) => self.apply_serial_ports(ports),
            Err(e) => {
                self.serial_ports.clear();
                self.serial_port_error = Some(e);
            }
        }
    }

    /// 重新计算当前作业的安全预检结果（工作区或排版结果变化时调用）。
    fn refresh_validation(&mut self) {
        let validation = if self.app.toolpath.is_some() {
            self.app.validate_current_job()
        } else if self.artwork.is_some() {
            let key = (
                self.artwork_gen,
                self.app.workspace.settings.feed_rate,
                self.app.workspace.profile.transform,
            );
            if self.validation_plan_key != Some(key) {
                self.validation_plan = self
                    .app
                    .artwork
                    .as_ref()
                    .map(|artwork| self.app.plan_artwork(artwork));
                self.validation_plan_key = Some(key);
            }
            self.validation_plan
                .as_ref()
                .map(|toolpath| self.app.validate_toolpath(toolpath))
        } else {
            None
        };
        self.validation = validation;
        self.validation_workspace = self.app.workspace.clone();
        self.validation_dirty = false;
    }

    /// 提交后台预览：UI 线程只组装快照并记下 generation，不阻塞。
    fn refresh_preview(&mut self) {
        self.validation_dirty = true;
        let job = match self.current_job() {
            Ok(job) => job,
            Err(msg) => {
                // 失效在途预览与导出，避免旧结果在当前无输入时被接受
                self.preview_gen = self.worker.invalidate_preview();
                self.invalidate_outputs();
                self.artwork = None;
                self.artwork_gen = 0;
                self.preview = None;
                self.page_count = 0;
                self.preview_pending = false;
                self.status = msg.to_string();
                return;
            }
        };
        self.invalidate_outputs();
        self.preview_pending = true;
        self.app.state = SessionState::Processing;
        self.status = "处理中…".into();
        self.preview_gen = self.worker.submit_preview(job, PREVIEW_W, PREVIEW_H);
    }

    /// 翻页：请求后台渲染指定页。
    fn request_page(&mut self, page: usize) {
        if self.preview_pending || self.artwork_gen != self.preview_gen {
            return;
        }
        let Some(art) = self.artwork.clone() else {
            return;
        };
        if art.pages.is_empty() {
            return;
        }
        self.preview_page = page.min(art.pages.len() - 1);
        self.worker.submit_page(
            self.artwork_gen,
            art,
            self.preview_page,
            PREVIEW_W,
            PREVIEW_H,
        );
    }

    /// 提交后台导出 G-code（并写入输出路径）。
    fn start_export_gcode(&mut self) {
        if self.gcode_export_id.is_some() {
            self.status = "正在导出 G-code…".into();
            return;
        }
        let job = match self.current_job() {
            Ok(job) => job,
            Err(msg) => {
                self.pending_send = false;
                self.pending_send_ack = false;
                self.app.invalidate_toolpath();
                self.status = msg.to_string();
                return;
            }
        };
        let path = PathBuf::from(&self.gcode_path);
        // 旧动作序列立即失效，导出完成前不得下发旧作业
        self.app.invalidate_toolpath();
        self.status = "正在导出 G-code…".into();
        self.gcode_export_id = Some(self.worker.submit_gcode(job, path));
    }

    /// 提交后台导出 PNG（当前预览结果首页）。
    fn export_png(&mut self) {
        if self.png_export_id.is_some() {
            self.status = "正在导出 PNG…".into();
            return;
        }
        if self.preview_pending {
            self.status = "预览处理中，请稍候…".into();
            return;
        }
        let Some(art) = self.artwork.clone() else {
            self.status = "尚无处理结果，请先预览".into();
            return;
        };
        let path = PathBuf::from(&self.png_path);
        self.status = "正在导出 PNG…".into();
        self.png_export_id = Some(self.worker.submit_png(art, path, 1200, 1600));
    }

    fn handle_drops(&mut self, ctx: &egui::Context) {
        if !TabState::tab_needs_file(self.tab) {
            return;
        }
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        let Some(file) = dropped.first() else { return };
        if let Some(bytes) = &file.bytes {
            self.tabs.file_data = Some(bytes.to_vec());
            self.tabs.file_name = Some(file.name.clone());
            self.refresh_preview();
        } else if let Some(path) = &file.path {
            if self.tabs.load_file(&path.to_string_lossy()).is_ok() {
                self.refresh_preview();
            }
        }
    }

    // -----------------------------------------------------------------------------
    // 后台设备任务：连接 / 断开 / 命令（含下发作业）
    // -----------------------------------------------------------------------------

    fn device_busy(&self) -> bool {
        self.device_rx.is_some()
    }

    fn spawn_connect(&mut self, target: ConnectTarget) {
        if self.device_busy() {
            return;
        }
        // 丢弃可能残留的失效会话，避免旧串口句柄继续占用端口
        if !self.connected {
            let _ = self.app.take_session();
        }
        let workspace = self.app.workspace.clone();
        let (events_tx, events_rx) = wm_app::event_channel();
        self.rx = Some(events_rx);
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.device_rx = Some(rx);
        self.device_cancel = None;
        self.device_activity = Some("连接中");
        self.device_banner = None;
        self.status = "连接中…".into();
        self.rt.spawn(async move {
            // 打开串口、创建传输等可能阻塞的准备工作放到阻塞线程池
            let prepared =
                tokio::task::spawn_blocking(move || ConnectRequest::prepare(target, &workspace))
                    .await;
            let payload: DeviceTask = match prepared {
                Ok(Ok(request)) => match request.connect(events_tx).await {
                    Ok((session, info)) => (Some(session), Ok(DeviceOutcome::Connected(info))),
                    Err(e) => (None, Err(e.to_string())),
                },
                Ok(Err(e)) => (None, Err(e.to_string())),
                Err(e) => (None, Err(format!("连接准备任务失败：{e}"))),
            };
            let _ = tx.send(payload);
        });
    }

    /// 「连接」按钮入口：按当前连接方式组装目标并发起后台连接。
    fn request_connect(&mut self) {
        let target = match self.connect_mode {
            ConnectMode::Simulator => ConnectTarget::Simulator {
                firmware: self.firmware,
            },
            ConnectMode::Serial => {
                let port = self.serial_port.trim().to_string();
                if port.is_empty() {
                    self.status =
                        "请选择串口（可点击「刷新」重新枚举，或检查串口驱动/权限）".into();
                    return;
                }
                ConnectTarget::Serial {
                    port,
                    baud: self.serial_baud.max(1),
                    firmware: self.serial_firmware,
                }
            }
        };
        self.spawn_connect(target);
    }

    fn disconnect(&mut self) {
        if self.device_busy() {
            return;
        }
        self.pending_send = false;
        self.pending_send_ack = false;
        let Some(session) = self.app.take_session() else {
            self.connected = false;
            self.device_banner = None;
            self.status = "已断开".into();
            return;
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.device_rx = Some(rx);
        self.device_cancel = None;
        self.device_activity = Some("断开中");
        self.rt.spawn(async move {
            let payload: DeviceTask = match session.disconnect().await {
                Ok(()) => (None, Ok(DeviceOutcome::Disconnected)),
                Err(e) => (None, Err(e.to_string())),
            };
            let _ = tx.send(payload);
        });
    }

    /// 把设备会话借给后台任务执行一条命令，结束后归还。
    fn spawn_device_command(&mut self, command: DeviceCommand) {
        if self.device_busy() {
            return;
        }
        let Some(mut session) = self.app.take_session() else {
            self.status = "未连接设备".into();
            return;
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.device_rx = Some(rx);
        self.device_cancel = Some(session.cancel_flag());
        self.device_activity = Some(match &command {
            DeviceCommand::Jog { .. } => "点动中",
            DeviceCommand::Home => "回零中",
            DeviceCommand::ApplySettings => "写入设置中",
            DeviceCommand::SendRaw(_) => "发送命令中",
            DeviceCommand::SendJob(_) => "下发中",
        });
        if matches!(&command, DeviceCommand::SendJob(_)) {
            self.app.state = SessionState::Sending;
            self.status = "下发中…".into();
        }
        self.rt.spawn(async move {
            let payload: DeviceTask = match session.execute(command).await {
                Ok(DeviceResult::Done) => (Some(session), Ok(DeviceOutcome::Done)),
                Ok(DeviceResult::Job(outcome)) => (Some(session), Ok(DeviceOutcome::Job(outcome))),
                Err(e) => (Some(session), Err(e.to_string())),
            };
            let _ = tx.send(payload);
        });
    }

    /// 「下发作业」按钮入口：预检有阻塞错误则拒绝；仅有告警时先弹确认框。
    fn request_send_job(&mut self) {
        self.try_send_job(false);
    }

    /// 统一下发入口。`allow_warnings == true` 表示用户已确认预检告警。
    fn try_send_job(&mut self, allow_warnings: bool) {
        if self.device_busy() {
            return;
        }
        if self.validation_dirty || self.validation_workspace != self.app.workspace {
            self.refresh_validation();
        }
        if let Some(v) = &self.validation {
            if v.is_blocking() {
                self.status = format!("预检未通过：{}", v.blocking_summary());
                self.pending_send = false;
                self.pending_send_ack = false;
                return;
            }
            if !allow_warnings && v.warnings().next().is_some() {
                self.confirm_send = true;
                return;
            }
        }
        let Some(job) = self.app.toolpath.clone() else {
            self.pending_send = true;
            self.pending_send_ack = allow_warnings;
            self.start_export_gcode();
            return;
        };
        self.pending_send = false;
        self.pending_send_ack = false;
        self.spawn_device_command(DeviceCommand::SendJob(job));
    }

    /// 导出完成且设备空闲后，执行此前排队的「下发作业」。
    fn flush_pending_send(&mut self) {
        if !self.pending_send || self.device_busy() || self.app.toolpath.is_none() {
            return;
        }
        if !self.connected {
            self.pending_send = false;
            self.pending_send_ack = false;
            return;
        }
        let ack = self.pending_send_ack;
        self.pending_send = false;
        self.pending_send_ack = false;
        // 重新走统一预检入口：未确认的告警会再次弹出确认框
        self.try_send_job(ack);
    }

    fn poll_device(&mut self) {
        let polled = match self.device_rx.as_mut() {
            None => return,
            Some(rx) => match rx.try_recv() {
                Ok(payload) => Ok(Some(payload)),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => Ok(None),
                Err(tokio::sync::oneshot::error::TryRecvError::Closed) => Err(()),
            },
        };

        match polled {
            Ok(None) => {}
            Ok(Some((session, outcome))) => {
                self.device_rx = None;
                self.device_cancel = None;
                self.device_activity = None;
                // 连接成功时把会话（含自动识别出的固件与重建档案）同步回工作区；
                // 普通命令结束只归还会话，不覆盖用户期间编辑的机器档案。
                let connected_profile = match &outcome {
                    Ok(DeviceOutcome::Connected(_)) => {
                        session.as_ref().map(|session| session.profile().clone())
                    }
                    _ => None,
                };
                if let Some(session) = session {
                    self.app.restore_session(session);
                }
                if let Some(mut profile) = connected_profile {
                    // 保留连接握手期间用户在机器面板编辑的字段（笔控/功率/安全限位）
                    profile.pen_mode = self.app.workspace.profile.pen_mode;
                    profile.laser_power = self.app.workspace.profile.laser_power;
                    profile.limits = self.app.workspace.profile.limits;
                    self.app.workspace.profile = profile;
                    self.validation_dirty = true;
                }
                match outcome {
                    Ok(DeviceOutcome::Connected(info)) => {
                        self.connected = true;
                        self.firmware = info.firmware;
                        let banner = format!(
                            "{} {}",
                            info.firmware.as_str(),
                            info.version.as_deref().unwrap_or("(未知版本)")
                        );
                        self.device_banner = Some(banner.clone());
                        self.status = format!("已连接：{banner}");
                        if let Some(port) = &self.app.workspace.profile.port {
                            self.serial_port = port.clone();
                        }
                        self.serial_baud = self.app.workspace.profile.baud;
                    }
                    Ok(DeviceOutcome::Disconnected) => {
                        self.connected = false;
                        self.device_banner = None;
                        self.rx = None;
                        self.app.state = SessionState::Idle;
                        self.status = "已断开".into();
                    }
                    Ok(DeviceOutcome::Done) => {
                        self.status = "设备操作完成".into();
                    }
                    Ok(DeviceOutcome::Job(outcome)) => {
                        self.app.state = if outcome == JobOutcome::Completed {
                            SessionState::Preview
                        } else {
                            SessionState::Idle
                        };
                        self.status = format!("作业结束：{}", outcome_label(outcome));
                    }
                    Err(e) => {
                        self.app.state = SessionState::Failed;
                        self.app.last_error = Some(e.clone());
                        if self.app.is_connected() {
                            if is_io_failure(&e) {
                                // 传输层 I/O 失败多半是串口热拔出/掉线：释放失效会话/事件通道并降级为未连接
                                self.connected = false;
                                self.device_banner = None;
                                self.rx = None;
                                let _ = self.app.take_session();
                                self.app.state = SessionState::Idle;
                                self.status = format!("设备连接中断：{e}");
                                self.push_log(format!("[断开] {e}"));
                            } else {
                                self.status = format!("设备操作失败：{e}");
                            }
                        } else if self.connected {
                            // 断开任务失败：会话已释放，但向用户说明关闭错误
                            self.connected = false;
                            self.device_banner = None;
                            self.rx = None;
                            self.status = format!("断开失败：{e}");
                        } else {
                            self.connected = false;
                            self.status = format!("连接失败：{e}");
                        }
                    }
                }
                // 若此前因设备忙碌暂存了「下发作业」，设备空闲后继续
                self.flush_pending_send();
            }
            Err(()) => {
                // 后台任务异常退出（会话已丢失）
                self.device_rx = None;
                self.device_cancel = None;
                self.device_activity = None;
                self.connected = false;
                self.device_banner = None;
                self.app.state = SessionState::Failed;
                self.status = "设备任务异常结束".into();
                self.flush_pending_send();
            }
        }
    }

    /// 取回后台排版 / 渲染 / 导出结果（每帧调用）。
    fn poll_worker(&mut self, ctx: &egui::Context) {
        let outcomes = self.worker.poll();
        if outcomes.is_empty() {
            return;
        }
        self.validation_dirty = true;
        for outcome in outcomes {
            match outcome {
                WorkerOutcome::Preview { generation, result } => {
                    if generation != self.preview_gen {
                        continue; // 过期任务的结果直接丢弃
                    }
                    self.preview_pending = false;
                    match result {
                        Ok(artwork) => {
                            self.page_count = artwork.pages.len();
                            self.preview_page = 0;
                            self.status = format!(
                                "预览已更新：{} 页 / {} 笔画",
                                artwork.pages.len(),
                                artwork.stroke_count()
                            );
                            let arc = Arc::new(artwork);
                            self.app.apply_artwork((*arc).clone());
                            self.artwork = Some(arc);
                            self.artwork_gen = generation;
                        }
                        Err(e) => {
                            self.artwork = None;
                            self.artwork_gen = 0;
                            self.preview = None;
                            self.page_count = 0;
                            self.app.state = SessionState::Failed;
                            self.app.last_error = Some(e.clone());
                            self.status = format!("处理失败：{e}");
                        }
                    }
                }
                WorkerOutcome::Page {
                    generation,
                    page,
                    width,
                    height,
                    rgba,
                } => {
                    if generation != self.artwork_gen
                        || generation != self.preview_gen
                        || page != self.preview_page
                    {
                        continue;
                    }
                    if rgba.len() == (width as usize) * (height as usize) * 4 {
                        let image = egui::ColorImage::from_rgba_unmultiplied(
                            [width as usize, height as usize],
                            &rgba,
                        );
                        self.preview =
                            Some(ctx.load_texture("preview", image, egui::TextureOptions::LINEAR));
                    }
                }
                WorkerOutcome::Gcode {
                    generation,
                    request,
                    result,
                } => {
                    if generation != self.preview_gen || self.gcode_export_id != Some(request) {
                        continue; // 过期/已被新预览或新导出取代
                    }
                    self.gcode_export_id = None;
                    match result {
                        Ok(export) => {
                            let lines = export.gcode.lines().count();
                            let bytes = export.gcode.len();
                            self.app.apply_export(export.toolpath, export.gcode);
                            match export.write_result {
                                Ok(_) => {
                                    self.status = format!(
                                        "已导出 {}（{} 行 / {} 字节）",
                                        export.out_path.display(),
                                        lines,
                                        bytes
                                    )
                                }
                                Err(e) => self.status = format!("导出失败：{e}"),
                            }
                            self.flush_pending_send();
                        }
                        Err(e) => {
                            // 排版/规划失败：没有可用 Toolpath，不得下发
                            self.pending_send = false;
                            self.pending_send_ack = false;
                            self.app.invalidate_toolpath();
                            self.app.state = SessionState::Failed;
                            self.app.last_error = Some(e.clone());
                            self.status = format!("导出失败：{e}");
                        }
                    }
                }
                WorkerOutcome::Png {
                    generation,
                    request,
                    result,
                } => {
                    if generation != self.preview_gen || self.png_export_id != Some(request) {
                        continue;
                    }
                    self.png_export_id = None;
                    match result {
                        Ok((path, bytes)) => {
                            self.status = format!("已导出 {}（{} 字节）", path.display(), bytes)
                        }
                        Err(e) => self.status = format!("导出失败：{e}"),
                    }
                }
            }
        }
    }

    fn pump_events(&mut self) {
        let Some(mut rx) = self.rx.take() else { return };
        let mut closed = false;
        loop {
            match rx.try_recv() {
                Ok(event) => match event {
                    MachineEvent::CommandSent(line) => self.push_log(format!(">>> {line}")),
                    MachineEvent::Response(raw) => self.push_log(format!("<<< {raw}")),
                    MachineEvent::Error(e) => self.push_log(format!("[错误] {e}")),
                    MachineEvent::Resend(n) => self.push_log(format!("[重发] {n}")),
                    MachineEvent::Info(s) => self.push_log(format!("[信息] {s}")),
                    MachineEvent::Progress { sent, total } => {
                        self.status = format!("下发中：{sent}/{total}")
                    }
                    MachineEvent::JobFinished(outcome) => {
                        self.status = format!("作业结束：{}", outcome_label(outcome));
                        self.push_log(format!("[完成] {}", outcome_label(outcome)));
                    }
                    MachineEvent::Connected { firmware, .. } => {
                        self.connected = true;
                        self.status = format!("已连接：{}", firmware.as_str());
                    }
                    MachineEvent::Disconnected => self.connected = false,
                    MachineEvent::Status { state, .. } => {
                        self.status = format!("设备状态：{state}")
                    }
                    MachineEvent::Ok => {}
                },
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                    closed = true;
                    break;
                }
            }
        }
        if !closed {
            self.rx = Some(rx);
        } else if self.connected && !self.device_busy() {
            // 非显式断开/操作期间通道关闭：事件通道已失效，释放残留会话与句柄
            self.connected = false;
            self.device_banner = None;
            let _ = self.app.take_session();
            self.app.state = SessionState::Idle;
            self.status = "设备连接已断开：事件通道已关闭（串口可能被拔出）".into();
            self.push_log("[断开] 设备事件通道已关闭".into());
        }
    }
}

fn outcome_label(outcome: JobOutcome) -> &'static str {
    match outcome {
        JobOutcome::Completed => "已完成",
        JobOutcome::Cancelled => "已取消",
        JobOutcome::Failed => "失败",
    }
}

impl eframe::App for WmApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump_events();
        self.poll_device();
        self.poll_worker(ctx);
        self.poll_serial_ports();
        if self.validation_dirty || self.validation_workspace != self.app.workspace {
            self.refresh_validation();
        }
        // 后台任务进行中保持刷新，及时呈现进度与完成状态
        if self.preview_pending
            || self.device_busy()
            || self.worker.has_in_flight()
            || self.serial_ports_rx.is_some()
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        self.handle_drops(ctx);

        // 加载新文件后自动刷新预览
        if TabState::tab_needs_file(self.tab) {
            let sig = self.tabs.file_data.as_ref().map(|d| d.len());
            if sig.is_some() && sig != self.last_file_sig {
                self.last_file_sig = sig;
                self.refresh_preview();
            }
        }

        // 顶部：标题 + 全局动作
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("✍ writing-machine")
                        .size(20.0)
                        .strong()
                        .color(ACCENT),
                );
                ui.label(egui::RichText::new("奎享书写 · Rust 重写").small().weak());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("导出 PNG").clicked() {
                        self.export_png();
                    }
                    if ui.button("导出 G-code").clicked() {
                        self.start_export_gcode();
                    }
                    if ui.button("刷新预览").clicked() {
                        self.refresh_preview();
                    }
                    ui.add(egui::TextEdit::singleline(&mut self.png_path).desired_width(110.0));
                    ui.add(egui::TextEdit::singleline(&mut self.gcode_path).desired_width(130.0));
                    ui.label(egui::RichText::new("输出").small().weak());
                });
            });
            ui.add_space(4.0);
            // 标签页栏
            egui::ScrollArea::horizontal()
                .id_salt("tabbar")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for t in Tab::ALL {
                            let selected = self.tab == t;
                            let label = egui::RichText::new(t.label()).size(14.0);
                            let label = if selected {
                                label.strong().color(egui::Color32::WHITE)
                            } else {
                                label.color(MUTED)
                            };
                            if ui.selectable_label(selected, label).clicked() {
                                self.tab = t;
                                self.last_file_sig = None;
                                self.refresh_preview();
                            }
                        }
                    });
                });
            ui.add_space(2.0);
        });

        // 底部状态栏
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                let dot = if self.connected { OK } else { MUTED };
                ui.label(egui::RichText::new("●").color(dot));
                ui.label(egui::RichText::new(&self.status).small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.app.state == SessionState::Sending || self.preview_pending {
                        ui.spinner();
                    }
                    ui.label(
                        egui::RichText::new(format!("{:?}", self.app.state))
                            .small()
                            .weak(),
                    );
                    ui.label(
                        egui::RichText::new(format!("{} 页", self.page_count))
                            .small()
                            .weak(),
                    );
                });
            });
            ui.add_space(3.0);
        });

        // 右侧：机器控制 + 日志
        egui::SidePanel::right("machine")
            .default_width(280.0)
            .resizable(true)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new("机器控制").strong().size(15.0));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label("连接方式");
                        ui.selectable_value(
                            &mut self.connect_mode,
                            ConnectMode::Simulator,
                            "仿真器",
                        );
                        ui.selectable_value(
                            &mut self.connect_mode,
                            ConnectMode::Serial,
                            "串口设备",
                        );
                    });
                    match self.connect_mode {
                        ConnectMode::Simulator => {
                            ui.horizontal(|ui| {
                                ui.label("固件");
                                for (fw, label) in firmware_choices() {
                                    ui.selectable_value(&mut self.firmware, fw, label);
                                }
                            });
                        }
                        ConnectMode::Serial => {
                            if self.connected {
                                ui.horizontal(|ui| {
                                    ui.label("串口");
                                    ui.label(
                                        egui::RichText::new(self.serial_port.as_str()).monospace(),
                                    );
                                    ui.label(
                                        egui::RichText::new(format!("@ {}", self.serial_baud))
                                            .weak(),
                                    );
                                });
                            } else {
                                ui.horizontal(|ui| {
                                    ui.label("串口");
                                    egui::ComboBox::from_id_salt("serial_port_combo")
                                        .selected_text(if self.serial_port.is_empty() {
                                            "（无可用串口）".to_string()
                                        } else {
                                            self.serial_port.clone()
                                        })
                                        .width(120.0)
                                        .show_ui(ui, |ui| {
                                            for port in &self.serial_ports {
                                                ui.selectable_value(
                                                    &mut self.serial_port,
                                                    port.clone(),
                                                    port,
                                                );
                                            }
                                        });
                                    if ui.small_button("刷新").clicked() {
                                        self.refresh_serial_ports();
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.label("波特率");
                                    egui::ComboBox::from_id_salt("serial_baud_combo")
                                        .selected_text(self.serial_baud.to_string())
                                        .width(96.0)
                                        .show_ui(ui, |ui| {
                                            let mut bauds = COMMON_BAUDS.to_vec();
                                            if !bauds.contains(&self.serial_baud) {
                                                bauds.push(self.serial_baud);
                                            }
                                            for baud in bauds {
                                                ui.selectable_value(
                                                    &mut self.serial_baud,
                                                    baud,
                                                    baud.to_string(),
                                                );
                                            }
                                        });
                                });
                                ui.horizontal(|ui| {
                                    ui.label("固件");
                                    egui::ComboBox::from_id_salt("serial_fw_combo")
                                        .selected_text(match self.serial_firmware {
                                            None => "自动识别",
                                            Some(fw) => firmware_label(fw),
                                        })
                                        .width(110.0)
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(
                                                &mut self.serial_firmware,
                                                None,
                                                "自动识别",
                                            );
                                            for (fw, label) in firmware_choices() {
                                                ui.selectable_value(
                                                    &mut self.serial_firmware,
                                                    Some(fw),
                                                    label,
                                                );
                                            }
                                        });
                                });
                                if let Some(err) = &self.serial_port_error {
                                    ui.label(
                                        egui::RichText::new(format!("串口枚举：{err}"))
                                            .small()
                                            .color(DANGER),
                                    );
                                }
                            }
                        }
                    }
                    ui.horizontal(|ui| {
                        let busy = self.device_busy();
                        if !self.connected {
                            let connecting = busy && self.device_activity == Some("连接中");
                            if ui
                                .add_enabled(
                                    !busy,
                                    egui::Button::new(if connecting {
                                        "连接中…"
                                    } else {
                                        "连接"
                                    }),
                                )
                                .clicked()
                            {
                                self.request_connect();
                            }
                            if busy {
                                ui.spinner();
                                if let Some(activity) = self.device_activity {
                                    ui.label(egui::RichText::new(activity).small().weak());
                                }
                            }
                        } else if ui.add_enabled(!busy, egui::Button::new("断开")).clicked() {
                            self.disconnect();
                        }
                        let sending = self.app.state == SessionState::Sending;
                        if busy && sending {
                            if ui
                                .button(egui::RichText::new("取消作业").color(DANGER))
                                .clicked()
                            {
                                if let Some(flag) = &self.device_cancel {
                                    flag.store(true, Ordering::SeqCst);
                                }
                            }
                        } else {
                            let blocking_msg = self.validation.as_ref().and_then(|v| {
                                v.is_blocking()
                                    .then(|| format!("预检未通过：{}", v.blocking_summary()))
                            });
                            let blocking = blocking_msg.is_some();
                            let send = ui.add_enabled(
                                self.connected && !busy && !blocking,
                                egui::Button::new("下发作业"),
                            );
                            let send = match &blocking_msg {
                                Some(msg) => send.on_disabled_hover_text(msg),
                                None => send.on_disabled_hover_text("连接设备并生成预览后下发作业"),
                            };
                            if send.clicked() {
                                self.request_send_job();
                            }
                        }
                    });
                    if self.connected {
                        if let Some(banner) = &self.device_banner {
                            ui.label(
                                egui::RichText::new(format!("● 已连接 {banner}"))
                                    .small()
                                    .color(OK),
                            );
                        }
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label("点动步长 mm");
                        ui.add(
                            egui::DragValue::new(&mut self.jog_step)
                                .speed(0.1)
                                .range(0.1..=50.0),
                        );
                    });
                    ui.horizontal(|ui| {
                        // 后台任务持有会话期间禁用一切手动设备操作
                        let idle_connected = self.connected && !self.device_busy();
                        let feed = self.app.workspace.settings.jog_speed;
                        let d = self.jog_step;
                        if ui
                            .add_enabled(idle_connected, egui::Button::new("X−"))
                            .clicked()
                        {
                            self.spawn_device_command(DeviceCommand::Jog {
                                dx: -d,
                                dy: 0.0,
                                feed,
                            });
                        }
                        if ui
                            .add_enabled(idle_connected, egui::Button::new("X+"))
                            .clicked()
                        {
                            self.spawn_device_command(DeviceCommand::Jog {
                                dx: d,
                                dy: 0.0,
                                feed,
                            });
                        }
                        if ui
                            .add_enabled(idle_connected, egui::Button::new("Y−"))
                            .clicked()
                        {
                            self.spawn_device_command(DeviceCommand::Jog {
                                dx: 0.0,
                                dy: -d,
                                feed,
                            });
                        }
                        if ui
                            .add_enabled(idle_connected, egui::Button::new("Y+"))
                            .clicked()
                        {
                            self.spawn_device_command(DeviceCommand::Jog {
                                dx: 0.0,
                                dy: d,
                                feed,
                            });
                        }
                        if ui
                            .add_enabled(idle_connected, egui::Button::new("回零"))
                            .clicked()
                        {
                            self.spawn_device_command(DeviceCommand::Home);
                        }
                    });
                    if ui
                        .add_enabled(
                            self.connected && !self.device_busy(),
                            egui::Button::new("写入机器设置"),
                        )
                        .clicked()
                    {
                        self.spawn_device_command(DeviceCommand::ApplySettings);
                    }
                    ui.separator();
                    egui::CollapsingHeader::new("机器档案与安全限位")
                        .default_open(true)
                        .show(ui, |ui| {
                            self.machine_profile_ui(ui);
                        });
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("命令日志").strong().size(15.0));
                        if ui.small_button("清空").clicked() {
                            self.log.clear();
                        }
                    });
                    egui::Frame::canvas(ui.style()).fill(CANVAS).show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(260.0)
                            .id_salt("log")
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                for line in &self.log {
                                    let color = if line.starts_with(">>>") {
                                        ACCENT
                                    } else if line.starts_with("<<<") {
                                        OK
                                    } else if line.starts_with("[错误]") {
                                        DANGER
                                    } else {
                                        MUTED
                                    };
                                    ui.label(
                                        egui::RichText::new(line)
                                            .monospace()
                                            .size(11.0)
                                            .color(color),
                                    );
                                }
                            });
                    });
                });
            });

        // 左侧：字库 + 当前标签页参数 + 页面设置
        egui::SidePanel::left("params")
            .default_width(300.0)
            .resizable(true)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(format!("{} · 参数", self.tab.label()))
                            .strong()
                            .size(15.0),
                    );
                    ui.add_space(4.0);
                    self.select_font_from_combo(ui);
                    ui.checkbox(&mut self.font_fallback, "字库回退（逐字找可用字库）");
                    ui.separator();
                    tabs::params_ui(self.tab, &mut self.tabs, ui);
                    ui.separator();
                    egui::CollapsingHeader::new("页面设置")
                        .default_open(false)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label("页面 mm");
                                ui.add(
                                    egui::DragValue::new(&mut self.tabs.page_w)
                                        .speed(1.0)
                                        .range(20.0..=1000.0),
                                );
                                ui.label("×");
                                ui.add(
                                    egui::DragValue::new(&mut self.tabs.page_h)
                                        .speed(1.0)
                                        .range(20.0..=1000.0),
                                );
                            });
                            ui.horizontal(|ui| {
                                if ui.small_button("A4").clicked() {
                                    self.tabs.page_w = 209.0;
                                    self.tabs.page_h = 296.0;
                                }
                                if ui.small_button("A5").clicked() {
                                    self.tabs.page_w = 148.0;
                                    self.tabs.page_h = 210.0;
                                }
                                if ui.small_button("16开").clicked() {
                                    self.tabs.page_w = 184.0;
                                    self.tabs.page_h = 260.0;
                                }
                                if ui.small_button("32开").clicked() {
                                    self.tabs.page_w = 130.0;
                                    self.tabs.page_h = 184.0;
                                }
                            });
                            ui.add(
                                egui::Slider::new(&mut self.tabs.margin_left, 0.0..=60.0)
                                    .text("左边距"),
                            );
                            ui.add(
                                egui::Slider::new(&mut self.tabs.margin_right, 0.0..=60.0)
                                    .text("右边距"),
                            );
                            ui.add(
                                egui::Slider::new(&mut self.tabs.margin_top, 0.0..=60.0)
                                    .text("上边距"),
                            );
                            ui.add(
                                egui::Slider::new(&mut self.tabs.margin_bottom, 0.0..=60.0)
                                    .text("下边距"),
                            );
                        });
                    ui.add_space(6.0);
                    if ui
                        .add_sized(
                            [ui.available_width(), 34.0],
                            egui::Button::new(egui::RichText::new("应用并预览").strong()),
                        )
                        .clicked()
                    {
                        self.refresh_preview();
                    }
                });
            });

        // 中央：预览
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("预览").strong().size(15.0));
                if self.preview_pending {
                    ui.spinner();
                    ui.label(egui::RichText::new("处理中…").small().weak());
                }
                if self.page_count > 1 {
                    if ui
                        .add_enabled(self.preview_page > 0, egui::Button::new("◀ 上一页"))
                        .clicked()
                    {
                        self.request_page(self.preview_page - 1);
                    }
                    ui.label(format!(
                        "第 {} / {} 页",
                        self.preview_page + 1,
                        self.page_count
                    ));
                    if ui
                        .add_enabled(
                            self.preview_page + 1 < self.page_count,
                            egui::Button::new("下一页 ▶"),
                        )
                        .clicked()
                    {
                        self.request_page(self.preview_page + 1);
                    }
                }
                if let Some(art) = &self.artwork {
                    ui.label(
                        egui::RichText::new(format!("{} 笔画", art.stroke_count()))
                            .small()
                            .weak(),
                    );
                }
            });
            ui.add_space(4.0);
            egui::Frame::canvas(ui.style())
                .fill(CANVAS)
                .corner_radius(8u8)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    egui::ScrollArea::both()
                        .id_salt("preview_scroll")
                        .show(ui, |ui| {
                            if let Some(texture) = &self.preview {
                                ui.centered_and_justified(|ui| {
                                    ui.add(egui::Image::new(egui::load::SizedTexture::new(
                                        texture.id(),
                                        egui::vec2(PREVIEW_W as f32, PREVIEW_H as f32),
                                    )));
                                });
                            } else {
                                ui.centered_and_justified(|ui| {
                                    ui.label(
                                        egui::RichText::new(
                                            "暂无预览：调整左侧参数后点击「应用并预览」",
                                        )
                                        .weak(),
                                    );
                                });
                            }
                        });
                });
            ui.add_space(6.0);
            self.preflight_card(ui);
        });

        // 预检告警确认框：存在非阻塞告警时，需要用户显式确认才会下发
        if self.confirm_send {
            let mut confirm = false;
            let mut cancel = false;
            egui::Window::new("预检警告")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .order(egui::Order::Foreground)
                .show(ctx, |ui| {
                    ui.label("作业预检存在以下告警（不会阻止下发），仍然要下发吗？");
                    ui.add_space(4.0);
                    if let Some(v) = &self.validation {
                        for issue in v.warnings() {
                            ui.label(format!("⚠ {}", issue.message));
                        }
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("仍然下发").clicked() {
                            confirm = true;
                        }
                        if ui.button("取消").clicked() {
                            cancel = true;
                        }
                    });
                });
            if confirm {
                self.confirm_send = false;
                self.try_send_job(true);
            }
            if cancel {
                self.confirm_send = false;
            }
        }
    }
}

impl WmApp {
    /// 机器档案：笔控模式、激光功率与安全限位（工作区域/速度/功率上限）。
    fn machine_profile_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("笔控");
            let profile = &mut self.app.workspace.profile;
            egui::ComboBox::from_id_salt("pen_mode_combo")
                .selected_text(pen_mode_label(profile.pen_mode))
                .width(120.0)
                .show_ui(ui, |ui| {
                    for mode in [
                        PenMode::Servo,
                        PenMode::ServoBachin,
                        PenMode::Stepper,
                        PenMode::Extruder,
                        PenMode::Laser,
                        PenMode::Fan,
                    ] {
                        ui.selectable_value(&mut profile.pen_mode, mode, pen_mode_label(mode));
                    }
                });
            ui.label("激光功率 S");
            ui.add(
                egui::DragValue::new(&mut profile.laser_power)
                    .speed(10.0)
                    .range(0..=100_000),
            );
        });
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new("安全限位（0 = 未配置/不限制；工作宽高用于越界拦截）")
                .small()
                .weak(),
        );
        let limits = &mut self.app.workspace.profile.limits;
        egui::Grid::new("machine_limits_grid")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                ui.label("工作宽 mm");
                ui.add(
                    egui::DragValue::new(&mut limits.width)
                        .speed(1.0)
                        .range(0.0..=5000.0),
                );
                ui.end_row();
                ui.label("工作高 mm");
                ui.add(
                    egui::DragValue::new(&mut limits.height)
                        .speed(1.0)
                        .range(0.0..=5000.0),
                );
                ui.end_row();
                ui.label("最大走线速度");
                ui.add(
                    egui::DragValue::new(&mut limits.max_feed_rate)
                        .speed(10.0)
                        .range(0..=100_000),
                );
                ui.end_row();
                ui.label("最大点动速度");
                ui.add(
                    egui::DragValue::new(&mut limits.max_jog_speed)
                        .speed(10.0)
                        .range(0..=100_000),
                );
                ui.end_row();
                ui.label("激光最大功率");
                ui.add(
                    egui::DragValue::new(&mut limits.max_laser_power)
                        .speed(10.0)
                        .range(0..=100_000),
                );
                ui.end_row();
            });
        if !limits.has_area() {
            ui.label(
                egui::RichText::new("未配置工作区域：越界检查仅告警，不会拦截下发")
                    .small()
                    .color(WARN),
            );
        }
    }

    /// 中央预览下方的「作业预检」卡片：统计 + 错误/告警列表。
    fn preflight_card(&self, ui: &mut egui::Ui) {
        egui::Frame::group(ui.style())
            .inner_margin(8.0)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("作业预检").strong());
                    match &self.validation {
                        None => {
                            ui.label(
                                egui::RichText::new("暂无作业：调整参数并预览后自动预检")
                                    .small()
                                    .weak(),
                            );
                        }
                        Some(v) => {
                            let stats = v.stats;
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} 笔画 · 绘制 {:.1} mm · 空移 {:.1} mm · 预计 {}",
                                    stats.strokes,
                                    stats.draw_mm,
                                    stats.travel_mm,
                                    format_duration(stats.estimated_secs)
                                ))
                                .small(),
                            );
                            if v.is_blocking() {
                                ui.label(egui::RichText::new("存在阻塞错误").small().color(DANGER));
                            } else if v.warnings().next().is_some() {
                                ui.label(egui::RichText::new("有告警").small().color(WARN));
                            } else {
                                ui.label(egui::RichText::new("通过").small().color(OK));
                            }
                        }
                    }
                });
                if let Some(v) = &self.validation {
                    for issue in v.blocking() {
                        ui.label(
                            egui::RichText::new(format!("✖ {}", issue.message))
                                .small()
                                .color(DANGER),
                        );
                    }
                    for issue in v.warnings() {
                        ui.label(
                            egui::RichText::new(format!("⚠ {}", issue.message))
                                .small()
                                .color(WARN),
                        );
                    }
                }
            });
    }

    fn select_font_from_combo(&mut self, ui: &mut egui::Ui) {
        let selected = self
            .app
            .fonts
            .fonts
            .get(self.selected_font)
            .map(|f| format!("{}（{} 字）", f.title, f.glyph_count()))
            .unwrap_or_else(|| "（未加载字库）".to_string());
        egui::ComboBox::from_id_salt("font_select")
            .selected_text(selected)
            .width(260.0)
            .show_ui(ui, |ui| {
                let fonts = &self.app.fonts.fonts;
                for (i, font) in fonts.iter().enumerate() {
                    ui.selectable_value(
                        &mut self.selected_font,
                        i,
                        format!("{}（{} 字）", font.title, font.glyph_count()),
                    );
                }
            });
    }
}
