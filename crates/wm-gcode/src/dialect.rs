//! 固件方言：命令构造 + 响应行解析（逐行对照 `machine/{grbl,marlin,ebb,kat}`）。
//!
//! 每个固件实现一个 [`Dialect`]，由 `wm-machine` 的驱动调用；导出 G-code 时由
//! [`emit_program`] 把 [`Action`] 序列翻译成程序文本。所有返回的行都不含行结束符，
//! 由调用方按 [`Dialect::line_ending`] 拼接。
//!
//! 与原实现的差异（有意为之）：
//! - 原程序在字符串里混用 `"\r\n"` 与发送时的 `"\n"`；这里统一为每个固件一个行结束符。
//! - 原程序把空的自定义起止代码也写出空行；这里跳过空行。
//! - 原程序 `startGcode` 原样拼接；这里按 `default.properties` 的注释约定用 `;` 分隔多条命令。

use std::time::Duration;

use wm_core::{Firmware, MachineProfile, PenMode, Point};

/// 设备应答的语义化结果。
#[derive(Debug, Clone, PartialEq)]
pub enum DeviceResponse {
    Ok,
    Error(String),
    Resend(u32),
    Status {
        state: String,
        position: Option<Point>,
    },
    Info(String),
    Setting {
        key: String,
        value: String,
    },
    Raw(String),
}

/// 固件方言接口。
pub trait Dialect: Send {
    fn firmware(&self) -> Firmware;

    /// 行结束符：Grbl/EBB 为 `"\r\n"`，Marlin/KAT 为 `"\n"`。
    fn line_ending(&self) -> &'static str;

    /// 连接后的握手命令（Grbl 查询版本 / `$$`，Marlin `M115`，EBB `V`）。
    fn handshake(&mut self) -> Vec<String>;

    /// 程序开始：单位/绝对坐标/速度、抬笔、自定义起始代码。
    fn begin(&mut self) -> Vec<String>;

    /// 程序结束：抬笔、自定义结束代码。
    fn end(&mut self) -> Vec<String>;

    /// 落笔 / 抬笔。
    fn pen(&mut self, down: bool) -> Vec<String>;

    /// 空移。
    fn rapid(&mut self, to: Point) -> Vec<String>;

    /// 走线。
    fn linear(&mut self, to: Point, feed: u32) -> Vec<String>;

    /// 回原点。
    fn home(&mut self) -> Vec<String>;

    /// 相对点动。
    fn jog(&mut self, delta: Point, feed: u32) -> Vec<String>;

    /// 把当前笔参数写入设备（Grbl `$30/$31/$6`、EBB `SC` 等）。
    fn apply_settings(&mut self) -> Vec<String>;

    /// 解析一行设备应答。
    fn parse(&self, line: &str) -> Vec<DeviceResponse>;

    /// 需要写入的裸字节（Grbl 软复位 `0x18`）；无则 `None`。
    fn reset_bytes(&self) -> Option<Vec<u8>> {
        None
    }

    /// 急停 / 取消时追加发送的命令。
    fn stop_commands(&mut self) -> Vec<String> {
        Vec::new()
    }

    /// 握手阶段从版本文本更新方言状态（如 Grbl 版本决定点动语法）。
    fn set_version(&mut self, _version: &str) {}

    /// 更新机器档案/起止脚本，保留版本、步进位置等运行期状态。
    fn update_config(&mut self, config: DialectConfig);

    /// 当前已知的固件版本串。
    fn version(&self) -> Option<String> {
        None
    }

    /// 该命令在驱动基础超时之上需要的额外等待时长。
    ///
    /// EBB 的 `XM`/`SM`/`SP` 等命令是**动作完成后才回 OK**（同步协议），
    /// 长移动的等待时间必须覆盖命令自带的时长，否则实机必然超时。
    fn command_extra_wait(&self, _line: &str) -> Duration {
        Duration::ZERO
    }
}

/// 方言共用的配置快照。
#[derive(Debug, Clone)]
pub struct DialectConfig {
    pub profile: MachineProfile,
    pub start_gcode: String,
    pub end_gcode: String,
}

impl DialectConfig {
    pub fn new(profile: MachineProfile) -> Self {
        Self {
            profile,
            start_gcode: String::new(),
            end_gcode: String::new(),
        }
    }

    pub fn with_script(mut self, start: impl Into<String>, end: impl Into<String>) -> Self {
        self.start_gcode = start.into();
        self.end_gcode = end.into();
        self
    }
}

/// 按固件构造对应方言。
pub fn dialect_for(config: DialectConfig) -> Box<dyn Dialect> {
    match config.profile.firmware {
        Firmware::Grbl => Box::new(GrblDialect::new(config)),
        Firmware::Marlin => Box::new(MarlinDialect::new(config, false)),
        Firmware::Kat => Box::new(MarlinDialect::new(config, true)),
        Firmware::Ebb => Box::new(EbbDialect::new(config)),
    }
}

/// 把自定义多行脚本拆成命令：支持 `;` 与换行分隔，忽略空行与 `#` 注释行。
pub fn split_script(script: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in script.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        for part in line.split(';') {
            let part = part.trim();
            if !part.is_empty() {
                out.push(part.to_string());
            }
        }
    }
    out
}

