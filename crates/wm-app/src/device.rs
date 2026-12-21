//! 设备连接用例与会话句柄。
//!
//! 界面层（`wm-gui` / `wm-cli`）不再自己组装 `MachineProfile`、选择传输实现或保管
//! `DeviceDriver`：只需给出 [`ConnectTarget`]，由 `wm-app` 完成传输创建、固件识别、
//! 驱动握手；长操作（点动/回零/下发作业等）把 [`DeviceSession`] 交给后台任务执行
//! [`DeviceCommand`]，结束后归还。

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use wm_core::{Error, Firmware, MachineProfile, Point, Result};
use wm_gcode::{DialectConfig, Toolpath};
use wm_machine::driver::DeviceDriver;
use wm_machine::event::{EventSink, JobOutcome};
use wm_machine::testing::MockTransport;
use wm_machine::{FirmwareDriver, FirmwareInfo, MachineError, Transport};

use crate::{AppService, Workspace};

/// 连接目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectTarget {
    /// 内置协议仿真器（按固件创建 `MockTransport`）。
    Simulator { firmware: Firmware },
    /// 真实串口设备；`firmware: None` 表示连接时自动识别固件。
    Serial {
        port: String,
        baud: u32,
        firmware: Option<Firmware>,
    },
}

/// 枚举系统串口名（Windows 为 `COM3` 等，Linux 为 `/dev/ttyUSB0` 等）。
///
/// 未启用 `serial` feature 的构建返回带说明的错误。
pub fn list_serial_ports() -> Result<Vec<String>> {
    #[cfg(feature = "serial")]
    {
        wm_machine::SerialTransport::available_ports()
            .map_err(|e| Error::Machine(format!("枚举串口失败: {e}")))
    }
    #[cfg(not(feature = "serial"))]
    {
        Err(Error::Machine(
            "当前构建未启用真实串口支持（feature = \"serial\"）".into(),
        ))
    }
}

/// 由界面层交给后台任务执行的设备操作。
#[derive(Debug, Clone)]
pub enum DeviceCommand {
    Jog { dx: f64, dy: f64, feed: u32 },
    Home,
    ApplySettings,
    SendRaw(String),
    SendJob(Toolpath),
}

/// 设备操作结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceResult {
    Done,
    Job(JobOutcome),
}

/// 后台设备任务回传给界面层的结局。
#[derive(Debug, Clone, PartialEq)]
pub enum DeviceOutcome {
    Connected(FirmwareInfo),
    Disconnected,
    Done,
    Job(JobOutcome),
}

fn to_error(err: MachineError) -> Error {
    Error::Machine(err.to_string())
}

fn mock_transport(firmware: Firmware) -> Box<dyn Transport> {
    match firmware {
        Firmware::Grbl => Box::new(MockTransport::grbl()),
        Firmware::Marlin => Box::new(MockTransport::marlin()),
        Firmware::Ebb => Box::new(MockTransport::ebb()),
        Firmware::Kat => Box::new(MockTransport::kat()),
    }
}

#[cfg(feature = "serial")]
fn open_serial_transport(port: &str, baud: u32) -> Result<Box<dyn Transport>> {
    let transport = wm_machine::SerialTransport::open(port, baud)
        .map_err(|e| Error::Machine(format!("打开串口 {port} 失败: {e}")))?;
    Ok(Box::new(transport))
}

#[cfg(not(feature = "serial"))]
fn open_serial_transport(port: &str, _baud: u32) -> Result<Box<dyn Transport>> {
    Err(Error::Machine(format!(
        "当前构建未启用真实串口支持，无法打开 {port}；请使用启用 serial feature 的构建"
    )))
}

/// 已准备好的连接请求：传输已打开、档案已套用，等待异步握手。
pub struct ConnectRequest {
    transport: Box<dyn Transport>,
    profile: MachineProfile,
    /// `Some` 表示固件已确定；`None` 表示握手前需要自动识别。
    firmware_hint: Option<Firmware>,
    start_gcode: String,
    end_gcode: String,
}

