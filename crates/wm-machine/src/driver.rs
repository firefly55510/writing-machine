//! 固件驱动状态机（Grbl / Marlin / EBB / KAT）。
//!
//! 状态机：`Disconnected → Handshaking → Ready ⇄ Running → Failed`。
//! 驱动持有 [`Transport`] 与 [`wm_gcode::Dialect`]：
//! - 握手：Grbl 先写软复位字节 `0x18` 读开机横幅，再发 `$$` 读设置；Marlin/KAT 发 `M115`；EBB 发 `V`。
//! - 流控：逐行发送并等待 `ok`/`OK`；收到 `Resend: N` 自动重发（最多 [`MAX_RESENDS`] 次）；每条应答都转为 [`MachineEvent`]。
//! - 作业：把 [`Toolpath`] 的每个动作经方言翻译为命令行，逐条流控；取消标志置位时发送急停命令并结束。

use async_trait::async_trait;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use wm_core::{Firmware, Point};
use wm_gcode::DeviceResponse;
use wm_gcode::{dialect_for, Dialect, DialectConfig, Toolpath};

use crate::event::{JobOutcome, MachineEvent};
use crate::transport::Transport;

/// 握手成功后得到的设备信息。
#[derive(Debug, Clone, PartialEq)]
pub struct FirmwareInfo {
    pub firmware: Firmware,
    pub version: Option<String>,
    pub banner: Option<String>,
}

/// 驱动层错误。
#[derive(Debug, thiserror::Error)]
pub enum MachineError {
    #[error("传输错误: {0}")]
    Io(#[from] std::io::Error),

    #[error("握手失败: {0}")]
    Handshake(String),

    #[error("设备返回错误: {0}")]
    Device(String),

    #[error("应答超时")]
    Timeout,

    #[error("作业已取消")]
    Cancelled,

    #[error("未连接")]
    NotConnected,
}

/// 驱动状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverState {
    Disconnected,
    Handshaking,
    Ready,
    Running,
    Failed,
}

/// 单条命令最多自动重发次数。
pub const MAX_RESENDS: usize = 5;

/// 固件驱动：持有 `Transport` 与对应 `Dialect`，负责握手、流控、事件上报。
#[async_trait]
pub trait FirmwareDriver: Send {
    fn firmware(&self) -> Firmware;

    async fn connect(&mut self) -> Result<FirmwareInfo, MachineError>;
    async fn disconnect(&mut self) -> Result<(), MachineError>;

    async fn home(&mut self) -> Result<(), MachineError>;
    async fn jog(&mut self, delta: Point, feed: u32) -> Result<(), MachineError>;
    /// 把当前机器配置写入设备（如 Grbl `$30/$31/$6`、EBB `SC`）。
    async fn apply_settings(&mut self) -> Result<(), MachineError>;
    /// 发送一行原始命令（命令控制台）。
    async fn send_raw(&mut self, line: &str) -> Result<(), MachineError>;
    /// 流式下发作业动作，逐行流控并上报进度。
    async fn run_job(&mut self, job: &Toolpath) -> Result<JobOutcome, MachineError>;
}

/// 通用固件驱动实现：同一套流控逻辑适用于四个方言。
pub struct DeviceDriver {
    transport: Box<dyn Transport>,
    dialect: Box<dyn Dialect>,
    sink: Option<UnboundedSender<MachineEvent>>,
    timeout: Duration,
    cancel: Arc<AtomicBool>,
    state: DriverState,
    info: Option<FirmwareInfo>,
    detected_version: Option<String>,
}

impl DeviceDriver {
    /// 用给定传输与方言配置构造驱动（未连接）。
    pub fn new(transport: Box<dyn Transport>, config: DialectConfig) -> Self {
        Self {
            transport,
            dialect: dialect_for(config),
            sink: None,
            timeout: Duration::from_millis(2000),
            cancel: Arc::new(AtomicBool::new(false)),
            state: DriverState::Disconnected,
            info: None,
            detected_version: None,
        }
    }

    /// 替换方言配置（机器档案/起止脚本更新时调用），保持当前传输、连接状态与方言运行期状态。
    pub fn update_config(&mut self, config: DialectConfig) {
        self.dialect.update_config(config);
    }

    /// 绑定事件通道（可在 connect 前或后调用）。
    pub fn with_sink(mut self, sink: UnboundedSender<MachineEvent>) -> Self {
        self.sink = Some(sink);
        self
    }

    pub fn set_sink(&mut self, sink: UnboundedSender<MachineEvent>) {
        self.sink = Some(sink);
    }

