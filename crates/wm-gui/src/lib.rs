//! `wm-gui`：基于 eframe/egui 的桌面界面（替代原 Swing + JOGL 界面）。
//!
//! 顶部为十个处理标签页（文字 / 字库 / 誊写模板 / 格子 / 波浪图 / 单线字 / 边缘图 /
//! 实心图 / SVG 矢量 / CAD 图纸），左侧为当前标签页参数与页面设置，中间为实时预览
//! （支持多页翻页），右侧为机器连接 / 点动 / 命令日志。整体采用深色靛蓝主题。
#![forbid(unsafe_code)]

mod tabs;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use eframe::egui;
use tabs::{Job, Tab, TabState};
use wm_app::{AppService, SessionState};
use wm_core::{Firmware, MachineProfile};
use wm_machine::testing::MockTransport;
use wm_machine::{DeviceDriver, FirmwareDriver, JobOutcome, MachineError, MachineEvent};
use wm_storage::Defaults;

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
            fonts.font_data.insert("cjk".to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(family).or_default().push("cjk".to_owned());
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
    /// 后台下发作业的完成通道：作业期间驱动被取出交给 tokio 任务，结束后归还。
    job_rx: Option<tokio::sync::oneshot::Receiver<(DeviceDriver, Result<JobOutcome, MachineError>)>>,
    /// 正在执行的作业的取消标志。
    job_cancel: Option<Arc<AtomicBool>>,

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
        for candidate in ["runtime/default.properties", "../runtime/default.properties", "default.properties"] {
            if std::path::Path::new(candidate).is_file() {
                if let Ok(d) = Defaults::load(std::path::Path::new(candidate)) {
                    defaults = d;
                    break;
                }
            }
        }
        let mut app = AppService::with_defaults(&defaults);
        let mut loaded_fonts = 0usize;
        for dir in ["gcodeFonts", "../gcodeFonts", "runtime/gcodeFonts", "../runtime/gcodeFonts"] {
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
            format!("就绪：已加载 {loaded_fonts} 个字库，固件 {}", firmware.as_str())
        } else {
            format!("就绪：未找到字库目录（gcodeFonts）；固件 {}", firmware.as_str())
        };

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("创建 tokio 运行时失败");

        let mut me = Self {
            app,
            rt,
            rx: None,
            connected: false,
            job_rx: None,
            job_cancel: None,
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
        me.refresh_preview(&cc.egui_ctx);
        me
    }

    fn select_font(&mut self) {
        if let Some(font) = self.app.fonts.fonts.get(self.selected_font) {
            self.app.font_name = Some(if font.title.is_empty() { font.name.clone() } else { font.title.clone() });
        }
    }

    fn push_log(&mut self, line: String) {
        self.log.push(line);
        if self.log.len() > 400 {
            let overflow = self.log.len() - 400;
            self.log.drain(..overflow);
        }
    }

    /// 渲染当前选中页到纹理（借用 artwork，避免整份克隆）。
    fn render_current_page(&mut self, ctx: &egui::Context) {
        let Some(artwork) = self.app.artwork.as_ref() else { return };
        self.page_count = artwork.pages.len();
        if self.page_count == 0 {
            self.preview = None;
            return;
        }
        self.preview_page = self.preview_page.min(self.page_count - 1);
        let page = &artwork.pages[self.preview_page];
        let viewport = wm_render::Viewport::fit(page.size, PREVIEW_W, PREVIEW_H, 14.0);
        let rgba = wm_render::render_page_rgba(page, &viewport);
        if rgba.len() == (PREVIEW_W * PREVIEW_H * 4) as usize {
            let image = egui::ColorImage::from_rgba_unmultiplied([PREVIEW_W as usize, PREVIEW_H as usize], &rgba);
            self.preview = Some(ctx.load_texture("preview", image, egui::TextureOptions::LINEAR));
        }
    }

    fn refresh_preview(&mut self, ctx: &egui::Context) {
        self.select_font();
        let job = self.tabs.job(self.tab, self.font_fallback);
        let result = match job {
            Job::Layout(params, input) => self.app.process(&input, &params),
            Job::Template(tpl) => self.app.process_template(&tpl),
            Job::Missing(msg) => {
                self.preview = None;
                self.page_count = 0;
                self.status = msg.to_string();
                return;
            }
        };
        match result {
            Ok(artwork) => {
                self.preview_page = 0;
                self.render_current_page(ctx);
                self.status = format!("预览已更新：{} 页 / {} 笔画", artwork.pages.len(), artwork.stroke_count());
            }
            Err(e) => {
                self.preview = None;
                self.page_count = 0;
                self.status = format!("处理失败：{e}");
            }
        }
    }

    fn export_gcode(&mut self) {
        self.select_font();
        let job = self.tabs.job(self.tab, self.font_fallback);
        let gcode = match job {
            Job::Layout(params, input) => match self.app.export_gcode(&input, &params) {
                Ok(g) => g,
                Err(e) => {
                    self.status = format!("导出失败：{e}");
                    return;
                }
            },
            Job::Template(tpl) => match self.app.process_template(&tpl) {
                Ok(art) => self.app.export_artwork_gcode(&art),
                Err(e) => {
                    self.status = format!("模板排版失败：{e}");
                    return;
                }
            },
            Job::Missing(msg) => {
                self.status = msg.to_string();
                return;
            }
        };
        let path = PathBuf::from(&self.gcode_path);
        match std::fs::write(&path, gcode.as_bytes()) {
            Ok(()) => self.status = format!("已导出 {}（{} 行 / {} 字节）", path.display(), gcode.lines().count(), gcode.len()),
            Err(e) => self.status = format!("写入 {} 失败：{e}", path.display()),
        }
    }

    fn export_png(&mut self) {
        // 借用 artwork 渲染，避免整份克隆
        let png = match self.app.artwork.as_ref() {
            Some(artwork) => self.app.render_png(artwork, 1200, 1600),
            None => {
                self.status = "尚无处理结果，请先预览".into();
                return;
            }
        };
        match png {
            Ok(png) => match std::fs::write(&self.png_path, &png) {
                Ok(()) => self.status = format!("已导出 {}（{} 字节）", self.png_path, png.len()),
                Err(e) => self.status = format!("写入 {} 失败：{e}", self.png_path),
            },
            Err(e) => self.status = format!("渲染失败：{e}"),
        }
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
            self.refresh_preview(ctx);
        } else if let Some(path) = &file.path {
            if self.tabs.load_file(&path.to_string_lossy()).is_ok() {
                self.refresh_preview(ctx);
            }
        }
    }

    fn connect_simulator(&mut self) {
        let mut profile = MachineProfile::for_firmware(self.firmware);
        profile.feed_rate = self.app.workspace.settings.feed_rate;
        profile.jog_speed = self.app.workspace.settings.jog_speed;
        profile.pen_up_pos = 12000;
        profile.pen_down_pos = 18000;
        profile.tool_on_delay = self.app.workspace.settings.tool_on_delay;
        profile.tool_off_delay = self.app.workspace.settings.tool_off_delay;
        self.app.workspace.profile = profile;
        let transport: Box<dyn wm_machine::Transport> = match self.firmware {
            Firmware::Grbl => Box::new(MockTransport::grbl()),
            Firmware::Marlin => Box::new(MockTransport::marlin()),
            Firmware::Ebb => Box::new(MockTransport::ebb()),
            Firmware::Kat => Box::new(MockTransport::kat()),
        };
        let (tx, rx) = wm_app::event_channel();
        let result = self.rt.block_on(self.app.connect(transport, tx));
        match result {
            Ok(info) => {
                self.rx = Some(rx);
                self.connected = true;
                self.status = format!("已连接仿真器：{} 版本 {:?}", info.firmware.as_str(), info.version);
            }
            Err(e) => {
                self.rx = Some(rx);
                self.status = format!("连接失败：{e}");
            }
        }
    }

    fn disconnect(&mut self) {
        let _ = self.rt.block_on(self.app.disconnect());
        self.connected = false;
        self.rx = None;
        self.status = "已断开".into();
    }

    /// 下发作业：把驱动与作业交给后台 tokio 任务，UI 线程不阻塞。
    ///
    /// 进度事件仍经既有通道流入（驱动持有 sink），每帧 `pump_events` 刷新；
    /// 作业结束后 `poll_job` 归还驱动并复位状态。执行中可点「取消作业」。
    fn send_job(&mut self) {
        if self.job_rx.is_some() {
            return; // 已有作业在执行
        }
        if self.app.toolpath.is_none() {
            self.export_gcode();
        }
        let Some(job) = self.app.toolpath.clone() else { return };
        let Some(mut driver) = self.app.take_driver() else {
            self.status = "未连接设备".into();
            return;
        };
        let cancel = driver.cancel_flag();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.job_cancel = Some(cancel);
        self.job_rx = Some(rx);
        self.app.state = SessionState::Sending;
        self.status = "下发中…".into();
        self.rt.spawn(async move {
            let result = driver.run_job(&job).await;
            let _ = tx.send((driver, result));
        });
    }

    /// 每帧检查后台作业是否结束：归还驱动、复位会话状态。
    fn poll_job(&mut self) {
        let Some(rx) = self.job_rx.as_mut() else { return };
        match rx.try_recv() {
            Ok((driver, result)) => {
                self.app.restore_driver(driver);
                self.job_rx = None;
                self.job_cancel = None;
                match result {
                    Ok(outcome) => {
                        self.app.state = if outcome == JobOutcome::Completed {
                            SessionState::Preview
                        } else {
                            SessionState::Idle
                        };
                        self.status = format!("作业结束：{outcome:?}");
                    }
                    Err(e) => {
                        self.app.state = SessionState::Failed;
                        self.app.last_error = Some(e.to_string());
                        self.status = format!("下发失败：{e}");
                    }
                }
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {}
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                // 后台任务异常退出（驱动已丢失）：复位并标记断开
                self.job_rx = None;
                self.job_cancel = None;
                self.connected = false;
                self.app.state = SessionState::Failed;
                self.status = "作业任务异常结束".into();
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
                    MachineEvent::Progress { sent, total } => self.status = format!("下发中：{sent}/{total}"),
                    MachineEvent::JobFinished(outcome) => {
                        self.status = format!("作业结束：{outcome:?}");
                        self.push_log(format!("[完成] {outcome:?}"));
                    }
                    MachineEvent::Connected { firmware, .. } => {
                        self.connected = true;
                        self.status = format!("已连接：{}", firmware.as_str());
                    }
                    MachineEvent::Disconnected => self.connected = false,
                    MachineEvent::Status { state, .. } => self.status = format!("设备状态：{state}"),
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
        } else {
            self.connected = false;
        }
    }
}