fn fmt3(v: f64) -> String {
    let s = format!("{v:.3}");
    // 避免 "-0.000"
    if s == "-0.000" {
        "0.000".to_string()
    } else {
        s
    }
}

fn delay_ms(seconds: f64) -> i64 {
    (seconds * 1000.0) as i64
}

// =====================================================================================
// Grbl
// =====================================================================================

/// Grbl 1.1 / 0.9 方言。
#[derive(Debug, Clone)]
pub struct GrblDialect {
    pub config: DialectConfig,
    /// 固件版本串（握手时由 `Grbl 1.1f` 横幅解析），用于决定点动语法与 `$` 设置。
    pub version: Option<String>,
}

impl GrblDialect {
    pub fn new(config: DialectConfig) -> Self {
        Self {
            config,
            version: None,
        }
    }

    /// 版本是否 >= 1.1（决定 `$J=` 点动与 `$30/$31/$6` 设置）。
    ///
    /// 真实横幅的版本号带字母后缀（`0.9j`、`1.1h`），先取前导数字段再比较；
    /// 无法解析时才按新版处理。
    pub fn is_v11(&self) -> bool {
        match &self.version {
            Some(v) => {
                let numeric: String = v
                    .trim()
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '.')
                    .collect();
                numeric.parse::<f64>().map_or(true, |n| n >= 1.1)
            }
            None => true,
        }
    }

    fn pen_line(&self, up: bool) -> String {
        let p = &self.config.profile;
        match p.pen_mode {
            PenMode::Servo | PenMode::Laser | PenMode::Extruder | PenMode::Fan => {
                if up {
                    "M5".to_string()
                } else {
                    format!("M3S{}", p.laser_power)
                }
            }
            PenMode::Stepper => {
                let z = if up { p.pen_up_mm } else { p.pen_down_mm };
                format!("G1G90 Z{z}F{}", p.z_speed)
            }
            PenMode::ServoBachin => {
                if up {
                    format!("M3S{}", p.pen_up_pos)
                } else {
                    format!("M3S{}", p.pen_down_pos)
                }
            }
        }
    }

    fn line(&self, prefix: &str, x: f64, y: f64, feed: u32) -> String {
        format!("{prefix} X{}Y{}F{feed}", fmt3(x), fmt3(y))
    }
}

impl Dialect for GrblDialect {
    fn firmware(&self) -> Firmware {
        Firmware::Grbl
    }

    fn update_config(&mut self, config: DialectConfig) {
        self.config = config;
    }

    fn line_ending(&self) -> &'static str {
        "\r\n"
    }

    fn handshake(&mut self) -> Vec<String> {
        // 原程序：连接后发软复位(0x18)，等待 "Grbl x.y" 横幅后 `$$` 读取设置。
        vec!["$$".to_string()]
    }

    fn begin(&mut self) -> Vec<String> {
        let mut lines = split_script(&self.config.start_gcode);
        lines.push("G21".into());
        lines.push("G90".into());
        lines.push(format!("F{}", self.config.profile.feed_rate));
        lines.push(self.pen_line(true));
        lines
    }

    fn end(&mut self) -> Vec<String> {
        let mut lines = vec![self.pen_line(true)];
        let p = &self.config.profile;
        if p.tool_off_delay > 0.0 {
            // 原实现直接拼 float：`G4 P0.2`
            lines.push(format!("G4 P{}", p.tool_off_delay));
        }
        lines.push("G90G0 X0Y0".into());
        lines.extend(split_script(&self.config.end_gcode));
        lines
    }

    fn pen(&mut self, down: bool) -> Vec<String> {
        vec![self.pen_line(!down)]
    }

    fn rapid(&mut self, to: Point) -> Vec<String> {
        vec![self.line("G0", to.x, to.y, self.config.profile.jog_speed)]
    }

    fn linear(&mut self, to: Point, feed: u32) -> Vec<String> {
        vec![self.line("G1", to.x, to.y, feed)]
    }

    fn home(&mut self) -> Vec<String> {
        vec!["G90G0 X0Y0".into()]
    }

    fn jog(&mut self, delta: Point, feed: u32) -> Vec<String> {
        if self.is_v11() {
            // $J= 点动不改变模态状态
            vec![format!("$J=G21G91X{}Y{}Z0F{feed}", delta.x, delta.y)]
        } else {
            // 0.9 无 $J=：相对移动后必须恢复 G90，避免后续绝对移动被解释为相对
            vec![
                format!("G21G91X{}Y{}Z0F{feed}", delta.x, delta.y),
                "G90".into(),
            ]
        }
    }

    fn apply_settings(&mut self) -> Vec<String> {
        let p = &self.config.profile;
        if self.is_v11() {
            vec![
                format!("$30={}", p.pen_up_pos),
                format!("$31={}", p.pen_down_pos),
                format!("$6={}", if p.eco_servo { 1 } else { 0 }),
            ]
        } else {
            Vec::new()
        }
    }

    fn parse(&self, line: &str) -> Vec<DeviceResponse> {
        let line = line.trim();
        if line.is_empty() {
            return Vec::new();
        }
        if line.eq_ignore_ascii_case("ok") {
            return vec![DeviceResponse::Ok];
        }
        if let Some(rest) = line.strip_prefix("Grbl") {
            return vec![
                DeviceResponse::Info(line.to_string()),
                DeviceResponse::Raw(format!("version:{rest}")),
            ];
        }
        if line.starts_with('<') && line.ends_with('>') {
            let inner = &line[1..line.len() - 1];
            let mut fields = inner.split('|');
            let state = fields.next().unwrap_or("").to_string();
            let mut position = None;
            for field in fields {
                if let Some(rest) = field
                    .strip_prefix("MPos:")
                    .or_else(|| field.strip_prefix("Pos:"))
                {
                    let nums: Vec<&str> = rest.split(',').collect();
                    if nums.len() >= 2 {
                        if let (Ok(x), Ok(y)) = (nums[0].parse::<f64>(), nums[1].parse::<f64>()) {
                            position = Some(Point::new(x, y));
                        }
                    }
                }
            }
            return vec![DeviceResponse::Status { state, position }];
        }
        if let Some(rest) = line.strip_prefix("error") {
            let code = rest.trim().trim_start_matches(':').trim();
            return vec![DeviceResponse::Error(format!("error{code}"))];
        }
        if line.starts_with("ALARM") {
            return vec![DeviceResponse::Error(line.to_string())];
        }
        if line.starts_with('$') && line.contains('=') {
            if let Some((key, value)) = line.split_once('=') {
                let value = value.split_whitespace().next().unwrap_or("").to_string();
                return vec![DeviceResponse::Setting {
                    key: key.to_string(),
                    value,
                }];
            }
        }
        if line.starts_with('[') && line.ends_with(']') {
            return vec![DeviceResponse::Info(line.to_string())];
        }
        vec![DeviceResponse::Raw(line.to_string())]
    }

    fn reset_bytes(&self) -> Option<Vec<u8>> {
        Some(vec![0x18])
    }

    fn stop_commands(&mut self) -> Vec<String> {
        // 软复位解除告警并中止当前运动
        Vec::new()
    }

    fn set_version(&mut self, version: &str) {
        self.version = Some(version.to_string());
    }

    fn version(&self) -> Option<String> {
        self.version.clone()
    }
}