    /// 设置单条应答超时（默认 2s）。
    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// 取消标志：作业执行中置为 `true` 会发送急停命令并以 [`JobOutcome::Cancelled`] 结束。
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel)
    }

    pub fn state(&self) -> DriverState {
        self.state
    }

    pub fn info(&self) -> Option<&FirmwareInfo> {
        self.info.as_ref()
    }

    /// 访问底层方言（只读）。
    pub fn dialect(&self) -> &dyn Dialect {
        self.dialect.as_ref()
    }

    /// 访问底层传输（测试注入故障、异步状态上报时使用）。
    pub fn transport_mut(&mut self) -> &mut dyn Transport {
        self.transport.as_mut()
    }

    /// 若传输是 [`crate::testing::MockTransport`]，以可变引用取出。
    pub fn mock_transport_mut(&mut self) -> Option<&mut crate::testing::MockTransport> {
        let any: &mut dyn std::any::Any = self.transport.as_mut();
        any.downcast_mut::<crate::testing::MockTransport>()
    }

    fn emit(&self, event: MachineEvent) {
        if let Some(sink) = &self.sink {
            let _ = sink.send(event);
        }
    }

    /// 以指定超时读取一行原始应答并解析；超时返回 [`MachineError::Timeout`]。
    async fn read_parsed_with(
        &mut self,
        timeout: Duration,
    ) -> Result<(String, Vec<DeviceResponse>), MachineError> {
        let raw = match tokio::time::timeout(timeout, self.transport.read_line()).await {
            Err(_) => return Err(MachineError::Timeout),
            Ok(Err(e)) => return Err(MachineError::Io(e)),
            Ok(Ok(line)) => line,
        };
        self.emit(MachineEvent::Response(raw.clone()));
        let parsed = self.dialect.parse(&raw);
        self.observe(&parsed);
        Ok((raw, parsed))
    }

    /// 根据应答更新内部状态并上报语义化事件。
    fn observe(&mut self, parsed: &[DeviceResponse]) {
        for response in parsed {
            match response {
                DeviceResponse::Ok => self.emit(MachineEvent::Ok),
                DeviceResponse::Error(message) => self.emit(MachineEvent::Error(message.clone())),
                DeviceResponse::Resend(n) => self.emit(MachineEvent::Resend(*n)),
                DeviceResponse::Status { state, position } => self.emit(MachineEvent::Status {
                    state: state.clone(),
                    position: *position,
                }),
                DeviceResponse::Info(text) => {
                    if let Some(version) = extract_version(text) {
                        self.detected_version = Some(version.clone());
                        self.dialect.set_version(&version);
                    }
                    if self.info.as_ref().is_none_or(|i| i.banner.is_none())
                        && is_banner(text, self.dialect.firmware())
                    {
                        if let Some(info) = self.info.as_mut() {
                            info.banner = Some(text.clone());
                        }
                    }
                    self.emit(MachineEvent::Info(text.clone()));
                }
                DeviceResponse::Setting { .. } | DeviceResponse::Raw(_) => {}
            }
        }
    }

    /// 发送一行并等待 `ok`/`OK`；`Resend: N` 自动重发（最多 [`MAX_RESENDS`] 次）。
    ///
    /// 等待超时 = 基础超时 + 方言声明的命令额外时长（EBB 的 XM 等动作完成后才回 OK）。
    async fn send_and_wait(&mut self, line: &str) -> Result<Vec<DeviceResponse>, MachineError> {
        let ending = self.dialect.line_ending();
        let wait = self.timeout + self.dialect.command_extra_wait(line);
        let mut resends = 0usize;
        loop {
            self.emit(MachineEvent::CommandSent(line.to_string()));
            self.transport
                .write_line(&format!("{line}{ending}"))
                .await?;
            let mut collected = Vec::new();
            loop {
                let (_, parsed) = self.read_parsed_with(wait).await?;
                let mut resend = false;
                let mut ok = false;
                let mut error = None;
                for item in &parsed {
                    match item {
                        DeviceResponse::Ok => ok = true,
                        DeviceResponse::Resend(_) => resend = true,
                        DeviceResponse::Error(message) => error = Some(message.clone()),
                        _ => {}
                    }
                }
                collected.extend(parsed);
                if let Some(message) = error {
                    return Err(MachineError::Device(message));
                }
                if resend {
                    resends += 1;
                    if resends > MAX_RESENDS {
                        return Err(MachineError::Device(format!(
                            "重发次数超过上限（{MAX_RESENDS}）: {line}"
                        )));
                    }
                    break; // 重发当前行
                }
                if ok {
                    return Ok(collected);
                }
            }
        }
    }

    async fn execute_lines(&mut self, lines: Vec<String>) -> Result<(), MachineError> {
        for line in lines {
            if line.trim().is_empty() {
                continue;
            }
            self.send_and_wait(&line).await?;
        }
        Ok(())
    }

    /// 发送急停命令 + 复位字节。
    async fn emergency_stop(&mut self) {
        let stop = self.dialect.stop_commands();
        for line in stop {
            self.emit(MachineEvent::CommandSent(line.clone()));
            let _ = self
                .transport
                .write_line(&format!("{line}{}", self.dialect.line_ending()))
                .await;
        }
        if let Some(bytes) = self.dialect.reset_bytes() {
            let _ = self.transport.write_bytes(&bytes).await;
        }
    }

    /// 连接：读开机横幅（Grbl）→ 握手命令 → 写机器设置 → Ready。
    pub async fn connect_device(&mut self) -> Result<FirmwareInfo, MachineError> {
        self.state = DriverState::Handshaking;
        self.cancel.store(false, Ordering::SeqCst);
        self.detected_version = None;
        let firmware = self.dialect.firmware();
        self.info = Some(FirmwareInfo {
            firmware,
            version: None,
            banner: None,
        });

        // 1) 若有复位字节（Grbl 0x18），写入并短暂收集开机横幅；超时视为无横幅。
        if let Some(bytes) = self.dialect.reset_bytes() {
            self.transport.write_bytes(&bytes).await?;
            let banner_timeout = self.timeout.min(Duration::from_millis(400));
            loop {
                match tokio::time::timeout(banner_timeout, self.transport.read_line()).await {
                    Ok(Ok(raw)) => {
                        self.emit(MachineEvent::Response(raw.clone()));
                        let parsed = self.dialect.parse(&raw);
                        self.observe(&parsed);
                        if parsed.iter().any(|r| matches!(r, DeviceResponse::Info(_))) {
                            break;
                        }
                    }
                    Ok(Err(e)) => return Err(MachineError::Io(e)),
                    Err(_) => break,
                }
            }
        }

        // 2) 握手命令。
        let handshake = self.dialect.handshake();
        if handshake.is_empty() {
            return Err(MachineError::Handshake("方言未提供握手命令".into()));
        }
        for line in &handshake {
            if let Err(e) = self.send_and_wait(line).await {
                self.state = DriverState::Failed;
                return Err(match e {
                    MachineError::Timeout => {
                        MachineError::Handshake(format!("等待握手应答超时: {line}"))
                    }
                    other => other,
                });
            }
        }

        let version = self
            .detected_version
            .clone()
            .or_else(|| self.dialect.version());
        if let Some(info) = self.info.as_mut() {
            info.version = version.clone();
            if info.banner.is_none() {
                info.banner = Some(format!("{} {:?}", firmware.as_str(), version));
            }
        }

        // 3) 写机器设置（Grbl `$30/$31/$6`、EBB `SC`、Marlin 无）。
        let settings = self.dialect.apply_settings();
        if let Err(e) = self.execute_lines(settings).await {
            self.state = DriverState::Failed;
            return Err(e);
        }

        self.state = DriverState::Ready;
        self.emit(MachineEvent::Connected {
            firmware,
            version: version.clone(),
        });
        Ok(self.info.clone().expect("info set above"))
    }

    /// 断开连接并复位状态。
    pub async fn disconnect_device(&mut self) -> Result<(), MachineError> {
        self.state = DriverState::Disconnected;
        self.cancel.store(false, Ordering::SeqCst);
        self.emit(MachineEvent::Disconnected);
        Ok(())
    }

    /// 流式执行作业；`job.actions` 经方言翻译为命令行逐条下发。
    pub async fn run_job_tracked(&mut self, job: &Toolpath) -> Result<JobOutcome, MachineError> {
        if self.state != DriverState::Ready && self.state != DriverState::Running {
            return Err(MachineError::NotConnected);
        }
        self.state = DriverState::Running;
        let total = job.actions.len();
        let mut pen_down = false;

        // 程序开始段（G21/G90/F../抬笔/起始脚本）
        let begin_lines = self.dialect.begin();
        if let Err(e) = self.execute_lines(begin_lines).await {
            self.state = DriverState::Failed;
            self.emit(MachineEvent::JobFinished(JobOutcome::Failed));
            return Err(e);
        }

        let outcome = self.run_actions(job, total, &mut pen_down).await;
        match outcome {
            Ok(outcome) => {
                match outcome {
                    JobOutcome::Completed => {
                        let end_lines = self.dialect.end();
                        if let Err(e) = self.execute_lines(end_lines).await {
                            self.state = DriverState::Failed;
                            self.emit(MachineEvent::JobFinished(JobOutcome::Failed));
                            return Err(e);
                        }
                    }
                    JobOutcome::Cancelled => {
                        // 抬笔并停住，回到安全状态
                        let up = self.dialect.pen(false);
                        let _ = self.execute_lines(up).await;
                    }
                    JobOutcome::Failed => {}
                }
                self.state = DriverState::Ready;
                self.emit(MachineEvent::JobFinished(outcome));
                Ok(outcome)
            }
            Err(e) => {
                self.state = DriverState::Failed;
                self.emit(MachineEvent::JobFinished(JobOutcome::Failed));
                Err(e)
            }
        }
    }

    async fn run_actions(
        &mut self,
        job: &Toolpath,
        total: usize,
        pen_down: &mut bool,
    ) -> Result<JobOutcome, MachineError> {
        use wm_gcode::Action;
        for (index, action) in job.actions.iter().enumerate() {
            if self.cancel.load(Ordering::SeqCst) {
                self.emergency_stop().await;
                return Ok(JobOutcome::Cancelled);
            }
            let lines = match action {
                Action::PenUp => {
                    if *pen_down {
                        *pen_down = false;
                        self.dialect.pen(false)
                    } else {
                        Vec::new()
                    }
                }
                Action::PenDown => {
                    if !*pen_down {
                        *pen_down = true;
                        self.dialect.pen(true)
                    } else {
                        Vec::new()
                    }
                }
                Action::Rapid { to } => self.dialect.rapid(*to),
                Action::Linear { to, feed } => self.dialect.linear(*to, *feed),
            };
            for line in lines {
                if line.trim().is_empty() {
                    continue;
                }
                self.send_and_wait(&line).await?;
            }
            self.emit(MachineEvent::Progress {
                sent: index + 1,
                total,
            });
        }
        Ok(JobOutcome::Completed)
    }
}

