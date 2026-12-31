//! `wm-app`：用例编排与会话状态（替代原 `KenjoyDraw` 中的事件粘合与对话框流程）。
//!
//! 对 GUI / CLI 暴露粗粒度用例：
//! 打开/输入 → `process`（排版）→ `preview`/`render_png` → `plan`/`export_gcode` → `connect`/`send_job`（下发）。
//! 界面层（`wm-cli` / `wm-gui`）只与本 crate 交互，不直接拼装底层调用。
//!
//! - [`device`]：连接目标（仿真器/真实串口）、固件识别与 [`DeviceSession`] 会话句柄。
//! - [`worker`]：后台排版/渲染/导出的 [`PreviewWorker`]，界面线程只提交任务与取回结果。
//! - [`project`]：项目文件 `.wmp`（zip 容器）、自动保存与最近打开列表。
//! - [`sim`]：作业模拟时间线（带回放时长的运动段，耗时统计与预检一致）。
#![forbid(unsafe_code)]

pub mod device;
pub mod project;
pub mod sim;
pub mod worker;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub use device::{
    list_serial_ports, ConnectRequest, ConnectTarget, DeviceCommand, DeviceOutcome, DeviceResult,
    DeviceSession,
};
pub use project::{
    Job, Project, ProjectResource, ProjectService, ProjectTabState, TabId, PROJECT_EXTENSION,
    PROJECT_VERSION,
};
pub use sim::{SimKind, SimSegment, Simulation};
pub use worker::{
    render_export_png, GcodeExport, PreviewWorker, ProcessJob, ProcessKind, WorkerOutcome,
};

// 供界面层使用的公开数据类型（界面层无需直接依赖这些底层 crate）。
pub use wm_core::MachineLimits;
pub use wm_gcode::{validate_job, IssueCode, JobStats, JobValidation, Toolpath, ValidationIssue};
pub use wm_layout::{CopyTemplate, IndentKind, TextItem};
pub use wm_machine::{FirmwareInfo, JobOutcome, MachineEvent};
pub use wm_storage::Defaults;

use wm_core::{
    AppSettings, Artwork, Error, LayoutParams, MachineProfile, ProcessContext, Result, SourceInput,
    TextParams,
};
pub use wm_font::FontLibrary;
use wm_gcode::{dialect_for, emit_program, plan, DialectConfig, PlanOptions};
use wm_machine::event::EventSink;
use wm_machine::transport::Transport;

/// 当前会话的工作区：用户设置 + 当前机器档案。
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Workspace {
    pub settings: AppSettings,
    pub profile: MachineProfile,
}

impl Workspace {
    /// 由 `default.properties` 风格的默认值构造工作区。
    pub fn from_defaults(defaults: &Defaults) -> Self {
        let mut ws = Self::default();
        defaults.apply_to_settings(&mut ws.settings);
        defaults.apply_to_profile(&mut ws.profile);
        ws
    }

    /// 组装排版上下文。
    pub fn context(&self) -> ProcessContext<'_> {
        ProcessContext {
            settings: &self.settings,
            profile: &self.profile,
        }
    }

    /// 组装方言配置（含起止自定义代码）。
    pub fn dialect_config(&self) -> DialectConfig {
        DialectConfig::new(self.profile.clone()).with_script(
            self.settings.start_gcode.clone(),
            self.settings.end_gcode.clone(),
        )
    }
}

/// 仅扫描字库目录并返回字库集合，不修改任何会话状态（供后台任务预扫描使用）。
pub fn scan_font_dir(dir: &Path) -> Result<FontLibrary> {
    let (library, _report) = FontLibrary::scan_dir_reporting(dir)?;
    Ok(library)
}

/// 会话状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionState {
    #[default]
    Idle,
    Processing,
    Preview,
    Sending,
    Failed,
}

/// 应用服务：持有工作区、字库、最近一次处理结果与在线设备连接。
pub struct AppService {
    pub workspace: Workspace,
    /// 字库以 `Arc` 共享：排版引擎只读使用，避免每次排版深拷贝整份字库。
    pub fonts: Arc<FontLibrary>,
    /// `Text` 模式优先使用的字库名（`None` 用字库列表第一个）。
    pub font_name: Option<String>,
    pub state: SessionState,
    /// 最近一次排版结果。
    pub artwork: Option<Artwork>,
    /// 最近一次生成的动作序列。
    pub toolpath: Option<Toolpath>,
    /// 最近一次导出的 G-code 文本。
    pub last_gcode: Option<String>,
    /// 当前设备会话（连接后存在）。
    session: Option<DeviceSession>,
    /// 最近一次错误信息。
    pub last_error: Option<String>,
}

impl Default for AppService {
    fn default() -> Self {
        Self::new()
    }
}