// =====================================================================================
// Marlin / KAT
// =====================================================================================

/// Marlin 方言；`kat = true` 时启用 KAT 写字机差异（笔控 E 轴、纸就绪协议、结束卷纸动作）。
#[derive(Debug, Clone)]
pub struct MarlinDialect {
    pub config: DialectConfig,
    pub kat: bool,
}

impl MarlinDialect {
    pub fn new(config: DialectConfig, kat: bool) -> Self {
        Self { config, kat }
    }

    fn pen_line(&self, up: bool) -> String {
        let p = &self.config.profile;
        if self.kat {
            // KAT 扩展板：抬笔 E=0.2，落笔 E=6，速度 F4000
            return format!("G1G90 E{}F4000", if up { "0.2" } else { "6" });
        }
        match p.pen_mode {
            PenMode::Servo | PenMode::Laser | PenMode::ServoBachin => {
                format!("M280P0S{}", if up { p.pen_up_pos } else { p.pen_down_pos })
            }
            PenMode::Stepper => {
                let z = if up { p.pen_up_mm } else { p.pen_down_mm };
                format!("G1G90 Z{z}F{}", p.z_speed)
            }
            PenMode::Extruder => {
                let e = if up { p.pen_up_mm } else { p.pen_down_mm };
                format!("G1G90 E{e}F{}", p.z_speed)
            }
            PenMode::Fan => {
                if up {
                    "M107".to_string()
                } else {
                    format!("M106 S{}", p.fan_speed)
                }
            }
        }
    }

    fn home_line(&self) -> String {
        format!("G0 X0Y0F{}", self.config.profile.jog_speed)
    }

    fn offset_line(&self, offsets: (f64, f64)) -> String {
        format!("G92X{}Y{}Z0", offsets.0, offsets.1)
    }
}

impl Dialect for MarlinDialect {
    fn firmware(&self) -> Firmware {
        if self.kat {
            Firmware::Kat
        } else {
            Firmware::Marlin
        }
    }

    fn update_config(&mut self, config: DialectConfig) {
        self.config = config;
    }

