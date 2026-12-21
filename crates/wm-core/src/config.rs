//! 应用设置与机器配置；字段名通过 serde 对齐原程序的 Gson/JSON 语义。

use serde::{Deserialize, Serialize};

use crate::artwork::Point;

/// 固件类型，对应原 `machine.MachineType`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Firmware {
    Ebb,
    #[default]
    Grbl,
    Marlin,
    Kat,
}

impl Firmware {
    /// 固件标识（与原 `MachineType` / `default.properties::fixed_machine_type` 一致，小写）。
    pub fn as_str(self) -> &'static str {
        match self {
            Firmware::Ebb => "ebb",
            Firmware::Grbl => "grbl",
            Firmware::Marlin => "marlin",
            Firmware::Kat => "kat",
        }
    }

    /// 从配置字符串解析（大小写不敏感）；未知值返回 `None`。
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "ebb" => Some(Firmware::Ebb),
            "grbl" => Some(Firmware::Grbl),
            "marlin" => Some(Firmware::Marlin),
            "kat" | "k_at" | "k-at" => Some(Firmware::Kat),
            _ => None,
        }
    }
}

/// 笔控方式：合并原 Grbl `Type` 与 Marlin `Type` 的并集。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PenMode {
    #[default]
    Servo,
    ServoBachin,
    Stepper,
    Extruder,
    Laser,
    Fan,
}

/// 页面原点所在的物理角，对应 `axe_pos` 的 0..=3。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Origin {
    /// `axe_pos` 编码：0 左上、1 右上、2 左下、3 右下。
    pub fn from_code(code: i32) -> Self {
        match code {
            1 => Origin::TopRight,
            2 => Origin::BottomLeft,
            3 => Origin::BottomRight,
            _ => Origin::TopLeft,
        }
    }

    pub fn code(self) -> i32 {
        match self {
            Origin::TopLeft => 0,
            Origin::TopRight => 1,
            Origin::BottomLeft => 2,
            Origin::BottomRight => 3,
        }
    }

    /// 页面原点相对页面左上角（渲染坐标系）的水平/垂直偏移方向。
    pub fn mirror(self) -> (bool, bool) {
        (
            matches!(self, Origin::TopRight | Origin::BottomRight),
            matches!(self, Origin::BottomLeft | Origin::BottomRight),
        )
    }
}

/// 坐标系变换，对应 `axe_rev_xy` / `axe_reverse_x` / `axe_reverse_y` / `axe_pos`。
///
/// 仅处理轴向交换与反转；原点角 / 页面镜像的平移由规划器结合页面尺寸完成。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CoordTransform {
    pub swap_xy: bool,
    pub invert_x: bool,
    pub invert_y: bool,
    pub origin: Origin,
}

impl Default for CoordTransform {
    fn default() -> Self {
        Self {
            swap_xy: false,
            invert_x: false,
            invert_y: false,
            origin: Origin::TopLeft,
        }
    }
}

impl CoordTransform {
    /// 只施加轴交换与轴反转；原点角相关的平移不在此处。
    pub fn apply_axes(&self, p: Point) -> Point {
        let (mut x, mut y) = if self.swap_xy { (p.y, p.x) } else { (p.x, p.y) };
        if self.invert_x {
            x = -x;
        }
        if self.invert_y {
            y = -y;
        }
        Point::new(x, y)
    }

    /// 结合页面尺寸施加完整变换：先在页面坐标系内按原点角做镜像，再做轴交换与轴反转。
    ///
    /// 页面坐标以左上角为原点、y 向下；机器原点位于其他角时，等价于
    /// `x' = W - x`（右侧）与 `y' = H - y`（下侧）的轴对称。
    pub fn apply_page(&self, p: Point, page: crate::artwork::Size) -> Point {
        let (flip_x, flip_y) = self.origin.mirror();
        let mirrored = Point::new(
            if flip_x { page.width - p.x } else { p.x },
            if flip_y { page.height - p.y } else { p.y },
        );
        self.apply_axes(mirrored)
    }
}

/// 机器物理限制：用于下发前的安全预检（越界、超速、超功率拦截）。
///
/// 数值为 `0` / `<= 0` 表示未配置对应限制，此时预检只告警不拦截。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MachineLimits {
    /// 工作区域宽度（mm）。
    pub width: f64,
    /// 工作区域高度（mm）。
    pub height: f64,
    /// 最大允许走线速度（mm/min）。
    pub max_feed_rate: u32,
    /// 最大允许点动/空移速度（mm/min）。
    pub max_jog_speed: u32,
    /// 最大允许激光功率（S 值）。
    pub max_laser_power: i32,
}

impl Default for MachineLimits {
    fn default() -> Self {
        Self {
            width: 0.0,
            height: 0.0,
            max_feed_rate: 0,
            max_jog_speed: 0,
            max_laser_power: 0,
        }
    }
}

impl MachineLimits {
    /// 是否已配置可用于越界检查的工作区域。
    pub fn has_area(&self) -> bool {
        self.width.is_finite() && self.height.is_finite() && self.width > 0.0 && self.height > 0.0
    }
}