impl AppService {
    pub fn new() -> Self {
        Self {
            workspace: Workspace::default(),
            fonts: Arc::new(FontLibrary::default()),
            font_name: None,
            state: SessionState::Idle,
            artwork: None,
            toolpath: None,
            last_gcode: None,
            session: None,
            last_error: None,
        }
    }

    /// 用默认值（如内置默认或读取的 `default.properties`）初始化工作区。
    pub fn with_defaults(defaults: &Defaults) -> Self {
        let mut app = Self::new();
        app.workspace = Workspace::from_defaults(defaults);
        app
    }

    /// 扫描目录加载全部 `.gfont` 字库，返回成功数量；损坏文件被跳过。
    ///
    /// 目录中没有任何可用字库（返回 0）时保留当前已加载的字库，避免误选空目录把
    /// 会话字库清空；需要后台预扫描时可用 [`scan_font_dir`]。
    pub fn load_font_dir(&mut self, dir: &Path) -> Result<usize> {
        let library = scan_font_dir(dir)?;
        let n = library.len();
        if n > 0 {
            self.fonts = Arc::new(library);
        }
        Ok(n)
    }

    /// 直接装入内存字库（测试或字库工具用）；接受 `FontLibrary` 或共享的 `Arc<FontLibrary>`。
    pub fn set_fonts(&mut self, fonts: impl Into<Arc<FontLibrary>>) {
        self.fonts = fonts.into();
    }

    /// 组装当前会话环境下的排版任务快照（可交给后台 [`PreviewWorker`] 执行）。
    pub fn process_job(&self, input: SourceInput, params: LayoutParams) -> ProcessJob {
        ProcessJob {
            kind: ProcessKind::Layout(params, input),
            fonts: self.fonts.clone(),
            font_name: self.font_name.clone(),
            settings: self.workspace.settings.clone(),
            profile: self.workspace.profile.clone(),
        }
    }

    /// 组装誊写模板排版任务快照。
    pub fn template_job(&self, tpl: CopyTemplate) -> ProcessJob {
        ProcessJob {
            kind: ProcessKind::Template(tpl),
            fonts: self.fonts.clone(),
            font_name: self.font_name.clone(),
            settings: self.workspace.settings.clone(),
            profile: self.workspace.profile.clone(),
        }
    }

    /// 排版：支持 `Text` / `FontText`（其余变体返回“尚未实现”错误）。
    pub fn process(&mut self, input: &SourceInput, params: &LayoutParams) -> Result<Artwork> {
        self.state = SessionState::Processing;
        let job = self.process_job(input.clone(), params.clone());
        self.finish_layout(job.layout())
    }

    /// 文字排版快捷入口。
    pub fn process_text(&mut self, text: &str, params: &TextParams) -> Result<Artwork> {
        self.process(
            &SourceInput::Text(text.to_string()),
            &LayoutParams::Text(params.clone()),
        )
    }

    /// 誊写模板排版快捷入口（多文本框 + 缩进）。
    pub fn process_template(&mut self, tpl: &CopyTemplate) -> Result<Artwork> {
        self.state = SessionState::Processing;
        let job = self.template_job(tpl.clone());
        self.finish_layout(job.layout())
    }

    fn finish_layout(&mut self, result: Result<Artwork>) -> Result<Artwork> {
        match result {
            Ok(artwork) => {
                self.apply_artwork(artwork.clone());
                Ok(artwork)
            }
            Err(e) => {
                self.last_error = Some(e.to_string());
                self.state = SessionState::Failed;
                Err(e)
            }
        }
    }

    /// 采纳一份新的排版结果（界面线程收到后台预览结果后调用）。
    pub fn apply_artwork(&mut self, artwork: Artwork) {
        self.artwork = Some(artwork);
        self.toolpath = None;
        self.last_gcode = None;
        self.last_error = None;
        self.state = SessionState::Preview;
    }

    /// 采纳后台导出的 G-code 与动作序列。
    pub fn apply_export(&mut self, toolpath: Toolpath, gcode: String) {
        self.toolpath = Some(toolpath);
        self.last_gcode = Some(gcode);
        if self.artwork.is_some() && self.state != SessionState::Sending {
            self.state = SessionState::Preview;
        }
    }

    /// 使已有动作序列与导出文本失效（提交新预览/导出前调用，避免下发旧作业）。
    pub fn invalidate_toolpath(&mut self) {
        self.toolpath = None;
        self.last_gcode = None;
    }

    /// 由 Artwork 生成动作序列（应用当前坐标变换、速度设置）。
    pub fn plan_artwork(&self, artwork: &Artwork) -> Toolpath {
        let options = PlanOptions {
            feed_rate: self.workspace.settings.feed_rate,
            jog_speed: self.workspace.settings.jog_speed,
            transform: self.workspace.profile.transform,
        };
        plan(artwork, &options)
    }

