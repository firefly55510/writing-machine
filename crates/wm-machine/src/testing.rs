//! 协议仿真器（M2）：`GrblSim` / `MarlinSim` / `EbbSim` / `KatSim` 与 `MockTransport`。
//!
//! 仿真器按行处理命令并立即给出应答；`MockTransport` 在传输层之上支持故障注入：
//! - [`Fault::Error`]：用一条 `error:20`（Grbl）/`Error:...`（Marlin）替换本次应答；
//! - [`Fault::Resend`]：用 `Resend: N` 替换本次应答（Marlin）；
//! - [`Fault::Drop`]：吞掉本次应答（用于触发应答超时）；
//! - [`Fault::LoseOk`]：保留数据行但去掉 `ok`（用于触发超时/缺应答）。

use async_trait::async_trait;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::time::Duration;
use wm_core::Point;

use crate::transport::Transport;

/// 设备仿真器：吃一行命令，吐若干行应答（均不含行结束符）。
pub trait DeviceSim: Send + std::any::Any {
    fn name(&self) -> &'static str;
    fn on_line(&mut self, line: &str) -> Vec<String>;
    /// 裸字节（如 Grbl 0x18 软复位）。默认忽略。
    fn on_bytes(&mut self, _bytes: &[u8]) -> Vec<String> {
        Vec::new()
    }
}

/// 注入的故障。
#[derive(Debug, Clone, PartialEq)]
pub enum Fault {
    Error(String),
    Resend(u32),
    Drop,
    LoseOk,
}

// ---------------------------------------------------------------------------------------
// Grbl
// ---------------------------------------------------------------------------------------

/// Grbl 1.1 仿真器：维护 `$$` 设置表、当前位置与运行状态。
pub struct GrblSim {
    pub settings: HashMap<String, String>,
    pub pos: Point,
    pub state: String,
    pub version: String,
    pub feed: f64,
    pub received: Vec<String>,
}

impl Default for GrblSim {
    fn default() -> Self {
        let mut settings = HashMap::new();
        settings.insert("$30".into(), "12000".into());
        settings.insert("$31".into(), "18000".into());
        settings.insert("$6".into(), "1".into());
        settings.insert("$0".into(), "10".into());
        Self {
            settings,
            pos: Point::new(0.0, 0.0),
            state: "Idle".into(),
            version: "1.1f".into(),
            feed: 0.0,
            received: Vec::new(),
        }
    }
}

impl GrblSim {
    pub fn new() -> Self {
        Self::default()
    }

    fn parse_xy(line: &str) -> Option<(f64, f64)> {
        let bytes = line.as_bytes();
        let mut x = None;
        let mut y = None;
        let mut i = 0;
        while i < bytes.len() {
            let c = bytes[i] as char;
            if c == 'X' || c == 'Y' {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() {
                    let ch = bytes[end] as char;
                    if ch.is_ascii_digit() || ch == '.' || ch == '-' {
                        end += 1;
                    } else {
                        break;
                    }
                }
                if let Ok(v) = line[start..end].parse::<f64>() {
                    if c == 'X' {
                        x = Some(v);
                    } else {
                        y = Some(v);
                    }
                }
                i = end;
            } else {
                i += 1;
            }
        }
        Some((x?, y?))
    }
}

