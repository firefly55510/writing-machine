//! 默认配置：内置默认值 ← `default.properties` 覆盖。
//!
//! 兼容原 `model.DefaultConfig` 读取的 33 个 key（见 `kuixian-engraving/runtime/default.properties`）：
//! `machine`、`auto_connect`、`feed_rate`、`tool_on_delay`、`tool_off_delay`、`jog_speed`、
//! `pen_up_pos`、`pen_down_pos`、`autoSleep`、`single_step_command`、`auto_set_zero`、
//! `custom_start_gcode`、`custom_end_gcode`、`mm_to_steps`、`max_pen_speed`、`max_pen_value`、
//! `servo_speed`、`grbl_type`、`zOn`、`zOff`、`zSpeed`、`marlin_type`、`marlin_pen_down_mm`、
//! `marlin_pen_up_mm`、`marlin_pen_up`、`marlin_pen_down`、`marlin_z_speed`、`offset_x`、`offset_y`、
//! `axe_rev_xy`、`axe_reverse_x`、`axe_reverse_y`、`axe_pos`、`laser_power`、`fan_speed`，
//! 以及本框架新增的 `baud`、`fixed_machine_type`。

use std::collections::BTreeMap;
use std::path::Path;

use wm_core::{AppSettings, Firmware, MachineProfile, Origin, PenMode};

/// 解析后的 `default.properties`（保持字符串键值，按类型取用）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Defaults {
    values: BTreeMap<String, String>,
}

impl Defaults {
    /// 内置默认值（与 `runtime/default.properties` 的出厂值一致）。
    pub fn builtin() -> Self {
        let pairs = [
            ("machine", "kvenjoy"),
            ("auto_connect", "true"),
            ("feed_rate", "1500"),
            ("tool_on_delay", "0.2"),
            ("tool_off_delay", "0.2"),
            ("jog_speed", "2500"),
            ("pen_up_pos", "12000"),
            ("pen_down_pos", "18000"),
            ("autoSleep", "false"),
            ("single_step_command", "false"),
            ("auto_set_zero", "true"),
            ("custom_start_gcode", ""),
            ("custom_end_gcode", ""),
            ("mm_to_steps", "100"),
            ("max_pen_speed", "32767"),
            ("max_pen_value", "30000"),
            ("servo_speed", "750"),
            ("grbl_type", "Servo"),
            ("zOn", "2"),
            ("zOff", "0"),
            ("zSpeed", "3000"),
            ("marlin_type", "Servo"),
            ("marlin_pen_down_mm", "2"),
            ("marlin_pen_up_mm", "0"),
            ("marlin_pen_up", "50"),
            ("marlin_pen_down", "0"),
            ("marlin_z_speed", "3000"),
            ("offset_x", "0"),
            ("offset_y", "0"),
            ("axe_rev_xy", "false"),
            ("axe_reverse_x", "false"),
            ("axe_reverse_y", "false"),
            ("axe_pos", "0"),
            ("laser_power", "1000"),
            ("fan_speed", "128"),
            ("baud", "115200"),
        ];
        let mut values = BTreeMap::new();
        for (k, v) in pairs {
            values.insert(k.to_string(), v.to_string());
        }
        Self { values }
    }

    /// 解析 Java `.properties` 文本（`key=value`、`#`/`!` 注释、行尾续行 `\`）。
    pub fn parse(text: &str) -> Self {
        let mut values: BTreeMap<String, String> = BTreeMap::new();
        let mut logical = String::new();
        for raw in text.lines() {
            let line = raw.trim_end_matches('\r');
            let trimmed = line.trim_start();
            if logical.is_empty()
                && (trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!'))
            {
                continue;
            }
            if let Some(stripped) = line.strip_suffix('\\') {
                logical.push_str(stripped);
                continue;
            }
            logical.push_str(line);
            let entry = std::mem::take(&mut logical);
            if let Some((k, v)) = split_entry(&entry) {
                values.insert(k, v);
            }
        }
        if !logical.is_empty() {
            if let Some((k, v)) = split_entry(&logical) {
                values.insert(k, v);
            }
        }
        let mut out = Self::builtin();
        out.values.extend(values);
        out
    }

    /// 从文件读取；文件不存在时返回内置默认值。
    pub fn load(path: &Path) -> std::io::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Self::parse(&text)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::builtin()),
            Err(err) => Err(err),
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    pub fn get_str(&self, key: &str, default: &str) -> String {
        self.values
            .get(key)
            .cloned()
            .unwrap_or_else(|| default.to_string())
    }

    pub fn get_i32(&self, key: &str, default: i32) -> i32 {
        self.values
            .get(key)
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(default)
    }