    /// 由 Artwork 导出 G-code 文本（含起止脚本）。
    pub fn export_artwork_gcode(&self, artwork: &Artwork) -> String {
        let toolpath = self.plan_artwork(artwork);
        let mut dialect = dialect_for(self.workspace.dialect_config());
        emit_program(&toolpath, dialect.as_mut())
    }

    /// 完整管线：输入 → 排版 → 动作序列 → G-code 文本；结果记录在会话中。
    pub fn export_gcode(&mut self, input: &SourceInput, params: &LayoutParams) -> Result<String> {
        let artwork = self.process(input, params)?;
        let toolpath = self.plan_artwork(&artwork);
        let mut dialect = dialect_for(self.workspace.dialect_config());
        let text = emit_program(&toolpath, dialect.as_mut());
        self.toolpath = Some(toolpath);
        self.last_gcode = Some(text.clone());
        Ok(text)
    }

    /// 把一页/整份结果渲染为 PNG 字节（按 `max_width × max_height` 自适应缩放，留 12px 边距）。
    pub fn render_png(
        &self,
        artwork: &Artwork,
        max_width: u32,
        max_height: u32,
    ) -> Result<Vec<u8>> {
        render_export_png(artwork, max_width, max_height).map_err(Error::InvalidData)
    }

    // ---------------------------------------------------------------------------------
    // 设备连接与下发
    // ---------------------------------------------------------------------------------

    /// 连接设备（给定传输层：真实串口或仿真器），事件经 `sink` 上报。
    pub async fn connect(
        &mut self,
        transport: Box<dyn Transport>,
        sink: EventSink,
    ) -> Result<FirmwareInfo> {
        let request = self.connect_request(transport);
        match request.connect(sink).await {
            Ok((session, info)) => {
                self.session = Some(session);
                self.last_error = None;
                Ok(info)
            }
            Err(e) => {
                self.last_error = Some(e.to_string());
                self.state = SessionState::Failed;
                Err(Error::Machine(e.to_string()))
            }
        }
    }

    pub fn is_connected(&self) -> bool {
        self.session.is_some()
    }

    /// 断开设备；关闭会话失败时返回错误（会话仍会被释放）。
    pub async fn disconnect(&mut self) -> Result<()> {
        let result = match self.session.take() {
            Some(session) => session.disconnect().await,
            None => Ok(()),
        };
        if self.state == SessionState::Sending {
            self.state = SessionState::Idle;
        }
        result
    }

    /// 用当前机器档案与设置对给定动作序列做安全预检。
    pub fn validate_toolpath(&self, toolpath: &Toolpath) -> JobValidation {
        validate_job(toolpath, &self.workspace.profile, &self.workspace.settings)
    }

    /// 预检当前将要下发的作业：优先使用已生成的动作序列，否则按最近一次排版结果现场规划。
    pub fn validate_current_job(&self) -> Option<JobValidation> {
        if let Some(toolpath) = &self.toolpath {
            Some(self.validate_toolpath(toolpath))
        } else {
            self.artwork
                .as_ref()
                .map(|artwork| self.validate_toolpath(&self.plan_artwork(artwork)))
        }
    }

    /// 下发给定动作序列：先做安全预检（存在阻塞错误直接拒绝），进度/应答通过事件通道上报。
    pub async fn send_job(&mut self, job: &Toolpath) -> Result<JobOutcome> {
        let validation = self.validate_toolpath(job);
        if validation.is_blocking() {
            let message = format!("作业预检未通过：{}", validation.blocking_summary());
            self.last_error = Some(message.clone());
            return Err(Error::InvalidData(message));
        }
        self.dispatch_job(job).await
    }

    async fn dispatch_job(&mut self, job: &Toolpath) -> Result<JobOutcome> {
        self.sync_session_config();
        let session = self
            .session
            .as_mut()
            .ok_or_else(|| Error::Machine("未连接设备".into()))?;
        self.state = SessionState::Sending;
        match session.execute(DeviceCommand::SendJob(job.clone())).await {
            Ok(DeviceResult::Job(outcome)) => {
                self.state = if outcome == JobOutcome::Completed {
                    SessionState::Preview
                } else {
                    SessionState::Idle
                };
                Ok(outcome)
            }
            Ok(DeviceResult::Done) => Ok(JobOutcome::Completed),
            Err(e) => {
                self.last_error = Some(e.to_string());
                self.state = SessionState::Failed;
                Err(e)
            }
        }
    }

    /// 下发最近一次导出的作业（需先 `export_gcode` 或设置 `toolpath`）。
    ///
    /// 存在阻塞性预检错误时拒绝下发；仅有非阻塞告警时直接下发（需要二次确认请用
    /// [`Self::send_last_job_confirmed`]）。
    pub async fn send_last_job(&mut self) -> Result<JobOutcome> {
        let job = self
            .toolpath
            .clone()
            .ok_or_else(|| Error::Machine("尚未生成作业".into()))?;
        self.send_job(&job).await
    }