impl eframe::App for WmApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump_events();
        self.poll_job();
        // 作业执行中保持刷新，及时呈现进度与完成状态
        if self.job_rx.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        self.handle_drops(ctx);

        // 加载新文件后自动刷新预览
        if TabState::tab_needs_file(self.tab) {
            let sig = self.tabs.file_data.as_ref().map(|d| d.len());
            if sig.is_some() && sig != self.last_file_sig {
                self.last_file_sig = sig;
                self.refresh_preview(ctx);
            }
        }

        // 顶部：标题 + 全局动作
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("✍ writing-machine").size(20.0).strong().color(ACCENT));
                ui.label(egui::RichText::new("奎享书写 · Rust 重写").small().weak());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("导出 PNG").clicked() {
                        self.export_png();
                    }
                    if ui.button("导出 G-code").clicked() {
                        self.export_gcode();
                    }
                    if ui.button("刷新预览").clicked() {
                        self.refresh_preview(ctx);
                    }
                    ui.add(egui::TextEdit::singleline(&mut self.png_path).desired_width(110.0));
                    ui.add(egui::TextEdit::singleline(&mut self.gcode_path).desired_width(130.0));
                    ui.label(egui::RichText::new("输出").small().weak());
                });
            });
            ui.add_space(4.0);
            // 标签页栏
            egui::ScrollArea::horizontal().id_salt("tabbar").show(ui, |ui| {
                ui.horizontal(|ui| {
                    for t in Tab::ALL {
                        let selected = self.tab == t;
                        let label = egui::RichText::new(t.label()).size(14.0);
                        let label = if selected { label.strong().color(egui::Color32::WHITE) } else { label.color(MUTED) };
                        if ui.selectable_label(selected, label).clicked() {
                            self.tab = t;
                            self.last_file_sig = None;
                            self.refresh_preview(ctx);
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
                    if self.app.state == SessionState::Sending {
                        ui.spinner();
                    }
                    ui.label(egui::RichText::new(format!("{:?}", self.app.state)).small().weak());
                    ui.label(egui::RichText::new(format!("{} 页", self.page_count)).small().weak());
                });
            });
            ui.add_space(3.0);
        });

        // 右侧：机器控制 + 日志
        egui::SidePanel::right("machine").default_width(280.0).resizable(true).show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.add_space(4.0);
                ui.label(egui::RichText::new("机器控制").strong().size(15.0));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("固件");
                    for (fw, label) in [
                        (Firmware::Grbl, "Grbl"),
                        (Firmware::Marlin, "Marlin"),
                        (Firmware::Ebb, "EBB"),
                        (Firmware::Kat, "KAT"),
                    ] {
                        ui.selectable_value(&mut self.firmware, fw, label);
                    }
                });
                ui.horizontal(|ui| {
                    let busy = self.job_rx.is_some();
                    if !self.connected {
                        if ui.button("连接仿真器").clicked() {
                            self.connect_simulator();
                        }
                    } else if ui.add_enabled(!busy, egui::Button::new("断开")).clicked() {
                        self.disconnect();
                    }
                    if busy {
                        if ui.button(egui::RichText::new("取消作业").color(DANGER)).clicked() {
                            if let Some(flag) = &self.job_cancel {
                                flag.store(true, Ordering::SeqCst);
                            }
                        }
                    } else if ui.add_enabled(self.connected, egui::Button::new("下发作业")).clicked() {
                        self.send_job();
                    }
                });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("点动步长 mm");
                    ui.add(egui::DragValue::new(&mut self.jog_step).speed(0.1).range(0.1..=50.0));
                });
                ui.horizontal(|ui| {
                    // 作业执行中驱动已被后台任务持有：禁用一切手动设备操作
                    let idle_connected = self.connected && self.job_rx.is_none();
                    if ui.add_enabled(idle_connected, egui::Button::new("X−")).clicked() {
                        let d = self.jog_step;
                        let _ = self.rt.block_on(self.app.jog(-d, 0.0));
                    }
                    if ui.add_enabled(idle_connected, egui::Button::new("X+")).clicked() {
                        let d = self.jog_step;
                        let _ = self.rt.block_on(self.app.jog(d, 0.0));
                    }
                    if ui.add_enabled(idle_connected, egui::Button::new("Y−")).clicked() {
                        let d = self.jog_step;
                        let _ = self.rt.block_on(self.app.jog(0.0, -d));
                    }
                    if ui.add_enabled(idle_connected, egui::Button::new("Y+")).clicked() {
                        let d = self.jog_step;
                        let _ = self.rt.block_on(self.app.jog(0.0, d));
                    }
                    if ui.add_enabled(idle_connected, egui::Button::new("回零")).clicked() {
                        let _ = self.rt.block_on(self.app.home());
                    }
                });
                if ui.add_enabled(self.connected && self.job_rx.is_none(), egui::Button::new("写入机器设置")).clicked() {
                    let _ = self.rt.block_on(self.app.apply_settings());
                }
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("命令日志").strong().size(15.0));
                    if ui.small_button("清空").clicked() {
                        self.log.clear();
                    }
                });
                egui::Frame::canvas(ui.style()).fill(CANVAS).show(ui, |ui| {
                    egui::ScrollArea::vertical().max_height(260.0).id_salt("log").stick_to_bottom(true).show(ui, |ui| {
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
                            ui.label(egui::RichText::new(line).monospace().size(11.0).color(color));
                        }
                    });
                });
            });
        });

        // 左侧：字库 + 当前标签页参数 + 页面设置
        egui::SidePanel::left("params").default_width(300.0).resizable(true).show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.add_space(4.0);
                ui.label(egui::RichText::new(format!("{} · 参数", self.tab.label())).strong().size(15.0));
                ui.add_space(4.0);
                self.select_font_from_combo(ui);
                ui.checkbox(&mut self.font_fallback, "字库回退（逐字找可用字库）");
                ui.separator();
                tabs::params_ui(self.tab, &mut self.tabs, ui);
                ui.separator();
                egui::CollapsingHeader::new("页面设置").default_open(false).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("页面 mm");
                        ui.add(egui::DragValue::new(&mut self.tabs.page_w).speed(1.0).range(20.0..=1000.0));
                        ui.label("×");
                        ui.add(egui::DragValue::new(&mut self.tabs.page_h).speed(1.0).range(20.0..=1000.0));
                    });
                    ui.horizontal(|ui| {
                        if ui.small_button("A4").clicked() { self.tabs.page_w = 209.0; self.tabs.page_h = 296.0; }
                        if ui.small_button("A5").clicked() { self.tabs.page_w = 148.0; self.tabs.page_h = 210.0; }
                        if ui.small_button("16开").clicked() { self.tabs.page_w = 184.0; self.tabs.page_h = 260.0; }
                        if ui.small_button("32开").clicked() { self.tabs.page_w = 130.0; self.tabs.page_h = 184.0; }
                    });
                    ui.add(egui::Slider::new(&mut self.tabs.margin_left, 0.0..=60.0).text("左边距"));
                    ui.add(egui::Slider::new(&mut self.tabs.margin_right, 0.0..=60.0).text("右边距"));
                    ui.add(egui::Slider::new(&mut self.tabs.margin_top, 0.0..=60.0).text("上边距"));
                    ui.add(egui::Slider::new(&mut self.tabs.margin_bottom, 0.0..=60.0).text("下边距"));
                });
                ui.add_space(6.0);
                if ui.add_sized([ui.available_width(), 34.0], egui::Button::new(egui::RichText::new("应用并预览").strong())).clicked() {
                    self.refresh_preview(ctx);
                }
            });
        });

        // 中央：预览
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("预览").strong().size(15.0));
                if self.page_count > 1 {
                    if ui.add_enabled(self.preview_page > 0, egui::Button::new("◀ 上一页")).clicked() {
                        self.preview_page -= 1;
                        self.render_current_page(ctx);
                    }
                    ui.label(format!("第 {} / {} 页", self.preview_page + 1, self.page_count));
                    if ui.add_enabled(self.preview_page + 1 < self.page_count, egui::Button::new("下一页 ▶")).clicked() {
                        self.preview_page += 1;
                        self.render_current_page(ctx);
                    }
                }
                if let Some(art) = &self.app.artwork {
                    ui.label(egui::RichText::new(format!("{} 笔画", art.stroke_count())).small().weak());
                }
            });
            ui.add_space(4.0);
            egui::Frame::canvas(ui.style()).fill(CANVAS).corner_radius(8u8).inner_margin(10.0).show(ui, |ui| {
                egui::ScrollArea::both().id_salt("preview_scroll").show(ui, |ui| {
                    if let Some(texture) = &self.preview {
                        ui.centered_and_justified(|ui| {
                            ui.add(egui::Image::new(egui::load::SizedTexture::new(
                                texture.id(),
                                egui::vec2(PREVIEW_W as f32, PREVIEW_H as f32),
                            )));
                        });
                    } else {
                        ui.centered_and_justified(|ui| {
                            ui.label(egui::RichText::new("暂无预览：调整左侧参数后点击「应用并预览」").weak());
                        });
                    }
                });
            });
        });
    }
}

impl WmApp {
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