    pub fn get_f64(&self, key: &str, default: f64) -> f64 {
        self.values
            .get(key)
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(default)
    }

    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        self.values
            .get(key)
            .map(|v| v.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(default)
    }

    /// 导出全部键值（供 `wm selfcheck` / 调试显示）。
    pub fn entries(&self) -> &BTreeMap<String, String> {
        &self.values
    }

    /// 合并进用户设置（`AppSettings`）。
    pub fn apply_to_settings(&self, settings: &mut AppSettings) {
        settings.feed_rate = self.get_i32("feed_rate", settings.feed_rate as i32).max(0) as u32;
        settings.jog_speed = self.get_i32("jog_speed", settings.jog_speed as i32).max(0) as u32;
        settings.tool_on_delay = self
            .get_f64("tool_on_delay", settings.tool_on_delay)
            .max(0.0);
        settings.tool_off_delay = self
            .get_f64("tool_off_delay", settings.tool_off_delay)
            .max(0.0);
        settings.auto_connect = self.get_bool("auto_connect", settings.auto_connect);
        settings.single_step = self.get_bool("single_step_command", settings.single_step);
        settings.auto_set_zero = self.get_bool("auto_set_zero", settings.auto_set_zero);
        settings.offset_x = self.get_f64("offset_x", settings.offset_x);
        settings.offset_y = self.get_f64("offset_y", settings.offset_y);
        settings.start_gcode = self.get_str("custom_start_gcode", &settings.start_gcode);
        settings.end_gcode = self.get_str("custom_end_gcode", &settings.end_gcode);
    }

    /// 合并进机器档案（`MachineProfile`）。`machine` 决定默认固件（原 `fixed_machine_type` 优先）。
    pub fn apply_to_profile(&self, profile: &mut MachineProfile) {
        let firmware = self
            .get("fixed_machine_type")
            .and_then(Firmware::parse)
            .or_else(|| Firmware::parse(&self.get_str("machine", "kvenjoy")))
            .unwrap_or(profile.firmware);
        profile.firmware = firmware;
        profile.feed_rate = self.get_i32("feed_rate", profile.feed_rate as i32).max(0) as u32;
        profile.jog_speed = self.get_i32("jog_speed", profile.jog_speed as i32).max(0) as u32;
        profile.tool_on_delay = self
            .get_f64("tool_on_delay", profile.tool_on_delay)
            .max(0.0);
        profile.tool_off_delay = self
            .get_f64("tool_off_delay", profile.tool_off_delay)
            .max(0.0);
        profile.baud = self.get_i32("baud", profile.baud as i32).max(0) as u32;
        profile.mm_to_steps = self.get_i32("mm_to_steps", profile.mm_to_steps).max(1);
        profile.servo_speed = self.get_i32("servo_speed", profile.servo_speed).max(1);
        profile.max_pen_value = self.get_i32("max_pen_value", profile.max_pen_value).max(1);
        profile.max_pen_speed = self.get_i32("max_pen_speed", profile.max_pen_speed).max(1);
        profile.laser_power = self.get_i32("laser_power", profile.laser_power);
        profile.fan_speed = self.get_i32("fan_speed", profile.fan_speed);

        match firmware {
            Firmware::Grbl => {
                profile.pen_mode = parse_pen_mode(&self.get_str("grbl_type", "Servo"));
                profile.pen_up_pos = self.get_i32("pen_up_pos", profile.pen_up_pos);
                profile.pen_down_pos = self.get_i32("pen_down_pos", profile.pen_down_pos);
                profile.z_speed = self.get_i32("zSpeed", profile.z_speed);
                profile.pen_up_mm = self.get_f64("zOff", profile.pen_up_mm);
                profile.pen_down_mm = self.get_f64("zOn", profile.pen_down_mm);
            }
            Firmware::Marlin | Firmware::Kat => {
                profile.pen_mode = parse_pen_mode(&self.get_str("marlin_type", "Servo"));
                profile.pen_up_pos = self.get_i32("marlin_pen_up", profile.pen_up_pos);
                profile.pen_down_pos = self.get_i32("marlin_pen_down", profile.pen_down_pos);
                profile.pen_up_mm = self.get_f64("marlin_pen_up_mm", profile.pen_up_mm);
                profile.pen_down_mm = self.get_f64("marlin_pen_down_mm", profile.pen_down_mm);
                profile.z_speed = self.get_i32("marlin_z_speed", profile.z_speed);
            }
            Firmware::Ebb => {
                profile.pen_up_pos = self.get_i32("pen_up_pos", profile.pen_up_pos);
                profile.pen_down_pos = self.get_i32("pen_down_pos", profile.pen_down_pos);
            }
        }

        profile.transform.swap_xy = self.get_bool("axe_rev_xy", profile.transform.swap_xy);
        profile.transform.invert_x = self.get_bool("axe_reverse_x", profile.transform.invert_x);
        profile.transform.invert_y = self.get_bool("axe_reverse_y", profile.transform.invert_y);
        profile.transform.origin =
            Origin::from_code(self.get_i32("axe_pos", profile.transform.origin.code()));
    }
}