    /// 经用户确认后下发最近一次作业：阻塞错误一律拒绝；`allow_warnings = false` 时
    /// 存在告警也拒绝（返回 [`Error::InvalidData`]），`true` 表示用户已知晓告警。
    pub async fn send_last_job_confirmed(&mut self, allow_warnings: bool) -> Result<JobOutcome> {
        let job = self
            .toolpath
            .clone()
            .ok_or_else(|| Error::Machine("尚未生成作业".into()))?;
        let validation = self.validate_toolpath(&job);
        if validation.is_blocking() {
            let message = format!("作业预检未通过：{}", validation.blocking_summary());
            self.last_error = Some(message.clone());
            return Err(Error::InvalidData(message));
        }
        let warnings = validation.warnings().count();
        if !allow_warnings && warnings > 0 {
            let message = format!("作业预检有 {warnings} 条警告，需要确认后才能下发");
            self.last_error = Some(message.clone());
            return Err(Error::InvalidData(message));
        }
        self.dispatch_job(&job).await
    }

    /// 取当前连接的取消标志（作业执行中置 `true` 可中止）。
    pub fn cancel_flag(&self) -> Option<Arc<AtomicBool>> {
        self.session.as_ref().map(|s| s.cancel_flag())
    }

    /// 把当前工作区的机器档案与起止脚本同步到已连接会话的方言配置。
    fn sync_session_config(&mut self) {
        if self.session.is_some() {
            let config = self.workspace.dialect_config();
            if let Some(session) = self.session.as_mut() {
                session.apply_config(config);
            }
        }
    }

    /// 暂时取出设备会话（供界面层把长操作放到后台任务执行，避免阻塞 UI 线程）。
    ///
    /// 取出前会把当前工作区档案同步进会话方言；操作结束后必须用
    /// [`Self::restore_session`] 归还；取出期间 [`Self::is_connected`] 为 `false`，
    /// 其它设备操作会报“未连接设备”。
    pub fn take_session(&mut self) -> Option<DeviceSession> {
        self.sync_session_config();
        self.session.take()
    }

    /// 归还后台任务持有的设备会话；不覆盖会话取出期间用户对工作区档案的编辑。
    pub fn restore_session(&mut self, session: DeviceSession) {
        self.session = Some(session);
    }

    /// 请求取消正在执行的作业。
    pub fn cancel(&self) -> bool {
        match self.cancel_flag() {
            Some(flag) => {
                flag.store(true, Ordering::SeqCst);
                true
            }
            None => false,
        }
    }

    async fn session_exec(&mut self, command: DeviceCommand) -> Result<()> {
        self.sync_session_config();
        let session = self
            .session
            .as_mut()
            .ok_or_else(|| Error::Machine("未连接设备".into()))?;
        session.execute(command).await.map(|_| ())
    }

    /// 回零。
    pub async fn home(&mut self) -> Result<()> {
        self.session_exec(DeviceCommand::Home).await
    }

    /// 相对点动（mm）。
    pub async fn jog(&mut self, dx: f64, dy: f64) -> Result<()> {
        let feed = self.workspace.settings.jog_speed;
        self.session_exec(DeviceCommand::Jog { dx, dy, feed }).await
    }

    /// 把当前机器档案写入设备（Grbl `$30/$31/$6`、EBB `SC`）。
    pub async fn apply_settings(&mut self) -> Result<()> {
        self.session_exec(DeviceCommand::ApplySettings).await
    }

    /// 发送一行原始命令。
    pub async fn send_raw(&mut self, line: &str) -> Result<()> {
        self.session_exec(DeviceCommand::SendRaw(line.to_string()))
            .await
    }
}