impl DeviceSim for GrblSim {
    fn name(&self) -> &'static str {
        "grbl"
    }

    fn on_line(&mut self, line: &str) -> Vec<String> {
        self.received.push(line.to_string());
        let trimmed = line.trim();
        if trimmed == "?" {
            return vec![format!(
                "<{}|MPos:{:.3},{:.3},0.000|FS:0,0>",
                self.state, self.pos.x, self.pos.y
            )];
        }
        if trimmed == "$$" {
            let mut keys: Vec<&String> = self.settings.keys().collect();
            keys.sort();
            let mut out: Vec<String> = keys
                .iter()
                .map(|k| format!("{k}={}", self.settings[*k]))
                .collect();
            out.push("ok".into());
            return out;
        }
        if let Some(rest) = trimmed.strip_prefix("$J=") {
            let body = rest.replace("G21G91", "");
            if let Some((x, y)) = Self::parse_xy(&body) {
                self.pos.x += x;
                self.pos.y += y;
            }
            return vec!["ok".into()];
        }
        if let Some(rest) = trimmed.strip_prefix('$') {
            if let Some((k, v)) = rest.split_once('=') {
                self.settings.insert(format!("${k}"), v.to_string());
                return vec!["ok".into()];
            }
            if trimmed == "$H" {
                self.pos = Point::new(0.0, 0.0);
            }
            return vec!["ok".into()];
        }
        if trimmed.starts_with("G0 ") || trimmed.starts_with("G1 ") && trimmed.contains('X') {
            if let Some((x, y)) = Self::parse_xy(trimmed) {
                self.pos = Point::new(x, y);
            }
            if let Some(idx) = trimmed.find('F') {
                if let Ok(f) = trimmed[idx + 1..].trim().parse::<f64>() {
                    self.feed = f;
                }
            }
            return vec!["ok".into()];
        }
        if trimmed == "G90G0 X0Y0" || trimmed == "G0 X0Y0" {
            self.pos = Point::new(0.0, 0.0);
            return vec!["ok".into()];
        }
        vec!["ok".into()]
    }

    fn on_bytes(&mut self, bytes: &[u8]) -> Vec<String> {
        if bytes.contains(&0x18) {
            self.state = "Idle".into();
            return vec![format!("Grbl {} ['$' for help]", self.version)];
        }
        Vec::new()
    }
}

// ---------------------------------------------------------------------------------------
// Marlin / KAT
// ---------------------------------------------------------------------------------------

/// Marlin 2.x 仿真器。
pub struct MarlinSim {
    pub pos: Point,
    pub feed: f64,
    pub servos: HashMap<u8, u16>,
    pub absolute: bool,
    pub received: Vec<String>,
}

impl Default for MarlinSim {
    fn default() -> Self {
        Self {
            pos: Point::new(0.0, 0.0),
            feed: 0.0,
            servos: HashMap::new(),
            absolute: true,
            received: Vec::new(),
        }
    }
}

impl MarlinSim {
    pub fn new() -> Self {
        Self::default()
    }

    fn firmware_line(&self) -> String {
        "FIRMWARE_NAME:Marlin 2.0.9 (Dec 2021) SOURCE_CODE_URL:github.com/MarlinFirmware"
            .to_string()
    }

    fn handle_motion(&mut self, line: &str) {
        if line.starts_with("G91") {
            self.absolute = false;
            return;
        }
        if line.starts_with("G90") {
            self.absolute = true;
            return;
        }
        let is_move = line.starts_with("G0") || line.starts_with("G1");
        if !is_move {
            return;
        }
        let mut x = None;
        let mut y = None;
        // 形如 "G0 X10.000Y20.000F2000"（X/Y 之间无空格）或 "G0 X1Y2F500"
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let c = bytes[i] as char;
            if c == 'X' || c == 'Y' || c == 'F' || c == 'E' || c == 'Z' {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() {
                    let ch = bytes[end] as char;
                    if ch.is_ascii_digit() || ch == '.' || ch == '-' {
                        end += 1;
                    } else {
                        break;
                    }
                }
                if let Ok(v) = line[start..end].parse::<f64>() {
                    match c {
                        'X' => x = Some(v),
                        'Y' => y = Some(v),
                        'F' => self.feed = v,
                        _ => {}
                    }
                }
                i = end;
            } else {
                i += 1;
            }
        }
        if self.absolute {
            if let Some(x) = x {
                self.pos.x = x;
            }
            if let Some(y) = y {
                self.pos.y = y;
            }
        } else {
            if let Some(x) = x {
                self.pos.x += x;
            }
            if let Some(y) = y {
                self.pos.y += y;
            }
        }
    }
}