#[async_trait]
impl FirmwareDriver for DeviceDriver {
    fn firmware(&self) -> Firmware {
        self.dialect.firmware()
    }

    async fn connect(&mut self) -> Result<FirmwareInfo, MachineError> {
        self.connect_device().await
    }

    async fn disconnect(&mut self) -> Result<(), MachineError> {
        self.disconnect_device().await
    }

    async fn home(&mut self) -> Result<(), MachineError> {
        let lines = self.dialect.home();
        self.execute_lines(lines).await
    }

    async fn jog(&mut self, delta: Point, feed: u32) -> Result<(), MachineError> {
        let lines = self.dialect.jog(delta, feed);
        self.execute_lines(lines).await
    }

    async fn apply_settings(&mut self) -> Result<(), MachineError> {
        let lines = self.dialect.apply_settings();
        self.execute_lines(lines).await
    }

    async fn send_raw(&mut self, line: &str) -> Result<(), MachineError> {
        self.send_and_wait(line).await.map(|_| ())
    }

    async fn run_job(&mut self, job: &Toolpath) -> Result<JobOutcome, MachineError> {
        self.run_job_tracked(job).await
    }
}

/// 从设备信息行中提取版本串：
/// - Grbl：`Grbl 1.1f ['$' for help]` → `1.1f`
/// - Marlin：`FIRMWARE_NAME:Marlin 2.0.9 ...` → `2.0.9`
/// - EBB：`EBB Version 3.0.2` → `3.0.2`
pub fn extract_version(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if let Some(rest) = trimmed.strip_prefix("Grbl") {
        let token = rest.split_whitespace().next().unwrap_or("");
        if !token.is_empty() {
            return Some(token.to_string());
        }
    }
    if trimmed.starts_with("EBB") {
        if let Some(pos) = trimmed.find("Version") {
            let token = trimmed[pos + "Version".len()..]
                .split_whitespace()
                .next()
                .unwrap_or("");
            if !token.is_empty() {
                return Some(token.to_string());
            }
        }
    }
    if trimmed.contains("FIRMWARE_NAME")
        || trimmed.starts_with("echo:Marlin")
        || trimmed.starts_with("Marlin")
    {
        // 取首个形如 x.y.z 的数字段
        for token in trimmed.split(|c: char| !(c.is_ascii_digit() || c == '.')) {
            let parts: Vec<&str> = token.split('.').filter(|s| !s.is_empty()).collect();
            if parts.len() >= 2 && parts.iter().all(|p| p.parse::<u32>().is_ok()) {
                return Some(token.to_string());
            }
        }
    }
    None
}