impl ConnectRequest {
    /// 在后台准备连接：按目标创建工作传输、套用档案（打开串口等阻塞 I/O 不占用 UI 线程）。
    pub fn prepare(target: ConnectTarget, workspace: &Workspace) -> Result<Self> {
        let (transport, firmware_hint, profile): (
            Box<dyn Transport>,
            Option<Firmware>,
            MachineProfile,
        ) = match target {
            ConnectTarget::Simulator { firmware } => {
                let mut profile = simulator_profile(workspace, firmware);
                profile.name = format!("{} 仿真器", firmware.as_str());
                profile.port = None;
                (mock_transport(firmware), Some(firmware), profile)
            }
            ConnectTarget::Serial {
                port,
                baud,
                firmware,
            } => {
                let transport = open_serial_transport(&port, baud)?;
                let placeholder = firmware.unwrap_or(workspace.profile.firmware);
                let mut profile = simulator_profile(workspace, placeholder);
                profile.name = serial_profile_name(placeholder, &port);
                profile.port = Some(port);
                profile.baud = baud;
                (transport, firmware, profile)
            }
        };
        Ok(Self {
            transport,
            profile,
            firmware_hint,
            start_gcode: workspace.settings.start_gcode.clone(),
            end_gcode: workspace.settings.end_gcode.clone(),
        })
    }

    /// 建立会话（异步握手）。失败时传输被丢弃，调用方保持未连接状态。
    pub async fn connect(mut self, sink: EventSink) -> Result<(DeviceSession, FirmwareInfo)> {
        let detected = self.firmware_hint.is_none();
        let firmware = match self.firmware_hint {
            Some(fw) => fw,
            None => detect_firmware(self.transport.as_mut()).await?,
        };
        if detected {
            // 自动识别出的固件可能与占位固件不同，必须按实际固件重建默认档案，
            // 否则会沿用占位固件的笔位等参数（如 EBB 需要 12000/18000）。
            self.profile = profile_for_firmware(&self.profile, firmware);
        } else {
            self.profile.firmware = firmware;
        }
        let config =
            DialectConfig::new(self.profile.clone()).with_script(self.start_gcode, self.end_gcode);
        let mut driver = DeviceDriver::new(self.transport, config);
        driver.set_sink(sink);
        let info = driver.connect().await.map_err(to_error)?;
        Ok((
            DeviceSession {
                driver,
                profile: self.profile,
            },
            info,
        ))
    }
}

fn serial_profile_name(firmware: Firmware, port: &str) -> String {
    format!("{} @ {port}", firmware.as_str())
}

/// 用实际固件重建机器档案的固件默认值。
///
/// 仅在固件变化时重设固件相关默认项（如 EBB 的笔位），保留用户在机器面板编辑的
/// 笔控方式、激光功率、安全限位与其它用户配置。
fn profile_for_firmware(current: &MachineProfile, firmware: Firmware) -> MachineProfile {
    if current.firmware == firmware {
        return current.clone();
    }
    let defaults = MachineProfile::for_firmware(firmware);
    let mut profile = current.clone();
    profile.firmware = firmware;
    profile.pen_up_pos = defaults.pen_up_pos;
    profile.pen_down_pos = defaults.pen_down_pos;
    profile.name = match &current.port {
        Some(port) => serial_profile_name(firmware, port),
        None => current.name.clone(),
    };
    profile
}

/// 按固件与工作区设置组装连接档案：保留用户档案字段，仅更新速度/延时等会话设置。
fn simulator_profile(workspace: &Workspace, firmware: Firmware) -> MachineProfile {
    let mut profile = profile_for_firmware(&workspace.profile, firmware);
    profile.feed_rate = workspace.settings.feed_rate;
    profile.jog_speed = workspace.settings.jog_speed;
    profile.tool_on_delay = workspace.settings.tool_on_delay;
    profile.tool_off_delay = workspace.settings.tool_off_delay;
    profile.limits = workspace.profile.limits;
    profile
}

/// 一台已连接设备的会话：持有驱动，供后台任务串行执行命令。
pub struct DeviceSession {
    driver: DeviceDriver,
    profile: MachineProfile,
}

impl DeviceSession {
    /// 本次连接实际使用的机器档案（含自动识别出的固件）。
    pub fn profile(&self) -> &MachineProfile {
        &self.profile
    }

    /// 用最新档案与起止脚本更新会话方言配置（连接期间修改机器档案后同步生效）。
    pub fn apply_config(&mut self, config: DialectConfig) {
        self.profile = config.profile.clone();
        self.driver.update_config(config);
    }

    /// 执行一条设备操作。命令按调用顺序串行执行（调用方保证同一会话同一时刻只有一个持有者）。
    pub async fn execute(&mut self, command: DeviceCommand) -> Result<DeviceResult> {
        match command {
            DeviceCommand::Jog { dx, dy, feed } => {
                self.driver
                    .jog(Point::new(dx, dy), feed)
                    .await
                    .map_err(to_error)?;
                Ok(DeviceResult::Done)
            }
            DeviceCommand::Home => {
                self.driver.home().await.map_err(to_error)?;
                Ok(DeviceResult::Done)
            }
            DeviceCommand::ApplySettings => {
                self.driver.apply_settings().await.map_err(to_error)?;
                Ok(DeviceResult::Done)
            }
            DeviceCommand::SendRaw(line) => {
                self.driver.send_raw(&line).await.map_err(to_error)?;
                Ok(DeviceResult::Done)
            }
            DeviceCommand::SendJob(job) => {
                let outcome = self.driver.run_job(&job).await.map_err(to_error)?;
                Ok(DeviceResult::Job(outcome))
            }
        }
    }