impl DeviceSim for MarlinSim {
    fn name(&self) -> &'static str {
        "marlin"
    }

    fn on_line(&mut self, line: &str) -> Vec<String> {
        let trimmed = line.trim();
        self.received.push(trimmed.to_string());
        if trimmed == "M115" {
            return vec![self.firmware_line(), "ok".into()];
        }
        if let Some(rest) = trimmed.strip_prefix("M280") {
            // M280P0S<angle>
            if let Some(pos) = rest.find('S') {
                if let Ok(angle) = rest[pos + 1..].parse::<u16>() {
                    self.servos.insert(0, angle);
                }
            }
            return vec!["ok".into()];
        }
        if trimmed.starts_with("G28") {
            self.pos = Point::new(0.0, 0.0);
            return vec!["ok".into()];
        }
        self.handle_motion(trimmed);
        vec!["ok".into()]
    }
}

/// K_AT 写字机仿真器：Marlin 变体，`M998`（出纸）后回报 `paper ready`。
pub struct KatSim {
    inner: MarlinSim,
    pub paper_ready: bool,
}

impl Default for KatSim {
    fn default() -> Self {
        Self {
            inner: MarlinSim::new(),
            paper_ready: false,
        }
    }
}

impl KatSim {
    pub fn new() -> Self {
        Self::default()
    }
}

impl DeviceSim for KatSim {
    fn name(&self) -> &'static str {
        "kat"
    }

    fn on_line(&mut self, line: &str) -> Vec<String> {
        let trimmed = line.trim();
        if trimmed == "M115" {
            self.inner.received.push(trimmed.to_string());
            return vec![
                "FIRMWARE_NAME:Marlin 2.0.9 K_AT paper-writer".to_string(),
                "ok".into(),
            ];
        }
        if trimmed == "M998" {
            self.inner.received.push(trimmed.to_string());
            self.paper_ready = true;
            return vec!["paper ready".into(), "ok".into()];
        }
        self.inner.on_line(trimmed)
    }
}

// ---------------------------------------------------------------------------------------
// EBB
// ---------------------------------------------------------------------------------------

/// EiBotBoard 仿真器：记录 `SC` 设置、累计 `XM` 步数与 `SP` 笔态。
pub struct EbbSim {
    pub version: String,
    pub sc: HashMap<u8, i64>,
    pub pos_steps: (i64, i64),
    pub pen_down: bool,
    pub last_duration_ms: Option<i64>,
    pub received: Vec<String>,
    pub timing_sum_ms: i64,
}

impl Default for EbbSim {
    fn default() -> Self {
        Self {
            version: "3.0.2".into(),
            sc: HashMap::new(),
            pos_steps: (0, 0),
            pen_down: false,
            last_duration_ms: None,
            received: Vec::new(),
            timing_sum_ms: 0,
        }
    }
}

impl EbbSim {
    pub fn new() -> Self {
        Self::default()
    }
}

impl DeviceSim for EbbSim {
    fn name(&self) -> &'static str {
        "ebb"
    }

    fn on_line(&mut self, line: &str) -> Vec<String> {
        let trimmed = line.trim();
        self.received.push(trimmed.to_string());
        if trimmed == "V" || trimmed == "VV" {
            return vec![format!("EBB Version {}", self.version), "OK".into()];
        }
        if let Some(rest) = trimmed.strip_prefix("SC,") {
            let parts: Vec<&str> = rest.split(',').collect();
            if parts.len() == 2 {
                if let (Ok(k), Ok(v)) = (parts[0].parse::<u8>(), parts[1].parse::<i64>()) {
                    self.sc.insert(k, v);
                }
            }
            return vec!["OK".into()];
        }
        if let Some(rest) = trimmed.strip_prefix("XM,") {
            let parts: Vec<&str> = rest.split(',').collect();
            if parts.len() == 3 {
                let dur = parts[0].parse::<i64>().unwrap_or(0);
                let dx = parts[1].parse::<i64>().unwrap_or(0);
                let dy = parts[2].parse::<i64>().unwrap_or(0);
                self.last_duration_ms = Some(dur);
                self.timing_sum_ms += dur;
                self.pos_steps.0 += dx;
                self.pos_steps.1 += dy;
            }
            return vec!["OK".into()];
        }
        if let Some(rest) = trimmed.strip_prefix("SP,") {
            let parts: Vec<&str> = rest.split(',').collect();
            if parts.len() >= 2 {
                let state = parts[0].parse::<u8>().unwrap_or(1);
                let dur = parts[1].parse::<i64>().unwrap_or(0);
                self.pen_down = state == 0;
                self.timing_sum_ms += dur;
            }
            return vec!["OK".into()];
        }
        vec!["OK".into()]
    }
}