    fn line_ending(&self) -> &'static str {
        "\n"
    }

    fn handshake(&mut self) -> Vec<String> {
        vec!["M115".to_string()]
    }

    fn begin(&mut self) -> Vec<String> {
        if self.kat {
            // KAT 的 begin 只绑定驱动，不输出指令（见 kat/a.java）
            return Vec::new();
        }
        let mut lines = split_script(&self.config.start_gcode);
        lines.push("G21".into());
        lines.push("G90".into());
        lines.push(self.offset_line((0.0, 0.0)));
        lines
    }

    fn end(&mut self) -> Vec<String> {
        let mut lines = vec![self.pen_line(true)];
        let p = &self.config.profile;
        if p.tool_off_delay > 0.0 {
            lines.push(format!("G4 P{}", delay_ms(p.tool_off_delay)));
        }
        if self.kat {
            // kat/b.java：r() = "G0 X290 F3000"，q() = "G0 Y420 F8000"
            lines.push("G0 X290 F3000".into());
            lines.push("G0 Y420 F8000".into());
        } else {
            lines.push(self.home_line());
        }
        lines.extend(split_script(&self.config.end_gcode));
        lines
    }

    fn pen(&mut self, down: bool) -> Vec<String> {
        vec![self.pen_line(!down)]
    }

    fn rapid(&mut self, to: Point) -> Vec<String> {
        vec![format!(
            "G0 X{}Y{}F{}",
            fmt3(to.x),
            fmt3(to.y),
            self.config.profile.jog_speed
        )]
    }

    fn linear(&mut self, to: Point, feed: u32) -> Vec<String> {
        vec![format!("G1 X{}Y{}F{feed}", fmt3(to.x), fmt3(to.y))]
    }

    fn home(&mut self) -> Vec<String> {
        vec!["G90".into(), self.home_line()]
    }

    fn jog(&mut self, delta: Point, feed: u32) -> Vec<String> {
        vec![
            "G91".into(),
            format!("G0 X{}Y{}F{feed}", delta.x, delta.y),
            "G90".into(),
        ]
    }

    fn apply_settings(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn parse(&self, line: &str) -> Vec<DeviceResponse> {
        let line = line.trim();
        if line.is_empty() {
            return Vec::new();
        }
        let lowered = line.to_ascii_lowercase();
        if lowered == "ok" {
            return vec![DeviceResponse::Ok];
        }
        if let Some(rest) = line.strip_prefix("Resend:") {
            if let Ok(n) = rest.trim().parse::<u32>() {
                return vec![DeviceResponse::Resend(n)];
            }
        }
        if lowered.starts_with("error:") {
            return vec![DeviceResponse::Error(line.to_string())];
        }
        if self.kat && line == "paper ready" {
            return vec![DeviceResponse::Info("paper ready".to_string())];
        }
        if line.starts_with("echo:") {
            return vec![DeviceResponse::Info(line.to_string())];
        }
        if line.contains("FIRMWARE_NAME:Marlin")
            || line.starts_with("Marlin")
            || line.contains("K_AT")
        {
            return vec![DeviceResponse::Info(line.to_string())];
        }
        vec![DeviceResponse::Raw(line.to_string())]
    }
}

// =====================================================================================
// EBB (EiBotBoard)
// =====================================================================================

/// EiBotBoard 方言：`XM,时长ms,dx步,dy步` 相对步进移动，`SP,0/1,时长ms` 控制笔舵机。
#[derive(Debug, Clone)]
pub struct EbbDialect {
    pub config: DialectConfig,
    /// 最近一次已知位置（步）。
    pos_steps: (f64, f64),
    /// 小数步进余量（对应原 `float[] c = new float[2]`）。
    residual: (f64, f64),
    /// 累计发往设备的步数（用于结束/回原点时反向回退，对应原 `e/f`）。
    sent_steps: (i64, i64),
    pen_down: bool,
}

impl EbbDialect {
    pub fn new(config: DialectConfig) -> Self {
        Self {
            config,
            pos_steps: (0.0, 0.0),
            residual: (0.0, 0.0),
            sent_steps: (0, 0),
            pen_down: false,
        }
    }

    /// 当前累计步数（测试与调试用）。
    pub fn sent_steps(&self) -> (i64, i64) {
        self.sent_steps
    }

    /// 原 `machine.ebb.b.a(dx, dy, speed, is_steps, residual, out_steps)` 的移植。
    fn move_command(
        &mut self,
        dx: f64,
        dy: f64,
        speed_mm_min: f64,
        units_are_steps: bool,
    ) -> Option<String> {
        let p = &self.config.profile;
        let steps_per_mm = f64::from(p.mm_to_steps).max(1.0);
        // 速度换算：mm/min → 步/秒，上限 25000 步/秒；
        // 下限 1 步/秒：feed=0 等非法输入避免除零产生天文数字 duration
        let speed = (speed_mm_min / 60.0 * steps_per_mm).clamp(1.0, 25000.0);
        let (fx, fy) = if units_are_steps {
            (dx, dy)
        } else {
            (dx * steps_per_mm, dy * steps_per_mm)
        };
        let mut sx = fx.trunc();
        let mut sy = fy.trunc();
        if !units_are_steps {
            self.residual.0 += fx - sx;
            self.residual.1 += fy - sy;
            while self.residual.0.abs() >= 1.0 {
                let t = self.residual.0.trunc();
                sx += t;
                self.residual.0 -= t;
            }
            while self.residual.1.abs() >= 1.0 {
                let t = self.residual.1.trunc();
                sy += t;
                self.residual.1 -= t;
            }
        }
        let ix = sx as i64;
        let iy = sy as i64;
        let duration_ms = ((ix.abs().max(iy.abs()) as f64) / speed * 1000.0).round() as i64;
        let duration_ms = duration_ms.max(1);
        self.sent_steps.0 += ix;
        self.sent_steps.1 += iy;
        if ix == 0 && iy == 0 {
            // 不足一步：原实现在 a(StringBuffer, x, y, jog) 中会先判 dx/dy 是否为零，
            // 非零但取整为 0 步时仍会生成 XM,1,0,0。
        }
        Some(format!("XM,{duration_ms},{ix},{iy}"))
    }
}

impl Dialect for EbbDialect {
    fn firmware(&self) -> Firmware {
        Firmware::Ebb
    }