fn is_banner(text: &str, firmware: Firmware) -> bool {
    match firmware {
        Firmware::Grbl => text.trim_start().starts_with("Grbl"),
        Firmware::Marlin => text.contains("FIRMWARE_NAME") || text.starts_with("echo:Marlin"),
        Firmware::Kat => text.contains("K_AT") || text.contains("FIRMWARE_NAME"),
        Firmware::Ebb => text.starts_with("EBB"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::MachineEvent;
    use crate::testing::{EbbSim, Fault, GrblSim, KatSim, MockTransport};
    use tokio::sync::mpsc::unbounded_channel;
    use wm_core::{Artwork, Firmware, MachineProfile, Page, Size, Stroke};
    use wm_gcode::{plan, PlanOptions};

    fn profile(firmware: Firmware) -> MachineProfile {
        let mut p = MachineProfile::for_firmware(firmware);
        p.feed_rate = 1000;
        p.jog_speed = 2000;
        p.tool_on_delay = 0.2;
        p.tool_off_delay = 0.2;
        p.pen_up_pos = 12000;
        p.pen_down_pos = 18000;
        p
    }

    fn artwork() -> Artwork {
        Artwork {
            pages: vec![Page {
                label: None,
                size: Size::new(100.0, 100.0),
                strokes: vec![Stroke::new(
                    vec![Point::new(10.0, 20.0), Point::new(30.0, 40.0)],
                    false,
                )],
            }],
        }
    }

    fn options(feed: u32, jog: u32) -> PlanOptions {
        PlanOptions {
            feed_rate: feed,
            jog_speed: jog,
            ..PlanOptions::default()
        }
    }

    fn driver(
        transport: MockTransport,
        firmware: Firmware,
    ) -> (
        DeviceDriver,
        tokio::sync::mpsc::UnboundedReceiver<MachineEvent>,
    ) {
        let (tx, rx) = unbounded_channel();
        let mut d = DeviceDriver::new(Box::new(transport), DialectConfig::new(profile(firmware)));
        d.set_timeout(Duration::from_millis(120));
        d.set_sink(tx);
        (d, rx)
    }

    fn drain(rx: &mut tokio::sync::mpsc::UnboundedReceiver<MachineEvent>) -> Vec<MachineEvent> {
        let mut events = Vec::new();
        while let Ok(e) = rx.try_recv() {
            events.push(e);
        }
        events
    }

    fn sent_of(events: &[MachineEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                MachineEvent::CommandSent(line) => Some(line.clone()),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn grbl_connect_handshake_reads_version_and_settings() {
        let (mut d, mut rx) = driver(MockTransport::grbl(), Firmware::Grbl);
        assert_eq!(d.state(), DriverState::Disconnected);
        let info = d.connect().await.unwrap();
        assert_eq!(info.firmware, Firmware::Grbl);
        assert_eq!(info.version.as_deref(), Some("1.1f"));
        assert!(info
            .banner
            .as_deref()
            .unwrap_or("")
            .starts_with("Grbl 1.1f"));
        assert_eq!(d.state(), DriverState::Ready);
        assert_eq!(d.dialect().version().as_deref(), Some("1.1f"));

        let events = drain(&mut rx);
        assert!(events.iter().any(|e| matches!(
            e,
            MachineEvent::Connected { firmware: Firmware::Grbl, version: Some(v) } if v == "1.1f"
        )));
        assert!(events
            .iter()
            .any(|e| matches!(e, MachineEvent::Response(r) if r.starts_with("Grbl 1.1f"))));
        assert!(events
            .iter()
            .any(|e| matches!(e, MachineEvent::Response(r) if r.starts_with("$30="))));
        let sent = sent_of(&events);
        assert_eq!(sent, vec!["$$", "$30=12000", "$31=18000", "$6=1"]);
    }

    #[tokio::test]
    async fn grbl_run_job_emits_progress_and_commands() {
        let (mut d, mut rx) = driver(MockTransport::grbl(), Firmware::Grbl);
        d.connect().await.unwrap();
        let _ = drain(&mut rx);
        let job = plan(&artwork(), &options(1000, 2000));
        let outcome = d.run_job(&job).await.unwrap();
        assert_eq!(outcome, JobOutcome::Completed);
        assert_eq!(d.state(), DriverState::Ready);
        let events = drain(&mut rx);
        let progress: Vec<(usize, usize)> = events
            .iter()
            .filter_map(|e| match e {
                MachineEvent::Progress { sent, total } => Some((*sent, *total)),
                _ => None,
            })
            .collect();
        assert_eq!(progress.len(), job.actions.len());
        assert_eq!(progress.first(), Some(&(1, job.actions.len())));
        assert_eq!(
            progress.last(),
            Some(&(job.actions.len(), job.actions.len()))
        );
        assert_eq!(
            events.last(),
            Some(&MachineEvent::JobFinished(JobOutcome::Completed))
        );

        let sent = sent_of(&events);
        assert_eq!(
            sent,
            vec![
                "G21",
                "G90",
                "F1000",
                "M5",
                "G0 X10.000Y20.000F2000",
                "M3S1000",
                "G1 X30.000Y40.000F1000",
                "M5",
                "G4 P0.2",
                "G90G0 X0Y0",
            ]
        );
    }

    #[tokio::test]
    async fn grbl_error_during_job_fails_driver() {
        let (mut d, mut rx) = driver(MockTransport::grbl(), Firmware::Grbl);
        d.connect().await.unwrap();
        let _ = drain(&mut rx);
        // 下一条写入的应答替换为 error:20
        d.mock_transport_mut()
            .unwrap()
            .push_fault(Fault::Error("error:20".into()));
        let job = plan(&artwork(), &options(1000, 2000));
        let err = d.run_job(&job).await.unwrap_err();
        assert!(
            matches!(err, MachineError::Device(ref m) if m == "error20"),
            "err={err:?}"
        );
        assert_eq!(d.state(), DriverState::Failed);
        let events = drain(&mut rx);
        assert!(events
            .iter()
            .any(|e| matches!(e, MachineEvent::Error(m) if m == "error20")));
        // 失败路径也必须上报 JobFinished，界面层才能复位状态
        assert_eq!(
            events.last(),
            Some(&MachineEvent::JobFinished(JobOutcome::Failed))
        );
    }

    #[tokio::test]
    async fn grbl_connect_error_response_is_device_error() {
        let mut transport = MockTransport::grbl();
        // 第一次 write_line 是 "$$"：注入 error
        transport.push_fault(Fault::Error("error:1".into()));
        let (mut d, _rx) = driver(transport, Firmware::Grbl);
        let err = d.connect().await.unwrap_err();
        assert!(
            matches!(err, MachineError::Device(ref m) if m == "error1"),
            "err={err:?}"
        );
        assert_eq!(d.state(), DriverState::Failed);
    }

    #[tokio::test]
    async fn handshake_timeout_is_reported() {
        let mut transport = MockTransport::marlin();
        transport.push_fault(Fault::Drop); // M115 应答丢失
        let (mut d, _rx) = driver(transport, Firmware::Marlin);
        let err = d.connect().await.unwrap_err();
        assert!(matches!(err, MachineError::Handshake(_)), "err={err:?}");
    }

    #[tokio::test]
    async fn marlin_handshake_resend_is_retried_then_succeeds() {
        let mut transport = MockTransport::marlin();
        transport.push_fault(Fault::Resend(5)); // M115 首次返回 Resend
        let (mut d, mut rx) = driver(transport, Firmware::Marlin);
        let info = d.connect().await.unwrap();
        assert_eq!(info.firmware, Firmware::Marlin);
        assert_eq!(info.version.as_deref(), Some("2.0.9"));
        assert_eq!(d.state(), DriverState::Ready);
        let events = drain(&mut rx);
        let sent = sent_of(&events);
        assert_eq!(sent.iter().filter(|l| l.as_str() == "M115").count(), 2);
        assert!(events.contains(&MachineEvent::Resend(5)));
    }

    #[tokio::test]
    async fn marlin_resend_limit_is_enforced() {
        let mut transport = MockTransport::marlin();
        for i in 0..=MAX_RESENDS as u32 + 1 {
            transport.push_fault(Fault::Resend(i));
        }
        let (mut d, _rx) = driver(transport, Firmware::Marlin);
        let err = d.connect().await.unwrap_err();
        let msg = format!("{err:?}");
        assert!(
            matches!(&err, MachineError::Device(m) if m.contains("重发次数")),
            "err={msg}"
        );
    }

    #[tokio::test]
    async fn marlin_run_job_emits_pen_and_motion_commands() {
        let (mut d, mut rx) = driver(MockTransport::marlin(), Firmware::Marlin);
        d.connect().await.unwrap();
        let _ = drain(&mut rx);
        let job = plan(&artwork(), &options(1000, 2000));
        assert_eq!(d.run_job(&job).await.unwrap(), JobOutcome::Completed);
        let events = drain(&mut rx);
        let sent = sent_of(&events);
        assert_eq!(sent.first().map(|s| s.as_str()), Some("G21"));
        assert!(sent.contains(&"M280P0S18000".to_string()));
        assert!(sent.contains(&"G1 X30.000Y40.000F1000".to_string()));
        assert!(sent.contains(&"M280P0S12000".to_string()));
        assert!(sent.contains(&"G4 P200".to_string()));
        assert_eq!(sent.last().map(|s| s.as_str()), Some("G0 X0Y0F2000"));
    }

    #[tokio::test]
    async fn ebb_connect_applies_sc_settings_and_simulates_steps() {
        let mut p = profile(Firmware::Ebb);
        p.mm_to_steps = 100;
        let (tx, mut rx) = unbounded_channel();
        let mut d = DeviceDriver::new(Box::new(MockTransport::ebb()), DialectConfig::new(p));
        d.set_timeout(Duration::from_millis(200));
        d.set_sink(tx);
        let info = d.connect().await.unwrap();
        assert_eq!(info.firmware, Firmware::Ebb);
        assert_eq!(info.version.as_deref(), Some("3.0.2"));
        let events = drain(&mut rx);
        let sent = sent_of(&events);
        assert_eq!(
            sent,
            vec!["V", "SC,4,12000", "SC,5,18000", "SC,11,750", "SC,12,750"]
        );
        let sim = d.mock_transport_mut().unwrap().sim_as::<EbbSim>().unwrap();
        assert_eq!(sim.sc.get(&4), Some(&12000));
        assert_eq!(sim.sc.get(&5), Some(&18000));

        let job = plan(&artwork(), &options(600, 1200));
        assert_eq!(d.run_job(&job).await.unwrap(), JobOutcome::Completed);
        let events = drain(&mut rx);
        let sent = sent_of(&events);
        // 起始抬笔 → 空移到 (10,20)mm = (1000,2000) 步（jog 2000mm/min → 3333 步/秒 → 600ms）
        // → 落笔 → 走线 +2000 步（feed 600mm/min → 1000 步/秒 → 2000ms）→ 结束抬笔 → 反向回退到原点
        assert_eq!(
            sent,
            vec![
                "SP,1,200",
                "XM,600,1000,2000",
                "SP,0,200",
                "XM,2000,2000,2000",
                "SP,1,200",
                "XM,1200,-3000,-4000",
            ]
        );
        let sim = d.mock_transport_mut().unwrap().sim_as::<EbbSim>().unwrap();
        assert_eq!(sim.pos_steps, (0, 0));
        assert!(!sim.pen_down);
    }

    #[tokio::test]
    async fn ebb_zero_motion_is_not_sent() {
        let mut p = profile(Firmware::Ebb);
        p.mm_to_steps = 100;
        let mut d = DeviceDriver::new(Box::new(MockTransport::ebb()), DialectConfig::new(p));
        d.set_timeout(Duration::from_millis(200));
        d.connect().await.unwrap();
        // 两点相同：线性移动被省略
        let art = Artwork {
            pages: vec![Page {
                label: None,
                size: Size::new(100.0, 100.0),
                strokes: vec![Stroke::new(
                    vec![Point::new(5.0, 5.0), Point::new(5.0, 5.0)],
                    false,
                )],
            }],
        };
        let job = plan(&art, &options(600, 1200));
        d.run_job(&job).await.unwrap();
        let sim = d.mock_transport_mut().unwrap().sim_as::<EbbSim>().unwrap();
        assert_eq!(sim.pos_steps, (0, 0));
    }

    #[tokio::test]
    async fn kat_connect_and_paper_ready_event() {
        let (mut d, mut rx) = driver(MockTransport::kat(), Firmware::Kat);
        let info = d.connect().await.unwrap();
        assert_eq!(info.firmware, Firmware::Kat);
        assert_eq!(info.version.as_deref(), Some("2.0.9"));
        let events = drain(&mut rx);
        assert!(events
            .iter()
            .any(|e| matches!(e, MachineEvent::Info(s) if s.contains("K_AT"))));
        d.send_raw("M998").await.unwrap();
        let events = drain(&mut rx);
        assert!(events
            .iter()
            .any(|e| matches!(e, MachineEvent::Info(s) if s == "paper ready")));
        let sim = d.mock_transport_mut().unwrap().sim_as::<KatSim>().unwrap();
        assert!(sim.paper_ready);
    }

    #[tokio::test]
    async fn job_can_be_cancelled() {
        let (mut d, mut rx) = driver(MockTransport::grbl(), Firmware::Grbl);
        d.connect().await.unwrap();
        let _ = drain(&mut rx);
        let cancel = d.cancel_flag();
        cancel.store(true, Ordering::SeqCst);
        let job = plan(&artwork(), &options(1000, 2000));
        let outcome = d.run_job(&job).await.unwrap();
        assert_eq!(outcome, JobOutcome::Cancelled);
        assert_eq!(d.state(), DriverState::Ready);
        let events = drain(&mut rx);
        assert_eq!(
            events.last(),
            Some(&MachineEvent::JobFinished(JobOutcome::Cancelled))
        );
        let sent = sent_of(&events);
        // 取消前仅发出程序开始段，取消后只补一次抬笔 M5，无任何运动指令
        assert_eq!(sent, vec!["G21", "G90", "F1000", "M5", "M5"]);
    }

    #[tokio::test]
    async fn job_without_connect_is_rejected() {
        let (mut d, _rx) = driver(MockTransport::grbl(), Firmware::Grbl);
        let job = plan(&artwork(), &PlanOptions::default());
        let err = d.run_job(&job).await.unwrap_err();
        assert!(matches!(err, MachineError::NotConnected));
    }

    #[tokio::test]
    async fn home_jog_and_apply_settings_emit_commands() {
        let (mut d, mut rx) = driver(MockTransport::grbl(), Firmware::Grbl);
        d.connect().await.unwrap();
        let _ = drain(&mut rx);
        d.home().await.unwrap();
        d.jog(Point::new(1.0, -2.0), 500).await.unwrap();
        d.apply_settings().await.unwrap();
        let events = drain(&mut rx);
        let sent = sent_of(&events);
        assert_eq!(
            sent,
            vec![
                "G90G0 X0Y0",
                "$J=G21G91X1Y-2Z0F500",
                "$30=12000",
                "$31=18000",
                "$6=1"
            ]
        );
        let sim = d.mock_transport_mut().unwrap().sim_as::<GrblSim>().unwrap();
        assert_eq!(sim.pos, Point::new(1.0, -2.0));
    }

    #[tokio::test]
    async fn disconnect_emits_event_and_blocks_jobs() {
        let (mut d, mut rx) = driver(MockTransport::grbl(), Firmware::Grbl);
        d.connect().await.unwrap();
        let _ = drain(&mut rx);
        d.disconnect().await.unwrap();
        assert_eq!(d.state(), DriverState::Disconnected);
        let events = drain(&mut rx);
        assert_eq!(events, vec![MachineEvent::Disconnected]);
        let job = plan(&artwork(), &PlanOptions::default());
        assert!(matches!(
            d.run_job(&job).await.unwrap_err(),
            MachineError::NotConnected
        ));
    }

    #[test]
    fn version_extraction_variants() {
        assert_eq!(
            extract_version("Grbl 1.1f ['$' for help]").as_deref(),
            Some("1.1f")
        );
        assert_eq!(
            extract_version("Grbl 0.9j ['$' for help]").as_deref(),
            Some("0.9j")
        );
        assert_eq!(
            extract_version("EBB Version 3.0.2").as_deref(),
            Some("3.0.2")
        );
        assert_eq!(
            extract_version("FIRMWARE_NAME:Marlin 2.0.9 (Dec 2021) SOURCE_CODE_URL:x").as_deref(),
            Some("2.0.9")
        );
        assert_eq!(
            extract_version("echo:Marlin 1.1.9").as_deref(),
            Some("1.1.9")
        );
        assert_eq!(extract_version("$30=12000"), None);
    }

    /// 模拟实机 EBB：XM 的 OK 在动作完成后才返回（这里延迟 200ms）。
    struct SlowXmTransport {
        inner: MockTransport,
        last_written: String,
        delay: Duration,
    }

    #[async_trait]
    impl Transport for SlowXmTransport {
        async fn write_line(&mut self, line: &str) -> std::io::Result<()> {
            self.last_written = line.to_string();
            self.inner.write_line(line).await
        }

        async fn read_line(&mut self) -> std::io::Result<String> {
            let line = self.inner.read_line().await?;
            if self.last_written.starts_with("XM") && line.eq_ignore_ascii_case("ok") {
                tokio::time::sleep(self.delay).await;
            }
            Ok(line)
        }

        async fn write_bytes(&mut self, bytes: &[u8]) -> std::io::Result<()> {
            self.inner.write_bytes(bytes).await
        }
    }

    #[tokio::test]
    async fn ebb_long_move_waits_for_motion_completion() {
        // 基础超时仅 50ms，XM 的 OK 延迟 200ms 才到：
        // 修复前必然 Timeout；修复后按 XM 自带时长（600ms/2000ms）叠加等待，作业完成。
        let mut p = profile(Firmware::Ebb);
        p.mm_to_steps = 100;
        let transport = SlowXmTransport {
            inner: MockTransport::ebb(),
            last_written: String::new(),
            delay: Duration::from_millis(200),
        };
        let (tx, mut rx) = unbounded_channel();
        let mut d = DeviceDriver::new(Box::new(transport), DialectConfig::new(p));
        d.set_timeout(Duration::from_millis(50));
        d.set_sink(tx);
        d.connect().await.unwrap();
        let _ = drain(&mut rx);
        let job = plan(&artwork(), &options(600, 1200));
        assert_eq!(d.run_job(&job).await.unwrap(), JobOutcome::Completed);
        let events = drain(&mut rx);
        assert_eq!(
            events.last(),
            Some(&MachineEvent::JobFinished(JobOutcome::Completed))
        );
    }
}