    /// 取消标志：作业执行中置 `true` 可中止。
    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.driver.cancel_flag()
    }

    /// 断开并释放会话；关闭失败时向上传播错误。
    pub async fn disconnect(mut self) -> Result<()> {
        self.driver.disconnect().await.map_err(to_error)
    }
}

impl AppService {
    /// 用给定的内存传输（测试或仿真器注入）构造连接请求。
    pub(crate) fn connect_request(&self, transport: Box<dyn Transport>) -> ConnectRequest {
        ConnectRequest {
            transport,
            profile: self.workspace.profile.clone(),
            firmware_hint: Some(self.workspace.profile.firmware),
            start_gcode: self.workspace.settings.start_gcode.clone(),
            end_gcode: self.workspace.settings.end_gcode.clone(),
        }
    }

    /// 同步准备连接：创建传输（仿真器或打开串口）并把套用后的档案写入工作区。
    ///
    /// 串口握手与固件识别在 [`ConnectRequest::connect`] 中异步完成；界面层请用
    /// [`ConnectRequest::prepare`] 在后台任务中准备，避免打开串口阻塞 UI 线程。
    pub fn prepare_connect(&mut self, target: ConnectTarget) -> Result<ConnectRequest> {
        let request = ConnectRequest::prepare(target, &self.workspace)?;
        self.workspace.profile = request.profile.clone();
        Ok(request)
    }

    /// 一步完成连接（CLI / 测试使用）。界面层需要后台连接时请用
    /// [`ConnectRequest::prepare`] + [`ConnectRequest::connect`]。
    pub async fn connect_target(
        &mut self,
        target: ConnectTarget,
        sink: EventSink,
    ) -> Result<FirmwareInfo> {
        let request = ConnectRequest::prepare(target, &self.workspace)?;
        match request.connect(sink).await {
            Ok((session, info)) => {
                self.workspace.profile = session.profile().clone();
                self.session = Some(session);
                self.last_error = None;
                Ok(info)
            }
            Err(e) => {
                self.last_error = Some(e.to_string());
                self.state = crate::SessionState::Failed;
                Err(e)
            }
        }
    }
}

// ---------------------------------------------------------------------------------
// 固件自动识别（串口连接时使用）
// ---------------------------------------------------------------------------------

async fn read_line_timeout(transport: &mut dyn Transport, wait: Duration) -> Option<String> {
    match tokio::time::timeout(wait, transport.read_line()).await {
        Ok(Ok(line)) => Some(line),
        _ => None,
    }
}

fn banner_firmware(line: &str) -> Option<Firmware> {
    let trimmed = line.trim();
    if trimmed.starts_with("Grbl") {
        return Some(Firmware::Grbl);
    }
    if trimmed.starts_with("EBB") {
        return Some(Firmware::Ebb);
    }
    if trimmed.contains("K_AT") {
        return Some(Firmware::Kat);
    }
    if trimmed.contains("FIRMWARE_NAME") || trimmed.starts_with("echo:Marlin") {
        return Some(Firmware::Marlin);
    }
    None
}