    fn update_config(&mut self, config: DialectConfig) {
        // 仅替换配置，保留 pos_steps / residual / sent_steps / pen_down 运行期状态
        self.config = config;
    }

    fn line_ending(&self) -> &'static str {
        "\r\n"
    }

    fn handshake(&mut self) -> Vec<String> {
        vec!["V".to_string()]
    }

    fn begin(&mut self) -> Vec<String> {
        self.pos_steps = (0.0, 0.0);
        self.residual = (0.0, 0.0);
        self.sent_steps = (0, 0);
        self.pen_down = false;
        let mut lines = split_script(&self.config.start_gcode);
        // 起始抬笔（原生成器在首个空移前调用 d() → SP,1,offDelay）
        lines.extend(self.pen(false));
        lines
    }

    fn end(&mut self) -> Vec<String> {
        let mut lines = self.pen(false);
        // 反向回退累计步数（b.a(-e, -f, jogSpeed, 1, null)）
        let (sx, sy) = self.sent_steps;
        if sx != 0 || sy != 0 {
            if let Some(cmd) = self.move_command(
                -(sx as f64),
                -(sy as f64),
                f64::from(self.config.profile.jog_speed),
                true,
            ) {
                lines.push(cmd);
            }
        }
        lines.extend(split_script(&self.config.end_gcode));
        lines
    }

    fn pen(&mut self, down: bool) -> Vec<String> {
        self.pen_down = down;
        let p = &self.config.profile;
        if down {
            vec![format!("SP,0,{}", delay_ms(p.tool_on_delay))]
        } else {
            vec![format!("SP,1,{}", delay_ms(p.tool_off_delay))]
        }
    }

    fn rapid(&mut self, to: Point) -> Vec<String> {
        let speed = f64::from(self.config.profile.jog_speed);
        self.move_to(to, speed)
    }

    fn linear(&mut self, to: Point, feed: u32) -> Vec<String> {
        self.move_to(to, f64::from(feed))
    }

    fn home(&mut self) -> Vec<String> {
        let speed = f64::from(self.config.profile.jog_speed);
        let (px, py) = self.pos_steps;
        let mut lines = Vec::new();
        if let Some(cmd) = self.move_command(-px, -py, speed, true) {
            lines.push(cmd);
        }
        self.pos_steps = (0.0, 0.0);
        lines
    }

    fn jog(&mut self, delta: Point, feed: u32) -> Vec<String> {
        let cmd = self.move_command(delta.x, delta.y, f64::from(feed), false);
        self.pos_steps.0 += delta.x * f64::from(self.config.profile.mm_to_steps);
        self.pos_steps.1 += delta.y * f64::from(self.config.profile.mm_to_steps);
        cmd.into_iter().collect()
    }

    fn apply_settings(&mut self) -> Vec<String> {
        let p = &self.config.profile;
        vec![
            format!("SC,4,{}", p.pen_up_pos),
            format!("SC,5,{}", p.pen_down_pos),
            format!("SC,11,{}", p.servo_speed),
            format!("SC,12,{}", p.servo_speed),
        ]
    }

    fn parse(&self, line: &str) -> Vec<DeviceResponse> {
        let line = line.trim();
        if line.is_empty() {
            return Vec::new();
        }
        if line.eq_ignore_ascii_case("OK") || line.eq_ignore_ascii_case("ok") {
            return vec![DeviceResponse::Ok];
        }
        if line.starts_with("EBB") || line.contains("Steamduino DrawCore") {
            return vec![DeviceResponse::Info(line.to_string())];
        }
        if line.starts_with("XM") || line.starts_with("SP") || line.starts_with("SC") {
            return vec![DeviceResponse::Raw(line.to_string())];
        }
        if line.to_ascii_uppercase().contains("ERR") {
            return vec![DeviceResponse::Error(line.to_string())];
        }
        vec![DeviceResponse::Raw(line.to_string())]
    }

    fn reset_bytes(&self) -> Option<Vec<u8>> {
        // 原 EBB 握手先写 0x18（对应硬复位/退出）；EBB 固件忽略该字符。
        None
    }

    fn stop_commands(&mut self) -> Vec<String> {
        // 原 e()：立即停步 + 清空命令缓冲
        vec!["EM,0,0".to_string()]
    }

    fn command_extra_wait(&self, line: &str) -> Duration {
        // EBB 在动作完成后才回 OK，需在基础超时上叠加动作时长：
        // XM/SM,<时长ms>,… 时长是首参；SP,<位置>,<时长ms> 时长是次参。
        let mut parts = line.split(',');
        let cmd = parts.next().unwrap_or("");
        let ms_param = match cmd {
            "XM" | "SM" => parts.next(),
            "SP" => parts.nth(1),
            _ => None,
        };
        if let Some(ms) = ms_param.and_then(|v| v.trim().parse::<u64>().ok()) {
            return Duration::from_millis(ms);
        }
        Duration::ZERO
    }
}