/// 单台机器的配置（替代原 `MachineData` + 各固件 `*Settings` 的公共部分）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MachineProfile {
    pub name: String,
    pub firmware: Firmware,
    pub port: Option<String>,
    pub baud: u32,
    pub pen_mode: PenMode,
    /// 舵机角度或激光笔功率（抬笔/落笔）。
    pub pen_up_pos: i32,
    pub pen_down_pos: i32,
    /// 步进/挤出笔控的抬笔/落笔位置（mm 或挤出量）。
    pub pen_up_mm: f64,
    pub pen_down_mm: f64,
    pub servo_speed: i32,
    pub z_speed: i32,
    pub mm_to_steps: i32,
    /// 激光功率（Grbl 下作为 `M3S{laser_power}` 的 S 值）。
    pub laser_power: i32,
    /// EBB 舵机最大角度（`max_pen_value`，对应 EBB `SC` / 速度限幅）。
    pub max_pen_value: i32,
    /// EBB 最大速度（`max_pen_speed`，单位 步/秒）。
    pub max_pen_speed: i32,
    /// Marlin 风扇笔控风速（`M106 S{fan_speed}` / 抬笔 `M107`）。
    pub fan_speed: i32,
    /// Grbl 是否开启生态舵机模式（`$6`：`1` 普通、`0` 生态）；原 `ecoServo` 取反。
    pub eco_servo: bool,
    pub feed_rate: u32,
    pub jog_speed: u32,
    pub tool_on_delay: f64,
    pub tool_off_delay: f64,
    pub transform: CoordTransform,
    /// 安全预检用的机器物理限制（旧配置文件缺省时回落为全部未配置）。
    pub limits: MachineLimits,
}

impl Default for MachineProfile {
    fn default() -> Self {
        Self {
            name: "默认 Grbl 机器".to_string(),
            firmware: Firmware::Grbl,
            port: None,
            baud: 115_200,
            pen_mode: PenMode::Servo,
            pen_up_pos: 50,
            pen_down_pos: 0,
            pen_up_mm: 0.0,
            pen_down_mm: 2.0,
            servo_speed: 750,
            z_speed: 3000,
            mm_to_steps: 100,
            laser_power: 1000,
            max_pen_value: 30_000,
            max_pen_speed: 32_767,
            fan_speed: 255,
            eco_servo: true,
            feed_rate: 1500,
            jog_speed: 2500,
            tool_on_delay: 0.2,
            tool_off_delay: 0.2,
            transform: CoordTransform::default(),
            limits: MachineLimits::default(),
        }
    }
}

impl MachineProfile {
    /// 按固件给出与原 `default.properties` 一致的基础默认值。
    pub fn for_firmware(firmware: Firmware) -> Self {
        let mut profile = Self {
            firmware,
            ..Self::default()
        };
        match firmware {
            Firmware::Ebb => {
                profile.pen_up_pos = 12_000;
                profile.pen_down_pos = 18_000;
            }
            Firmware::Marlin | Firmware::Kat => {
                // 原 `marlin_type` 默认 Servo；舵机角度默认 50 / 0。
                profile.pen_mode = PenMode::Servo;
            }
            Firmware::Grbl => {}
        }
        profile
    }
}

/// 绘图质量档位（原 `DrawQuality`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DrawQuality {
    Low,
    Medium,
    #[default]
    High,
}

/// 文本对齐方式（原 `ContentAlign` / `LineAlign`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Align {
    Left,
    #[default]
    Center,
    Right,
    /// 两端分散对齐（原 `LineAlign.Disperse`）：剩余宽度均分到字间。
    Disperse,
}

/// 用户级应用设置（对应原 `model.Settings`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppSettings {
    pub dpi: u32,
    /// 绘图速度（mm/min，原 `feedRate`）。
    pub feed_rate: u32,
    /// 点动速度（mm/min，原 `jogSpeed`）。
    pub jog_speed: u32,
    /// 落笔后暂停（秒，原 `toolOnDelay`）。
    pub tool_on_delay: f64,
    /// 抬笔前暂停（秒，原 `toolOffDelay`）。
    pub tool_off_delay: f64,
    pub use_sys_dpi: bool,
    pub max_image_size: u32,
    pub near_dst: f64,
    pub offset_x: f64,
    pub offset_y: f64,
    pub rotate: f64,
    pub auto_connect: bool,
    pub single_step: bool,
    pub auto_set_zero: bool,
    pub alert_file_complete: bool,
    pub update_status: bool,
    pub draw_quality: DrawQuality,
    pub sheet_auto_align_scale: i32,
    /// 自定义起止代码（原 `AdvancedViewData`）。
    pub start_gcode: String,
    pub end_gcode: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            dpi: 96,
            feed_rate: 1500,
            jog_speed: 2500,
            tool_on_delay: 0.2,
            tool_off_delay: 0.2,
            use_sys_dpi: true,
            max_image_size: 4000,
            near_dst: 0.3,
            offset_x: 0.0,
            offset_y: 0.0,
            rotate: 0.0,
            auto_connect: true,
            single_step: false,
            auto_set_zero: false,
            alert_file_complete: true,
            update_status: false,
            draw_quality: DrawQuality::High,
            sheet_auto_align_scale: 60,
            start_gcode: String::new(),
            end_gcode: String::new(),
        }
    }
}

impl AppSettings {
    /// 毫米 → 像素（96 DPI 下 1mm ≈ 3.7795px）。
    pub fn mm_to_px(&self, mm: f64) -> f64 {
        mm / 25.4 * f64::from(self.dpi)
    }

    pub fn px_to_mm(&self, px: f64) -> f64 {
        px * 25.4 / f64::from(self.dpi)
    }
}