/// 尽力识别串口对端固件：软复位读横幅 → `V`（EBB）→ `M115`（Marlin）。
///
/// K_AT 与 Marlin 使用同一套 G-code 方言，自动识别只能判定为 Marlin；
/// 需要 KAT 专有行为时请在界面手动选择固件。
async fn detect_firmware(transport: &mut dyn Transport) -> Result<Firmware> {
    // 1) Grbl：软复位 0x18 后输出 `Grbl x.y` 横幅（可能夹带空行/多行提示）。
    let _ = transport.write_bytes(&[0x18]).await;
    for _ in 0..4 {
        let Some(line) = read_line_timeout(transport, Duration::from_millis(600)).await else {
            break;
        };
        if let Some(fw) = banner_firmware(&line) {
            return Ok(fw);
        }
    }

    // 2) EBB：`V` 回复 `EBB Version x.y.z`。若有上一步延迟到达的其它固件横幅，
    //    按其真实类型返回，绝不一律当作 EBB。
    if transport.write_line("V\n").await.is_ok() {
        for _ in 0..4 {
            let Some(line) = read_line_timeout(transport, Duration::from_millis(600)).await else {
                break;
            };
            if let Some(fw) = banner_firmware(&line) {
                return Ok(fw);
            }
        }
    }

    // 3) Marlin：`M115` 回复含 `FIRMWARE_NAME:`，末尾以 `ok` 结束。
    //    仅接受 Marlin/KAT 横幅（KAT 与 Marlin 同方言，按 Marlin 处理）。
    if transport.write_line("M115\n").await.is_ok() {
        let mut found = false;
        for _ in 0..12 {
            let Some(line) = read_line_timeout(transport, Duration::from_millis(800)).await else {
                break;
            };
            if matches!(
                banner_firmware(&line),
                Some(Firmware::Marlin | Firmware::Kat)
            ) {
                found = true;
            }
            if found && line.trim() == "ok" {
                return Ok(Firmware::Marlin);
            }
        }
        if found {
            return Ok(Firmware::Marlin);
        }
    }

    Err(Error::Machine(
        "无法自动识别固件，请手动选择固件类型".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wm_core::PenMode;
    use wm_machine::testing::DeviceSim;

    #[test]
    fn detected_firmware_rebuilds_profile_defaults() {
        let mut placeholder = MachineProfile::for_firmware(Firmware::Grbl);
        placeholder.feed_rate = 1800;
        placeholder.jog_speed = 900;
        placeholder.tool_on_delay = 0.5;
        placeholder.tool_off_delay = 0.3;
        placeholder.port = Some("COM7".into());
        placeholder.baud = 115_200;
        placeholder.pen_mode = PenMode::ServoBachin;
        placeholder.laser_power = 777;
        placeholder.limits.width = 200.0;
        placeholder.limits.height = 150.0;
        placeholder.limits.max_feed_rate = 2000;
        assert_eq!(placeholder.pen_up_pos, 50);
        assert_eq!(placeholder.pen_down_pos, 0);

        let detected = profile_for_firmware(&placeholder, Firmware::Ebb);
        assert_eq!(detected.firmware, Firmware::Ebb);
        assert_eq!(detected.pen_up_pos, 12_000);
        assert_eq!(detected.pen_down_pos, 18_000);
        assert_eq!(detected.feed_rate, 1800);
        assert_eq!(detected.jog_speed, 900);
        assert_eq!(detected.tool_on_delay, 0.5);
        assert_eq!(detected.tool_off_delay, 0.3);
        assert_eq!(detected.port.as_deref(), Some("COM7"));
        assert_eq!(detected.baud, 115_200);
        assert_eq!(detected.name, "ebb @ COM7");
        // 用户配置的笔控/功率与安全限制在固件切换后保留
        assert_eq!(detected.pen_mode, PenMode::ServoBachin);
        assert_eq!(detected.laser_power, 777);
        assert_eq!(detected.limits, placeholder.limits);
    }

    #[test]
    fn prepare_connect_preserves_user_profile_edits() {
        let mut workspace = Workspace::default();
        workspace.settings.feed_rate = 1800;
        workspace.profile.pen_mode = PenMode::Laser;
        workspace.profile.laser_power = 420;
        workspace.profile.limits.max_laser_power = 500;
        workspace.profile.transform.invert_x = true;

        let request = ConnectRequest::prepare(
            ConnectTarget::Simulator {
                firmware: Firmware::Grbl,
            },
            &workspace,
        )
        .unwrap();
        assert_eq!(request.profile.pen_mode, PenMode::Laser);
        assert_eq!(request.profile.laser_power, 420);
        assert_eq!(request.profile.limits.max_laser_power, 500);
        assert!(request.profile.transform.invert_x);
        assert_eq!(request.profile.feed_rate, 1800);
        assert!(request.profile.port.is_none());
    }

    /// 复位后无横幅，但对 `V` 延迟回 Grbl 横幅的模拟设备。
    struct DelayedGrblBanner;

    impl DeviceSim for DelayedGrblBanner {
        fn name(&self) -> &'static str {
            "delayed-grbl"
        }

        fn on_line(&mut self, line: &str) -> Vec<String> {
            if line.trim() == "V" {
                vec!["Grbl 1.1f ['$' for help]".into()]
            } else {
                Vec::new()
            }
        }

        fn on_bytes(&mut self, _bytes: &[u8]) -> Vec<String> {
            // 用 4 个空行消耗复位后的横幅读取，模拟真正的横幅延迟到 V 阶段才到达
            vec![String::new(); 4]
        }
    }

    #[tokio::test]
    async fn delayed_grbl_banner_is_not_misidentified_as_ebb() {
        let mut transport = MockTransport::new(DelayedGrblBanner);
        let firmware = detect_firmware(&mut transport).await.unwrap();
        assert_eq!(firmware, Firmware::Grbl);
    }
}