impl EbbDialect {
    /// 以 mm 坐标按给定进给速度（mm/min）移动到 `to`；零位移不发命令。
    fn move_to(&mut self, to: Point, speed_mm_min: f64) -> Vec<String> {
        let mm_to_steps = f64::from(self.config.profile.mm_to_steps);
        let cur_x = self.pos_steps.0 / mm_to_steps;
        let cur_y = self.pos_steps.1 / mm_to_steps;
        let dx = to.x - cur_x;
        let dy = to.y - cur_y;
        if dx == 0.0 && dy == 0.0 {
            return Vec::new();
        }
        let cmd = self.move_command(dx, dy, speed_mm_min, false);
        self.pos_steps.0 += dx * mm_to_steps;
        self.pos_steps.1 += dy * mm_to_steps;
        cmd.into_iter().collect()
    }
}

// =====================================================================================
// 程序发射
// =====================================================================================

/// 把动作序列翻译为程序文本（含起止脚本），行间以方言行结束符连接，末尾带一个结束符。
///
/// 去重规则：
/// - 连续的同类抬笔/落笔只发一次；
/// - `PenDown` 后紧跟落笔延时是否输出由方言（Grbl/Marlin）在 `pen()` 内不处理，
///   这里由 `Action` 序列自身保证 `PenDown` 只出现一次。
pub fn emit_program(toolpath: &crate::plan::Toolpath, dialect: &mut dyn Dialect) -> String {
    let ending = dialect.line_ending();
    let mut lines: Vec<String> = Vec::new();
    lines.extend(dialect.begin());

    let mut pen_is_down = false;
    for action in &toolpath.actions {
        use crate::plan::Action;
        match action {
            Action::PenUp => {
                // 起始已抬笔：省略重复抬笔
                if pen_is_down {
                    lines.extend(dialect.pen(false));
                    pen_is_down = false;
                }
            }
            Action::PenDown => {
                if !pen_is_down {
                    lines.extend(dialect.pen(true));
                    pen_is_down = true;
                }
            }
            Action::Rapid { to } => lines.extend(dialect.rapid(*to)),
            Action::Linear { to, feed } => lines.extend(dialect.linear(*to, *feed)),
        }
    }
    lines.extend(dialect.end());
    let mut text = String::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        text.push_str(&line);
        text.push_str(ending);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{plan, PlanOptions};
    use wm_core::{Artwork, Firmware, Page, Size, Stroke};

    fn sample_artwork() -> Artwork {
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

    fn options() -> PlanOptions {
        PlanOptions {
            feed_rate: 1000,
            jog_speed: 2000,
            ..PlanOptions::default()
        }
    }

    #[test]
    fn grbl_program_matches_reference_strings() {
        let mut d = GrblDialect::new(DialectConfig::new(profile(Firmware::Grbl)));
        let tp = plan(&sample_artwork(), &options());
        let text = emit_program(&tp, &mut d);
        let expected = "G21\r\nG90\r\nF1000\r\nM5\r\nG0 X10.000Y20.000F2000\r\nM3S1000\r\nG1 X30.000Y40.000F1000\r\nM5\r\nG4 P0.2\r\nG90G0 X0Y0\r\n";
        assert_eq!(text, expected);
    }

    #[test]
    fn grbl_stepper_and_servo_bachin() {
        let mut p = profile(Firmware::Grbl);
        p.pen_mode = PenMode::Stepper;
        p.pen_up_mm = 0.0;
        p.pen_down_mm = 2.0;
        p.z_speed = 3000;
        let mut d = GrblDialect::new(DialectConfig::new(p));
        assert_eq!(d.pen(true), vec!["G1G90 Z2F3000".to_string()]);
        assert_eq!(d.pen(false), vec!["G1G90 Z0F3000".to_string()]);

        let mut p2 = profile(Firmware::Grbl);
        p2.pen_mode = PenMode::ServoBachin;
        p2.pen_up_pos = 50;
        p2.pen_down_pos = 0;
        let mut d2 = GrblDialect::new(DialectConfig::new(p2));
        assert_eq!(d2.pen(false), vec!["M3S50".to_string()]);
        assert_eq!(d2.pen(true), vec!["M3S0".to_string()]);
    }

    #[test]
    fn grbl_jog_and_settings_depend_on_version() {
        let mut d = GrblDialect::new(DialectConfig::new(profile(Firmware::Grbl)));
        d.version = Some("1.1".into());
        assert_eq!(
            d.jog(Point::new(1.0, 2.0), 500),
            vec!["$J=G21G91X1Y2Z0F500".to_string()]
        );
        assert_eq!(
            d.apply_settings(),
            vec![
                "$30=12000".to_string(),
                "$31=18000".to_string(),
                "$6=1".to_string()
            ]
        );
        d.version = Some("0.9".into());
        assert_eq!(
            d.jog(Point::new(1.0, 2.0), 500),
            vec!["G21G91X1Y2Z0F500".to_string(), "G90".to_string()]
        );
        assert!(d.apply_settings().is_empty());
    }

    #[test]
    fn grbl_version_with_letter_suffix_is_classified_correctly() {
        let mut d = GrblDialect::new(DialectConfig::new(profile(Firmware::Grbl)));
        // 真实横幅带字母后缀：0.9j 必须按老固件处理，1.1h 按新固件
        d.version = Some("0.9j".into());
        assert!(!d.is_v11());
        assert!(d.apply_settings().is_empty());
        assert_eq!(
            d.jog(Point::new(1.0, 2.0), 500),
            vec!["G21G91X1Y2Z0F500".to_string(), "G90".to_string()]
        );
        d.version = Some("1.1h".into());
        assert!(d.is_v11());
        assert_eq!(
            d.jog(Point::new(1.0, 2.0), 500),
            vec!["$J=G21G91X1Y2Z0F500".to_string()]
        );
        // 无法解析的版本按新版兜底
        d.version = Some("unknown".into());
        assert!(d.is_v11());
    }

    #[test]
    fn ebb_extra_wait_covers_motion_duration() {
        let d = EbbDialect::new(DialectConfig::new(profile(Firmware::Ebb)));
        assert_eq!(
            d.command_extra_wait("XM,30000,1000,2000"),
            Duration::from_millis(30000)
        );
        assert_eq!(d.command_extra_wait("SP,0,200"), Duration::from_millis(200));
        assert_eq!(d.command_extra_wait("SC,4,12000"), Duration::ZERO);
        assert_eq!(d.command_extra_wait("V"), Duration::ZERO);
        // 非 EBB 方言不叠加等待
        let g = GrblDialect::new(DialectConfig::new(profile(Firmware::Grbl)));
        assert_eq!(g.command_extra_wait("G1 X10Y20F1000"), Duration::ZERO);
    }

    #[test]
    fn ebb_zero_feed_does_not_overflow_duration() {
        let mut p = profile(Firmware::Ebb);
        p.mm_to_steps = 100;
        let mut d = EbbDialect::new(DialectConfig::new(p));
        // feed=0 非法输入：duration 必须有限（钳制到 1 步/秒），不能是 i64::MAX
        let lines = d.linear(Point::new(1.0, 0.0), 0);
        assert_eq!(lines.len(), 1);
        let duration: i64 = lines[0].split(',').nth(1).unwrap().parse().unwrap();
        assert!(duration > 0 && duration <= 100_000, "duration={duration}");
    }

    #[test]
    fn grbl_parse_responses() {
        let d = GrblDialect::new(DialectConfig::new(profile(Firmware::Grbl)));
        assert_eq!(d.parse("ok"), vec![DeviceResponse::Ok]);
        assert_eq!(
            d.parse("error:20"),
            vec![DeviceResponse::Error("error20".into())]
        );
        assert_eq!(
            d.parse("$30=12000 (max spindle speed)"),
            vec![DeviceResponse::Setting {
                key: "$30".into(),
                value: "12000".into()
            }]
        );
        assert_eq!(
            d.parse("<Idle|MPos:1.000,2.500,0.000|FS:0,0>"),
            vec![DeviceResponse::Status {
                state: "Idle".into(),
                position: Some(Point::new(1.0, 2.5))
            }]
        );
        assert!(matches!(
            d.parse("Grbl 1.1f ['$' for help]")[0],
            DeviceResponse::Info(_)
        ));
        assert_eq!(
            d.parse("Some junk"),
            vec![DeviceResponse::Raw("Some junk".into())]
        );
        assert_eq!(d.reset_bytes(), Some(vec![0x18]));
    }

    #[test]
    fn marlin_program_and_pens() {
        let mut d = MarlinDialect::new(DialectConfig::new(profile(Firmware::Marlin)), false);
        let text = emit_program(&plan(&sample_artwork(), &options()), &mut d);
        let expected = "G21\nG90\nG92X0Y0Z0\nG0 X10.000Y20.000F2000\nM280P0S18000\nG1 X30.000Y40.000F1000\nM280P0S12000\nG4 P200\nG0 X0Y0F2000\n";
        assert_eq!(text, expected);
        assert_eq!(d.line_ending(), "\n");
    }

    #[test]
    fn marlin_extruder_and_fan() {
        let mut p = profile(Firmware::Marlin);
        p.pen_mode = PenMode::Extruder;
        p.pen_up_mm = 0.0;
        p.pen_down_mm = 2.0;
        p.z_speed = 3000;
        let mut d = MarlinDialect::new(DialectConfig::new(p), false);
        assert_eq!(d.pen(true), vec!["G1G90 E2F3000".to_string()]);
        assert_eq!(d.pen(false), vec!["G1G90 E0F3000".to_string()]);

        let mut p2 = profile(Firmware::Marlin);
        p2.pen_mode = PenMode::Fan;
        let mut d2 = MarlinDialect::new(DialectConfig::new(p2), false);
        assert_eq!(d2.pen(false), vec!["M107".to_string()]);
        assert_eq!(d2.pen(true), vec!["M106 S255".to_string()]);
    }

    #[test]
    fn kat_program_uses_extruder_pen_and_end_sequence() {
        let mut p = profile(Firmware::Kat);
        let mut d = MarlinDialect::new(DialectConfig::new(p.clone()), true);
        let text = emit_program(&plan(&sample_artwork(), &options()), &mut d);
        assert!(text.starts_with("G0 X10.000Y20.000F2000\nG1G90 E6F4000\n"));
        assert!(text.ends_with("G1G90 E0.2F4000\nG4 P200\nG0 X290 F3000\nG0 Y420 F8000\n"));
        // parse：K_AT 与 paper ready
        assert_eq!(
            d.parse("K_AT v1.0"),
            vec![DeviceResponse::Info("K_AT v1.0".into())]
        );
        assert_eq!(
            d.parse("paper ready"),
            vec![DeviceResponse::Info("paper ready".into())]
        );
        p.name.clear();
    }

    #[test]
    fn marlin_parse_responses() {
        let d = MarlinDialect::new(DialectConfig::new(profile(Firmware::Marlin)), false);
        assert_eq!(d.parse("ok"), vec![DeviceResponse::Ok]);
        assert_eq!(d.parse("Resend: 12"), vec![DeviceResponse::Resend(12)]);
        assert_eq!(
            d.parse("Error:Printer halted"),
            vec![DeviceResponse::Error("Error:Printer halted".into())]
        );
        assert!(matches!(d.parse("echo:busy")[0], DeviceResponse::Info(_)));
        assert!(matches!(
            d.parse("FIRMWARE_NAME:Marlin 2.0")[0],
            DeviceResponse::Info(_)
        ));
    }

    #[test]
    fn ebb_program_and_motion_math() {
        let mut p = profile(Firmware::Ebb);
        p.mm_to_steps = 100;
        p.feed_rate = 600; // 600mm/min = 10mm/s = 1000 步/秒
        p.jog_speed = 1200;
        let mut d = EbbDialect::new(DialectConfig::new(p));
        // 抬笔（已抬起也发命令，EBB 无状态去重需求）
        assert_eq!(d.pen(true), vec!["SP,0,200".to_string()]);
        // 走线 1mm → 100 步，1000 步/秒 → 100ms
        let lines = d.linear(Point::new(1.0, 0.0), 600);
        assert_eq!(lines, vec!["XM,100,100,0".to_string()]);
        assert_eq!(d.sent_steps(), (100, 0));
        // 小数步：0.004mm = 0.4 步，累积到 1 步
        let mut d2 = EbbDialect::new(DialectConfig::new(profile(Firmware::Ebb)));
        d2.pen(false);
        let first = d2.linear(Point::new(0.004, 0.0), 600);
        assert_eq!(first, vec!["XM,1,0,0".to_string()]);
        let _ = d2.linear(Point::new(0.008, 0.0), 600);
        let third = d2.linear(Point::new(0.012, 0.0), 600);
        assert!(third[0].starts_with("XM,"), "third={:?}", third);
        // 解析
        assert_eq!(d.parse("OK"), vec![DeviceResponse::Ok]);
        assert!(matches!(
            d.parse("EBB Version 3.0.2")[0],
            DeviceResponse::Info(_)
        ));
    }

    #[test]
    fn ebb_end_returns_to_origin() {
        let mut p = profile(Firmware::Ebb);
        p.mm_to_steps = 100;
        p.feed_rate = 600;
        p.jog_speed = 1200;
        let mut d = EbbDialect::new(DialectConfig::new(p));
        let _ = d.begin();
        let _ = d.pen(true);
        let _ = d.linear(Point::new(2.0, 0.0), 600); // +200 步
        let lines = d.end();
        // 第一行抬笔，第二行反向回退 200 步
        assert_eq!(lines[0], "SP,1,200");
        assert_eq!(lines[1], "XM,100,-200,0");
    }

    #[test]
    fn dialect_factory_selects_firmware() {
        for (fw, name) in [
            (Firmware::Grbl, "grbl"),
            (Firmware::Marlin, "marlin"),
            (Firmware::Kat, "kat"),
            (Firmware::Ebb, "ebb"),
        ] {
            let d = dialect_for(DialectConfig::new(profile(fw)));
            assert_eq!(d.firmware().as_str(), name);
        }
    }

    #[test]
    fn update_config_preserves_runtime_state() {
        // EBB：换档案不能丢失步进位置/笔态，否则后续相对移动与回退会错位
        let mut p = profile(Firmware::Ebb);
        p.mm_to_steps = 100;
        let mut ebb = EbbDialect::new(DialectConfig::new(p.clone()));
        let _ = ebb.begin();
        let _ = ebb.pen(false);
        let _ = ebb.linear(Point::new(2.0, 0.0), 600);
        let state = (ebb.pos_steps, ebb.residual, ebb.sent_steps, ebb.pen_down);
        let mut p2 = p;
        p2.servo_speed = 1234;
        ebb.update_config(DialectConfig::new(p2));
        assert_eq!(
            (ebb.pos_steps, ebb.residual, ebb.sent_steps, ebb.pen_down),
            state
        );
        assert_eq!(ebb.config.profile.servo_speed, 1234);

        // Grbl：换档案保留握手阶段解析出的版本（决定点动/设置语法）
        let mut grbl = GrblDialect::new(DialectConfig::new(profile(Firmware::Grbl)));
        grbl.set_version("0.9j");
        let mut gp = profile(Firmware::Grbl);
        gp.laser_power = 333;
        grbl.update_config(DialectConfig::new(gp));
        assert_eq!(grbl.version().as_deref(), Some("0.9j"));
        assert!(!grbl.is_v11());
        assert_eq!(grbl.config.profile.laser_power, 333);
    }

    #[test]
    fn scripts_split_on_semicolon_and_newlines() {
        let lines = split_script("G28; G1 X0\n# c\nM84");
        assert_eq!(lines, vec!["G28", "G1 X0", "M84"]);
    }
}