fn parse_pen_mode(text: &str) -> PenMode {
    match text
        .trim()
        .to_ascii_lowercase()
        .replace(['_', '-'], "")
        .as_str()
    {
        "servo" => PenMode::Servo,
        "servobachin" => PenMode::ServoBachin,
        "stepper" => PenMode::Stepper,
        "extruder" => PenMode::Extruder,
        "laser" => PenMode::Laser,
        "fan" => PenMode::Fan,
        _ => PenMode::Servo,
    }
}

fn split_entry(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
        return None;
    }
    let split_at = trimmed.find(['=', ':'])?;
    let key = trimmed[..split_at].trim().to_string();
    let value = trimmed[split_at + 1..].trim();
    let unescaped = value
        .replace("\\:", ":")
        .replace("\\=", "=")
        .replace("\\n", "\n")
        .replace("\\t", "\t");
    Some((key, unescaped))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_defaults_match_runtime_properties() {
        let d = Defaults::builtin();
        assert_eq!(d.get_i32("feed_rate", 0), 1500);
        assert_eq!(d.get_i32("pen_up_pos", 0), 12000);
        assert_eq!(d.get_i32("pen_down_pos", 0), 18000);
        assert_eq!(d.get_i32("max_pen_value", 0), 30000);
        assert_eq!(d.get_i32("laser_power", 0), 1000);
        assert!(d.get_bool("auto_set_zero", false));
        assert!(!d.get_bool("single_step_command", true));
    }

    #[test]
    fn parse_overrides_and_applies() {
        let d = Defaults::parse(
            "# comment\ngrbl_type=Stepper\nzOn=1.5\naxe_pos=3\naxe_rev_xy=true\nfeed_rate=2000\n",
        );
        let mut profile = MachineProfile::default();
        d.apply_to_profile(&mut profile);
        assert_eq!(profile.firmware, Firmware::Grbl);
        assert_eq!(profile.pen_mode, PenMode::Stepper);
        assert_eq!(profile.pen_down_mm, 1.5);
        assert_eq!(profile.transform.origin, Origin::BottomRight);
        assert!(profile.transform.swap_xy);
        assert_eq!(profile.feed_rate, 2000);
        // 未覆盖的键保持内置默认
        assert_eq!(profile.pen_up_pos, 12000);
    }

    #[test]
    fn marlin_and_ebb_profiles() {
        let d = Defaults::parse("machine=marlin\nmarlin_type=Extruder\nmarlin_pen_down_mm=3\n");
        let mut profile = MachineProfile::for_firmware(Firmware::Marlin);
        d.apply_to_profile(&mut profile);
        assert_eq!(profile.firmware, Firmware::Marlin);
        assert_eq!(profile.pen_mode, PenMode::Extruder);
        assert_eq!(profile.pen_down_mm, 3.0);

        let d2 = Defaults::parse("machine=ebb\n");
        let mut p2 = MachineProfile::for_firmware(Firmware::Ebb);
        d2.apply_to_profile(&mut p2);
        assert_eq!(p2.firmware, Firmware::Ebb);
        assert_eq!(p2.pen_up_pos, 12000);
    }

    #[test]
    fn load_runtime_properties_if_present() {
        // 优先 WM_TEST_RUNTIME_DIR，其次仓库同级的原版运行时目录
        let path = std::env::var("WM_TEST_RUNTIME_DIR")
            .ok()
            .map(|d| Path::new(&d).join("default.properties"))
            .filter(|p| p.is_file())
            .unwrap_or_else(|| {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../../kuixian-engraving/runtime/default.properties")
            });
        if !path.exists() {
            eprintln!(
                "跳过运行时配置测试：未找到 default.properties（可用 WM_TEST_RUNTIME_DIR 指定）"
            );
            return;
        }
        let d = Defaults::load(&path).unwrap();
        let mut profile = MachineProfile::default();
        d.apply_to_profile(&mut profile);
        assert_eq!(profile.firmware, Firmware::Grbl);
        assert_eq!(profile.feed_rate, 1500);
        assert!(profile.transform.origin == Origin::TopLeft);
    }
}