// ---------------------------------------------------------------------------------------
// MockTransport
// ---------------------------------------------------------------------------------------

/// 内存回环传输：把写入的行交给仿真器，把应答排入读取队列。
pub struct MockTransport {
    sim: Box<dyn DeviceSim>,
    out: VecDeque<String>,
    sent: Vec<String>,
    faults: VecDeque<Fault>,
    /// 每次写入前的模拟延迟（默认 0）。
    pub latency: Duration,
}

impl MockTransport {
    pub fn new(sim: impl DeviceSim + 'static) -> Self {
        Self {
            sim: Box::new(sim),
            out: VecDeque::new(),
            sent: Vec::new(),
            faults: VecDeque::new(),
            latency: Duration::ZERO,
        }
    }

    pub fn grbl() -> Self {
        Self::new(GrblSim::new())
    }

    pub fn marlin() -> Self {
        Self::new(MarlinSim::new())
    }

    pub fn kat() -> Self {
        Self::new(KatSim::new())
    }

    pub fn ebb() -> Self {
        Self::new(EbbSim::new())
    }

    /// 排队一个将在后续写入时注入的故障。
    pub fn push_fault(&mut self, fault: Fault) {
        self.faults.push_back(fault);
    }

    /// 注入一条主动上报的应答行（例如 Grbl 异步状态报告）。
    pub fn push_response(&mut self, line: impl Into<String>) {
        self.out.push_back(line.into());
    }

    /// 已发送的命令行（不含行结束符）。
    pub fn sent_lines(&self) -> &[String] {
        &self.sent
    }

    fn apply_fault(&mut self, fault: Fault, responses: Vec<String>) -> Vec<String> {
        match fault {
            Fault::Error(msg) => vec![msg],
            Fault::Resend(n) => vec![format!("Resend: {n}")],
            Fault::Drop => Vec::new(),
            Fault::LoseOk => responses
                .into_iter()
                .filter(|l| !l.eq_ignore_ascii_case("ok"))
                .collect(),
        }
    }
}

#[async_trait]
impl Transport for MockTransport {
    async fn write_line(&mut self, line: &str) -> io::Result<()> {
        if !self.latency.is_zero() {
            tokio::time::sleep(self.latency).await;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']).to_string();
        self.sent.push(trimmed.clone());
        let responses = self.sim.on_line(&trimmed);
        let responses = match self.faults.pop_front() {
            Some(f) => {
                // 先按故障改写；若被丢弃的应答属于后续命令，需回滚仿真器副作用不在本层处理。
                self.apply_fault(f, responses)
            }
            None => responses,
        };
        for r in responses {
            self.out.push_back(r);
        }
        Ok(())
    }

    async fn read_line(&mut self) -> io::Result<String> {
        match self.out.pop_front() {
            Some(line) => Ok(line),
            None => {
                // 没有应答：一直挂起，由驱动的超时包裹（tokio::time::timeout）裁决。
                std::future::pending::<()>().await;
                unreachable!()
            }
        }
    }

    async fn write_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.sent.push(format!("<bytes:{bytes:02x?}>"));
        for r in self.sim.on_bytes(bytes) {
            self.out.push_back(r);
        }
        Ok(())
    }
}

impl MockTransport {
    /// 以具体类型取仿真器状态，例如 `transport.sim_as::<GrblSim>()`。
    pub fn sim_as<T: DeviceSim + 'static>(&self) -> Option<&T> {
        let any: &dyn std::any::Any = self.sim.as_ref();
        any.downcast_ref::<T>()
    }
}