/// 方便界面层：新建一个事件通道。
pub fn event_channel() -> (
    EventSink,
    tokio::sync::mpsc::UnboundedReceiver<MachineEvent>,
) {
    tokio::sync::mpsc::unbounded_channel()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wm_core::{Align, Firmware, PageTemplate, PenMode, Point, Polyline, Stroke};
    use wm_font::{Gfont, Glyph};
    use wm_machine::testing::MockTransport;

    fn demo_font() -> Gfont {
        let square = |c: char| {
            Glyph::from_raw(
                c,
                &[0.0f32, -10.0, 10.0, -10.0, 10.0, 0.0, 0.0, 0.0, 0.0, -10.0],
                &[0, 1, 1, 1, 1],
            )
        };
        Gfont::from_glyphs("demo", "演示", 100, vec![square('中'), square('文')])
    }

    fn text_params() -> TextParams {
        TextParams {
            page: PageTemplate {
                width: 100.0,
                height: 100.0,
                left: 10.0,
                right: 10.0,
                top: 5.0,
                bottom: 5.0,
                rotation: 0.0,
            },
            font_size: 100.0,
            line_height: 1.0,
            letter_spacing: 0.0,
            align: Align::Left,
            first_line_indent: 0.0,
            hanging_indent: 0.0,
        }
    }

    fn app() -> AppService {
        let mut app = AppService::with_defaults(&Defaults::builtin());
        app.set_fonts(FontLibrary::new(vec![demo_font()]));
        app
    }

    #[test]
    fn defaults_fill_workspace_from_original_properties() {
        let app = AppService::with_defaults(&Defaults::builtin());
        // builtin 的 machine=kvenjoy 不是固件名 → 回落到默认 Grbl
        assert_eq!(app.workspace.profile.firmware, Firmware::Grbl);
        assert_eq!(app.workspace.profile.pen_up_pos, 12000);
        assert_eq!(app.workspace.profile.pen_down_pos, 18000);
        assert_eq!(app.workspace.profile.feed_rate, 1500);
        assert_eq!(app.workspace.profile.jog_speed, 2500);
        assert_eq!(app.workspace.settings.feed_rate, 1500);
        assert_eq!(app.workspace.settings.jog_speed, 2500);
        assert_eq!(app.workspace.settings.tool_on_delay, 0.2);
        assert_eq!(app.workspace.settings.tool_off_delay, 0.2);
        assert_eq!(app.workspace.profile.tool_on_delay, 0.2);
        let _ = Polyline {
            points: vec![],
            closed: false,
        };
    }

    #[test]
    fn text_to_gcode_pipeline_sets_session_state() {
        let mut app = app();
        let gcode = app
            .export_gcode(
                &SourceInput::Text("中文".into()),
                &LayoutParams::Text(text_params()),
            )
            .unwrap();
        assert_eq!(app.state, SessionState::Preview);
        assert!(app.toolpath.is_some());
        assert!(app.last_gcode.is_some());
        // 默认 builtin 档案为 Grbl（行结束 CRLF）
        assert!(gcode.contains("\r\n"), "Grbl 应使用 CRLF");
        let lines: Vec<&str> = gcode.lines().collect();
        assert!(lines.contains(&"G21"));
        assert!(lines.contains(&"G90"));
        assert!(lines.contains(&"F1500"));
        assert!(lines.iter().any(|l| l.starts_with("G0 X")));
        // 每个字形是闭合方块（4 条边）→ 两个字形至少 8 段 G1 走线
        let linear_moves = lines.iter().filter(|l| l.starts_with("G1 X")).count();
        assert!(linear_moves >= 8, "linear moves={linear_moves}");
    }

    #[test]
    fn process_text_failure_sets_failed_state() {
        let mut app = app();
        let err = app.process_text(
            "中",
            &TextParams {
                page: PageTemplate {
                    width: 20.0,
                    height: 100.0,
                    left: 10.0,
                    right: 10.0,
                    top: 5.0,
                    bottom: 5.0,
                    rotation: 0.0,
                },
                ..text_params()
            },
        );
        assert!(err.is_err());
        assert_eq!(app.state, SessionState::Failed);
        assert!(app.last_error.is_some());

        let mut no_fonts = AppService::new();
        assert!(no_fonts.process_text("中", &text_params()).is_err());
        assert_eq!(no_fonts.state, SessionState::Failed);
    }

    #[test]
    fn export_gcode_supports_all_firmwares() {
        for fw in [
            Firmware::Grbl,
            Firmware::Marlin,
            Firmware::Kat,
            Firmware::Ebb,
        ] {
            let mut app = app();
            app.workspace.profile = MachineProfile::for_firmware(fw);
            app.workspace.profile.feed_rate = 1200;
            app.workspace.profile.jog_speed = 2400;
            app.workspace.profile.pen_up_pos = 12000;
            app.workspace.profile.pen_down_pos = 18000;
            app.workspace.settings.feed_rate = 1200;
            app.workspace.settings.jog_speed = 2400;
            app.workspace.settings.start_gcode = "G28".into();
            app.workspace.settings.end_gcode = "M84".into();
            let gcode = app
                .export_gcode(
                    &SourceInput::Text("中".into()),
                    &LayoutParams::Text(text_params()),
                )
                .unwrap();
            if fw == Firmware::Kat {
                // KAT 的 begin 只绑定驱动（见 kat/a.java），不输出起始脚本；笔控固定 E0.2/E6
                assert!(gcode.contains("G1G90 E6F4000"), "{gcode}");
                assert!(gcode.contains("G0 Y420 F8000"), "{gcode}");
            } else {
                assert!(gcode.contains("G28"), "{fw:?}: {gcode}");
            }
            assert!(gcode.contains("M84"), "{fw:?}: {gcode}");
            if fw == Firmware::Ebb {
                assert!(gcode.contains("SP,0,200"), "{gcode}");
                assert!(gcode.contains("XM,"), "{gcode}");
            } else {
                assert!(gcode.contains("F1200"), "{fw:?}: {gcode}");
            }
        }
    }

    #[test]
    fn render_png_produces_png_bytes() {
        let mut app = app();
        let artwork = app.process_text("中文", &text_params()).unwrap();
        let png = app.render_png(&artwork, 400, 500).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[tokio::test]
    async fn connect_and_send_job_with_grbl_simulator() {
        let mut app = app();
        app.workspace.profile = MachineProfile::for_firmware(Firmware::Grbl);
        app.workspace.profile.feed_rate = 1000;
        app.workspace.profile.jog_speed = 2000;
        app.workspace.profile.pen_up_pos = 12000;
        app.workspace.profile.pen_down_pos = 18000;
        let (tx, mut rx) = event_channel();
        let info = app
            .connect(Box::new(MockTransport::grbl()), tx)
            .await
            .unwrap();
        assert_eq!(info.firmware, Firmware::Grbl);
        assert_eq!(info.version.as_deref(), Some("1.1f"));
        assert!(app.is_connected());

        app.export_gcode(
            &SourceInput::Text("中".into()),
            &LayoutParams::Text(text_params()),
        )
        .unwrap();
        let outcome = app.send_last_job().await.unwrap();
        assert_eq!(outcome, JobOutcome::Completed);
        assert_eq!(app.state, SessionState::Preview);

        let mut saw_progress = false;
        let mut saw_finished = false;
        while let Ok(event) = rx.try_recv() {
            if matches!(event, MachineEvent::Progress { .. }) {
                saw_progress = true;
            }
            if event == MachineEvent::JobFinished(JobOutcome::Completed) {
                saw_finished = true;
            }
        }
        assert!(saw_progress && saw_finished);

        app.home().await.unwrap();
        app.jog(1.0, 2.0).await.unwrap();
        app.send_raw("G21").await.unwrap();
        app.apply_settings().await.unwrap();
        app.disconnect().await.unwrap();
        assert!(!app.is_connected());
        assert!(app.send_last_job().await.is_err());
    }

    #[tokio::test]
    async fn cancel_running_job_returns_cancelled() {
        let mut app = app();
        app.workspace.profile = MachineProfile::for_firmware(Firmware::Grbl);
        let (tx, _rx) = event_channel();
        app.connect(Box::new(MockTransport::grbl()), tx)
            .await
            .unwrap();
        app.export_gcode(
            &SourceInput::Text("中文".into()),
            &LayoutParams::Text(text_params()),
        )
        .unwrap();
        assert!(app.cancel());
        let outcome = app.send_last_job().await.unwrap();
        assert_eq!(outcome, JobOutcome::Cancelled);
        assert_eq!(app.state, SessionState::Idle);
    }

    #[test]
    fn loading_empty_font_dir_keeps_existing_fonts() {
        let mut app = app();
        let before = app.fonts.clone();
        let dir = std::env::temp_dir().join(format!("wm-empty-fonts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建空目录");
        let n = app.load_font_dir(&dir).expect("扫描空目录");
        assert_eq!(n, 0);
        assert!(Arc::ptr_eq(&before, &app.fonts), "空目录不应替换已加载字库");
        assert_eq!(app.fonts.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_font_dir_reads_real_gfonts_when_available() {
        // 优先 WM_TEST_FONT_DIR 环境变量，其次仓库同级/原版运行时的 gcodeFonts
        let dir = std::env::var("WM_TEST_FONT_DIR")
            .ok()
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_dir())
            .or_else(|| {
                let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
                ["gcodeFonts", "kuixian-engraving/runtime/gcodeFonts"]
                    .iter()
                    .map(|c| root.join(c))
                    .find(|p| p.is_dir())
            });
        let Some(dir) = dir else {
            eprintln!("跳过字库加载测试：未找到 gcodeFonts 目录（可用 WM_TEST_FONT_DIR 指定）");
            return;
        };
        let mut app = AppService::new();
        let count = app.load_font_dir(&dir).unwrap();
        assert!(count >= 10, "count={count}");
        // 宋体样本含「中」「文」
        let some_font = app
            .fonts
            .fonts
            .iter()
            .find(|f| f.has_char('中') && f.has_char('文'));
        assert!(some_font.is_some(), "样本中应存在含「中」「文」的字体");
    }

    #[test]
    fn plan_helpers_expose_toolpath_and_render() {
        let mut app = app();
        let artwork = app
            .process(
                &SourceInput::Bytes {
                    name: None,
                    data: "文".as_bytes().to_vec(),
                },
                &LayoutParams::FontText(text_params()),
            )
            .unwrap();
        let tp = app.plan_artwork(&artwork);
        assert!(!tp.actions.is_empty());
        let gcode = app.export_artwork_gcode(&artwork);
        assert!(gcode.contains("G21"));
        let _ = Point::ZERO;
        let _ = Stroke::new(vec![], false);
    }

    #[tokio::test]
    async fn connect_target_simulator_and_take_session_roundtrip() {
        let mut app = app();
        let (tx, _rx) = event_channel();
        let info = app
            .connect_target(
                ConnectTarget::Simulator {
                    firmware: Firmware::Ebb,
                },
                tx,
            )
            .await
            .unwrap();
        assert_eq!(info.firmware, Firmware::Ebb);
        assert!(app.is_connected());

        let mut session = app.take_session().expect("刚连接的会话应可取出");
        assert!(!app.is_connected());
        // 会话借出期间设备操作报未连接
        assert!(app.jog(1.0, 0.0).await.is_err());

        app.export_gcode(
            &SourceInput::Text("中".into()),
            &LayoutParams::Text(text_params()),
        )
        .unwrap();
        let job = app.toolpath.clone().unwrap();
        let feed = app.workspace.settings.jog_speed;
        assert_eq!(
            session
                .execute(DeviceCommand::Jog {
                    dx: 1.0,
                    dy: 0.0,
                    feed
                })
                .await
                .unwrap(),
            DeviceResult::Done
        );
        assert_eq!(
            session.execute(DeviceCommand::Home).await.unwrap(),
            DeviceResult::Done
        );
        assert_eq!(
            session.execute(DeviceCommand::ApplySettings).await.unwrap(),
            DeviceResult::Done
        );
        assert_eq!(
            session
                .execute(DeviceCommand::SendRaw("G21".into()))
                .await
                .unwrap(),
            DeviceResult::Done
        );
        let outcome = session.execute(DeviceCommand::SendJob(job)).await.unwrap();
        assert_eq!(outcome, DeviceResult::Job(JobOutcome::Completed));

        app.restore_session(session);
        assert!(app.is_connected());
        app.disconnect().await.unwrap();
        assert!(!app.is_connected());
    }

    #[test]
    fn process_job_snapshot_and_apply_helpers() {
        let mut app = app();
        let job = app.process_job(
            SourceInput::Text("中文".into()),
            LayoutParams::Text(text_params()),
        );
        let artwork = job.layout().unwrap();
        assert_eq!(artwork.stroke_count(), 2);

        app.apply_artwork(artwork);
        assert_eq!(app.state, SessionState::Preview);
        assert!(app.toolpath.is_none() && app.last_gcode.is_none());

        let current = app.artwork.clone().unwrap();
        let (toolpath, gcode) = job.plan_and_emit(&current);
        app.apply_export(toolpath, gcode);
        assert!(app.toolpath.is_some());
        assert!(app.last_gcode.as_deref().unwrap().contains("G21"));
        assert_eq!(app.state, SessionState::Preview);

        app.invalidate_toolpath();
        assert!(app.toolpath.is_none() && app.last_gcode.is_none());
    }

    #[cfg(not(feature = "serial"))]
    #[test]
    fn serial_without_feature_reports_helpful_error() {
        let err = list_serial_ports().unwrap_err().to_string();
        assert!(err.contains("serial"), "{err}");
        let mut app = app();
        let err = app
            .prepare_connect(ConnectTarget::Serial {
                port: "COM99".into(),
                baud: 115_200,
                firmware: None,
            })
            .err()
            .expect("未启用 serial 时打开串口应失败");
        assert!(err.to_string().contains("serial"), "{err}");
    }

    #[cfg(feature = "serial")]
    #[test]
    fn serial_feature_lists_ports_and_rejects_missing_port() {
        assert!(list_serial_ports().is_ok());
        let mut app = app();
        let err = app
            .prepare_connect(ConnectTarget::Serial {
                port: "COM_NOT_EXIST_999".into(),
                baud: 115_200,
                firmware: None,
            })
            .err()
            .expect("不存在的端口应失败");
        assert!(err.to_string().contains("打开串口"), "{err}");
    }

    #[tokio::test]
    async fn preflight_blocks_out_of_bounds_job_before_driver_runs() {
        use wm_gcode::{Action, Toolpath};

        let mut app = app();
        let (tx, mut rx) = event_channel();
        app.connect_target(
            ConnectTarget::Simulator {
                firmware: Firmware::Grbl,
            },
            tx,
        )
        .await
        .unwrap();
        app.workspace.profile.limits = MachineLimits {
            width: 100.0,
            height: 100.0,
            ..Default::default()
        };
        let job = Toolpath {
            actions: vec![
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(150.0, 0.0),
                },
                Action::PenDown,
                Action::Linear {
                    to: Point::new(150.0, 10.0),
                    feed: 1500,
                },
            ],
        };
        let validation = app.validate_toolpath(&job);
        assert!(validation.is_blocking());
        // 丢弃连接/握手阶段留下的事件，便于断言被拦截时没有任何新的收发
        while rx.try_recv().is_ok() {}
        let err = app.send_job(&job).await.unwrap_err();
        assert!(matches!(err, Error::InvalidData(_)), "{err}");
        assert!(err.to_string().contains("超出工作区域"), "{err}");
        // 驱动层未被调用：没有任何收发事件，会话仍保持连接且状态不是 Sending
        assert!(rx.try_recv().is_err());
        assert!(app.is_connected());
        assert_ne!(app.state, SessionState::Sending);

        // 预检通过的作业可以正常下发
        let ok_job = Toolpath {
            actions: vec![
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(10.0, 0.0),
                },
                Action::PenDown,
                Action::Linear {
                    to: Point::new(20.0, 0.0),
                    feed: 1500,
                },
            ],
        };
        assert_eq!(app.send_job(&ok_job).await.unwrap(), JobOutcome::Completed);
    }

    #[tokio::test]
    async fn send_last_job_confirmed_requires_ack_for_warnings() {
        let mut app = app();
        let (tx, _rx) = event_channel();
        app.connect_target(
            ConnectTarget::Simulator {
                firmware: Firmware::Grbl,
            },
            tx,
        )
        .await
        .unwrap();
        app.export_gcode(
            &SourceInput::Text("中".into()),
            &LayoutParams::Text(text_params()),
        )
        .unwrap();
        let validation = app.validate_current_job().unwrap();
        assert!(!validation.is_blocking());
        assert!(
            validation.warnings().next().is_some(),
            "默认未配置工作区域应产生告警"
        );

        let err = app.send_last_job_confirmed(false).await.unwrap_err();
        assert!(matches!(err, Error::InvalidData(_)), "{err}");
        assert!(err.to_string().contains("警告"), "{err}");
        assert_eq!(app.state, SessionState::Preview);

        assert_eq!(
            app.send_last_job_confirmed(true).await.unwrap(),
            JobOutcome::Completed
        );
    }

    #[tokio::test]
    async fn live_profile_edits_apply_to_connected_driver_and_survive_restore() {
        use wm_gcode::{Action, Toolpath};

        let mut app = app();
        let (tx, mut rx) = event_channel();
        app.connect_target(
            ConnectTarget::Simulator {
                firmware: Firmware::Grbl,
            },
            tx,
        )
        .await
        .unwrap();
        while rx.try_recv().is_ok() {}

        // 连接后修改笔控、激光功率与安全限位
        app.workspace.profile.pen_mode = PenMode::Laser;
        app.workspace.profile.laser_power = 450;
        app.workspace.profile.limits = MachineLimits {
            width: 100.0,
            height: 100.0,
            max_laser_power: 500,
            ..Default::default()
        };

        let job = Toolpath {
            actions: vec![
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(10.0, 0.0),
                },
                Action::PenDown,
                Action::Linear {
                    to: Point::new(20.0, 0.0),
                    feed: 1500,
                },
            ],
        };
        // take_session 取出前同步档案到方言；直接执行后归还应保留用户编辑
        let mut session = app.take_session().unwrap();
        assert_eq!(session.profile().pen_mode, PenMode::Laser);
        assert_eq!(session.profile().laser_power, 450);
        let outcome = session.execute(DeviceCommand::SendJob(job)).await.unwrap();
        assert_eq!(outcome, DeviceResult::Job(JobOutcome::Completed));
        app.restore_session(session);
        assert_eq!(app.workspace.profile.pen_mode, PenMode::Laser);
        assert_eq!(app.workspace.profile.laser_power, 450);
        assert_eq!(app.workspace.profile.limits.max_laser_power, 500);

        let mut sent = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let MachineEvent::CommandSent(line) = event {
                sent.push(line);
            }
        }
        assert!(
            sent.iter().any(|line| line == "M3S450"),
            "连接后编辑的功率应进入下发指令: {sent:?}"
        );
    }

    #[test]
    fn validate_current_job_uses_artwork_before_export() {
        let mut app = app();
        assert!(app.validate_current_job().is_none());
        app.process_text("中文", &text_params()).unwrap();
        assert!(app.toolpath.is_none());
        let validation = app.validate_current_job().expect("有排版结果即可预检");
        assert_eq!(validation.stats.strokes, 2);
        assert!(!validation.is_blocking(), "{:?}", validation.issues);

        // 限制到 1×1 mm 后同一作业应判越界
        app.workspace.profile.limits = MachineLimits {
            width: 1.0,
            height: 1.0,
            ..Default::default()
        };
        let validation = app.validate_current_job().unwrap();
        assert!(validation.is_blocking());
        assert!(!validation.within_bounds);
    }
}
