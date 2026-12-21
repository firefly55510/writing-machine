//! 下发前作业安全预检：坐标有效性、工作区域越界、速度/功率上限、固件-笔控兼容性，
//! 并给出笔画数、绘制/空移距离与预计耗时统计。
//!
//! 预检只依赖 [`Toolpath`] 与机器档案/设置，不依赖界面或设备，导出、CLI、GUI 共用。

use wm_core::{
    AppSettings, CoordTransform, Firmware, MachineLimits, MachineProfile, PenMode, Point,
};

use crate::{Action, Toolpath};

/// 预检问题代码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssueCode {
    /// 坐标包含 NaN / Inf。
    NonFiniteCoordinate,
    /// 坐标超出工作区域。
    OutOfBounds,
    /// 走线速度超过上限。
    FeedExceedsLimit,
    /// 点动/空移速度超过上限。
    JogExceedsLimit,
    /// 激光功率超过上限。
    LaserPowerExceedsLimit,
    /// 笔控方式与固件不兼容。
    FirmwarePenModeMismatch,
    /// 未配置工作区域尺寸（只告警）。
    LimitsUnset,
    /// 没有任何绘制动作（只告警）。
    EmptyJob,
    /// 抬落笔延时不合理（只告警）。
    PenDelaysExcessive,
}

/// 一条预检问题。
#[derive(Debug, Clone, PartialEq)]
pub struct ValidationIssue {
    pub code: IssueCode,
    /// `true` 表示必须拦截下发。
    pub blocking: bool,
    pub message: String,
}

/// 作业统计。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct JobStats {
    /// 笔画数（`PenDown` 次数）。
    pub strokes: usize,
    /// 绘制距离（mm）。
    pub draw_mm: f64,
    /// 空移距离（mm）。
    pub travel_mm: f64,
    /// 预计耗时（秒，含抬落笔延时）。
    pub estimated_secs: f64,
}

/// 一次作业预检的结果。
#[derive(Debug, Clone, PartialEq)]
pub struct JobValidation {
    pub within_bounds: bool,
    pub has_invalid_coordinates: bool,
    pub exceeds_speed_limit: bool,
    pub firmware_pen_mismatch: bool,
    pub issues: Vec<ValidationIssue>,
    pub stats: JobStats,
}

impl JobValidation {
    /// 是否存在阻止下发的错误。
    pub fn is_blocking(&self) -> bool {
        self.issues.iter().any(|issue| issue.blocking)
    }

    /// 仅告警、不阻止下发的问题。
    pub fn warnings(&self) -> impl Iterator<Item = &ValidationIssue> {
        self.issues.iter().filter(|issue| !issue.blocking)
    }

    /// 阻止下发的错误。
    pub fn blocking(&self) -> impl Iterator<Item = &ValidationIssue> {
        self.issues.iter().filter(|issue| issue.blocking)
    }

    /// 把所有阻塞错误拼成一行（用于状态栏/错误提示）。
    pub fn blocking_summary(&self) -> String {
        self.blocking()
            .map(|issue| issue.message.as_str())
            .collect::<Vec<_>>()
            .join("；")
    }
}

fn secs_for(distance_mm: f64, speed_mm_per_min: u32) -> f64 {
    if speed_mm_per_min == 0 || !distance_mm.is_finite() {
        return 0.0;
    }
    distance_mm / f64::from(speed_mm_per_min) * 60.0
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

/// 判断笔控方式与固件是否兼容；不兼容时返回中文原因。
fn pen_mode_mismatch(firmware: Firmware, pen_mode: PenMode) -> Option<String> {
    let reason = match (firmware, pen_mode) {
        (Firmware::Ebb, PenMode::Servo | PenMode::ServoBachin) => None,
        (Firmware::Ebb, _) => Some("EBB 只支持舵机笔控（SP 指令）"),
        (_, PenMode::Laser) if firmware != Firmware::Grbl => Some("激光模式仅适用于 Grbl"),
        (_, PenMode::Extruder) if !matches!(firmware, Firmware::Marlin | Firmware::Kat) => {
            Some("挤出笔控仅适用于 Marlin / KAT")
        }
        (_, PenMode::Fan) if firmware != Firmware::Marlin => Some("风扇笔控仅适用于 Marlin"),
        _ => None,
    }?;
    Some(format!(
        "笔控方式「{}」与固件 {} 不兼容：{reason}",
        pen_mode_label(pen_mode),
        firmware.as_str()
    ))
}

fn in_axis(value: f64, max: f64, inverted: bool) -> bool {
    if inverted {
        value <= 0.0 && value >= -max
    } else {
        value >= 0.0 && value <= max
    }
}

/// 依据坐标变换的轴反转方向判断点是否落在工作区域内。
///
/// `invert_x/invert_y` 会把该轴坐标取负（见 `CoordTransform::apply_axes`），
/// 因此反转轴的有效范围是 `[-max, 0]` 而非 `[0, max]`。
fn in_area(p: Point, limits: &MachineLimits, transform: &CoordTransform) -> bool {
    in_axis(p.x, limits.width, transform.invert_x)
        && in_axis(p.y, limits.height, transform.invert_y)
}

/// 对动作序列做安全预检并统计耗时/距离。
pub fn validate_job(
    toolpath: &Toolpath,
    profile: &MachineProfile,
    settings: &AppSettings,
) -> JobValidation {
    let limits = profile.limits;
    let area_configured = limits.has_area();

    let mut issues = Vec::new();
    let mut stats = JobStats::default();
    let mut within_bounds = true;
    let mut has_invalid_coordinates = false;
    let mut exceeds_speed_limit = false;
    let mut firmware_pen_mismatch = false;

    if !area_configured {
        issues.push(ValidationIssue {
            code: IssueCode::LimitsUnset,
            blocking: false,
            message: "未配置工作区域尺寸（宽/高），无法检查越界；请在机器设置中填写".into(),
        });
    }

    let mut pos: Option<Point> = None;
    let mut non_finite = 0usize;
    let mut out_of_bounds = 0usize;
    let mut first_oob: Option<Point> = None;
    let mut max_feed_seen: Option<u32> = None;

    for action in &toolpath.actions {
        match action {
            Action::PenUp => {
                stats.estimated_secs += profile.tool_off_delay.max(0.0);
            }
            Action::PenDown => {
                stats.strokes += 1;
                stats.estimated_secs += profile.tool_on_delay.max(0.0);
            }
            Action::Rapid { to } => {
                if !(to.x.is_finite() && to.y.is_finite()) {
                    non_finite += 1;
                    has_invalid_coordinates = true;
                    pos = None;
                    continue;
                }
                if let Some(prev) = pos {
                    let d = prev.distance(*to);
                    stats.travel_mm += d;
                    stats.estimated_secs += secs_for(d, profile.jog_speed);
                }
                if area_configured && !in_area(*to, &limits, &profile.transform) {
                    out_of_bounds += 1;
                    within_bounds = false;
                    first_oob.get_or_insert(*to);
                }
                pos = Some(*to);
            }
            Action::Linear { to, feed } => {
                if !(to.x.is_finite() && to.y.is_finite()) {
                    non_finite += 1;
                    has_invalid_coordinates = true;
                    pos = None;
                    continue;
                }
                if let Some(prev) = pos {
                    let d = prev.distance(*to);
                    stats.draw_mm += d;
                    stats.estimated_secs += secs_for(d, *feed);
                }
                if area_configured && !in_area(*to, &limits, &profile.transform) {
                    out_of_bounds += 1;
                    within_bounds = false;
                    first_oob.get_or_insert(*to);
                }
                if limits.max_feed_rate > 0 && *feed > limits.max_feed_rate {
                    exceeds_speed_limit = true;
                    max_feed_seen = Some(max_feed_seen.map_or(*feed, |f| f.max(*feed)));
                }
                pos = Some(*to);
            }
        }
    }

    if non_finite > 0 {
        issues.push(ValidationIssue {
            code: IssueCode::NonFiniteCoordinate,
            blocking: true,
            message: format!("作业包含 {non_finite} 个非有限坐标（NaN/Inf），无法下发"),
        });
    }
    if let Some(p) = first_oob {
        issues.push(ValidationIssue {
            code: IssueCode::OutOfBounds,
            blocking: true,
            message: format!(
                "作业有 {out_of_bounds} 个坐标超出工作区域 {}×{} mm（首个越界点 X{:.2} Y{:.2}）",
                limits.width, limits.height, p.x, p.y
            ),
        });
    }
    if let Some(feed) = max_feed_seen {
        issues.push(ValidationIssue {
            code: IssueCode::FeedExceedsLimit,
            blocking: true,
            message: format!(
                "走线速度 F{feed} 超过上限 F{}（mm/min）",
                limits.max_feed_rate
            ),
        });
    }
    let jog_speed = settings.jog_speed.max(profile.jog_speed);
    if limits.max_jog_speed > 0 && jog_speed > limits.max_jog_speed {
        exceeds_speed_limit = true;
        issues.push(ValidationIssue {
            code: IssueCode::JogExceedsLimit,
            blocking: true,
            message: format!(
                "点动/空移速度 {jog_speed} 超过上限 {}（mm/min）",
                limits.max_jog_speed
            ),
        });
    }
    if profile.pen_mode == PenMode::Laser
        && limits.max_laser_power > 0
        && profile.laser_power > limits.max_laser_power
    {
        issues.push(ValidationIssue {
            code: IssueCode::LaserPowerExceedsLimit,
            blocking: true,
            message: format!(
                "激光功率 S{} 超过上限 S{}",
                profile.laser_power, limits.max_laser_power
            ),
        });
    }
    if let Some(message) = pen_mode_mismatch(profile.firmware, profile.pen_mode) {
        firmware_pen_mismatch = true;
        issues.push(ValidationIssue {
            code: IssueCode::FirmwarePenModeMismatch,
            blocking: true,
            message,
        });
    }
    if toolpath.actions.is_empty() {
        issues.push(ValidationIssue {
            code: IssueCode::EmptyJob,
            blocking: false,
            message: "作业为空（没有任何绘制动作）".into(),
        });
    }
    let delays_bad = |v: f64| !v.is_finite() || v < 0.0 || v > 10.0;
    if delays_bad(settings.tool_on_delay)
        || delays_bad(settings.tool_off_delay)
        || delays_bad(profile.tool_on_delay)
        || delays_bad(profile.tool_off_delay)
    {
        issues.push(ValidationIssue {
            code: IssueCode::PenDelaysExcessive,
            blocking: false,
            message: format!(
                "抬落笔延时异常（设置 落笔 {}s / 抬笔 {}s；档案 落笔 {}s / 抬笔 {}s），建议在 0–10 秒之间",
                settings.tool_on_delay,
                settings.tool_off_delay,
                profile.tool_on_delay,
                profile.tool_off_delay
            ),
        });
    }

    JobValidation {
        within_bounds,
        has_invalid_coordinates,
        exceeds_speed_limit,
        firmware_pen_mismatch,
        issues,
        stats,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile_with_limits() -> MachineProfile {
        let mut p = MachineProfile::for_firmware(Firmware::Grbl);
        p.limits = MachineLimits {
            width: 100.0,
            height: 100.0,
            max_feed_rate: 3000,
            max_jog_speed: 5000,
            max_laser_power: 1000,
        };
        p
    }

    fn rectangle_job() -> Toolpath {
        Toolpath {
            actions: vec![
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(10.0, 10.0),
                },
                Action::PenDown,
                Action::Linear {
                    to: Point::new(20.0, 10.0),
                    feed: 1500,
                },
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(10.0, 20.0),
                },
                Action::PenDown,
                Action::Linear {
                    to: Point::new(20.0, 20.0),
                    feed: 1500,
                },
            ],
        }
    }

    #[test]
    fn valid_job_passes_with_limits_configured() {
        let profile = profile_with_limits();
        let settings = AppSettings::default();
        let v = validate_job(&rectangle_job(), &profile, &settings);
        assert!(!v.is_blocking(), "issues={:?}", v.issues);
        assert!(v.within_bounds);
        assert!(!v.has_invalid_coordinates);
        assert!(!v.exceeds_speed_limit);
        assert!(!v.firmware_pen_mismatch);
        assert!(v.warnings().next().is_none(), "issues={:?}", v.issues);
        assert_eq!(v.stats.strokes, 2);
        assert!((v.stats.draw_mm - 20.0).abs() < 1e-9);
    }

    #[test]
    fn out_of_bounds_is_blocking() {
        let profile = profile_with_limits();
        let mut job = rectangle_job();
        job.actions.push(Action::Linear {
            to: Point::new(120.0, 50.0),
            feed: 1500,
        });
        let v = validate_job(&job, &profile, &AppSettings::default());
        assert!(v.is_blocking());
        assert!(!v.within_bounds);
        let issue = v
            .issues
            .iter()
            .find(|i| i.code == IssueCode::OutOfBounds)
            .expect("应有越界问题");
        assert!(issue.blocking);
        assert!(issue.message.contains("120.00"), "{}", issue.message);
    }

    #[test]
    fn boundary_coordinates_are_within_bounds() {
        let profile = profile_with_limits();
        let job = Toolpath {
            actions: vec![
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(0.0, 0.0),
                },
                Action::PenDown,
                Action::Linear {
                    to: Point::new(100.0, 100.0),
                    feed: 1500,
                },
            ],
        };
        let v = validate_job(&job, &profile, &AppSettings::default());
        assert!(v.within_bounds);
        assert!(!v.is_blocking(), "issues={:?}", v.issues);
    }

    #[test]
    fn non_finite_coordinate_is_blocking() {
        let profile = profile_with_limits();
        let job = Toolpath {
            actions: vec![
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(f64::NAN, 10.0),
                },
                Action::Linear {
                    to: Point::new(10.0, f64::INFINITY),
                    feed: 1500,
                },
            ],
        };
        let v = validate_job(&job, &profile, &AppSettings::default());
        assert!(v.is_blocking());
        assert!(v.has_invalid_coordinates);
        assert!(v
            .issues
            .iter()
            .any(|i| i.code == IssueCode::NonFiniteCoordinate && i.blocking));
    }

    #[test]
    fn feed_and_jog_speed_over_limit_are_blocking() {
        let profile = profile_with_limits();
        let settings = AppSettings {
            jog_speed: 6000,
            ..Default::default()
        };
        let job = Toolpath {
            actions: vec![
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(1.0, 1.0),
                },
                Action::PenDown,
                Action::Linear {
                    to: Point::new(2.0, 1.0),
                    feed: 4000,
                },
            ],
        };
        let v = validate_job(&job, &profile, &settings);
        assert!(v.is_blocking());
        assert!(v.exceeds_speed_limit);
        assert!(v
            .issues
            .iter()
            .any(|i| i.code == IssueCode::FeedExceedsLimit));
        assert!(v
            .issues
            .iter()
            .any(|i| i.code == IssueCode::JogExceedsLimit));
    }

    #[test]
    fn laser_power_over_limit_is_blocking() {
        let mut profile = profile_with_limits();
        profile.pen_mode = PenMode::Laser;
        profile.laser_power = 1500;
        let v = validate_job(&rectangle_job(), &profile, &AppSettings::default());
        assert!(v.is_blocking());
        assert!(v
            .issues
            .iter()
            .any(|i| i.code == IssueCode::LaserPowerExceedsLimit && i.blocking));
    }

    #[test]
    fn firmware_pen_mode_mismatch_is_blocking() {
        // EBB + 激光
        let mut ebb = profile_with_limits();
        ebb.firmware = Firmware::Ebb;
        ebb.pen_mode = PenMode::Laser;
        let v = validate_job(&rectangle_job(), &ebb, &AppSettings::default());
        assert!(v.is_blocking());
        assert!(v.firmware_pen_mismatch);
        assert!(v
            .issues
            .iter()
            .any(|i| i.code == IssueCode::FirmwarePenModeMismatch));

        // Grbl + 挤出
        let mut grbl = profile_with_limits();
        grbl.pen_mode = PenMode::Extruder;
        let v = validate_job(&rectangle_job(), &grbl, &AppSettings::default());
        assert!(v.firmware_pen_mismatch);

        // Marlin + 挤出 合法
        let mut marlin = profile_with_limits();
        marlin.firmware = Firmware::Marlin;
        marlin.pen_mode = PenMode::Extruder;
        let v = validate_job(&rectangle_job(), &marlin, &AppSettings::default());
        assert!(!v.firmware_pen_mismatch, "issues={:?}", v.issues);
    }

    #[test]
    fn unset_limits_warns_but_does_not_block() {
        let profile = MachineProfile::for_firmware(Firmware::Grbl);
        assert!(!profile.limits.has_area());
        let v = validate_job(&rectangle_job(), &profile, &AppSettings::default());
        assert!(!v.is_blocking(), "issues={:?}", v.issues);
        assert!(v
            .issues
            .iter()
            .any(|i| i.code == IssueCode::LimitsUnset && !i.blocking));
    }

    #[test]
    fn empty_job_warns_but_does_not_block() {
        let profile = profile_with_limits();
        let v = validate_job(&Toolpath::default(), &profile, &AppSettings::default());
        assert!(!v.is_blocking());
        assert!(v
            .issues
            .iter()
            .any(|i| i.code == IssueCode::EmptyJob && !i.blocking));
        assert_eq!(v.stats.strokes, 0);
    }

    #[test]
    fn inverted_axis_uses_negative_workspace_range() {
        let mut profile = profile_with_limits();
        profile.transform.invert_x = true;
        let job = Toolpath {
            actions: vec![
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(-10.0, 10.0),
                },
                Action::PenDown,
                Action::Linear {
                    to: Point::new(-90.0, 80.0),
                    feed: 1500,
                },
            ],
        };
        let v = validate_job(&job, &profile, &AppSettings::default());
        assert!(!v.is_blocking(), "issues={:?}", v.issues);
        assert!(v.within_bounds);

        let positive = Toolpath {
            actions: vec![
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(10.0, 10.0),
                },
            ],
        };
        let v = validate_job(&positive, &profile, &AppSettings::default());
        assert!(v.is_blocking(), "反转轴上的正坐标应视为越界");
        assert!(!v.within_bounds);
    }

    #[test]
    fn stats_use_driver_profile_speeds_and_delays() {
        let profile = profile_with_limits();
        // 实际驱动空移使用 profile.jog_speed、EBB/档案延时使用 profile 字段；
        // settings 中不同的值不应影响运动/延时估算。
        let settings = AppSettings {
            jog_speed: 9999,
            tool_on_delay: 5.0,
            tool_off_delay: 5.0,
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
                    feed: 1000,
                },
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(0.0, 0.0),
                },
            ],
        };
        let v = validate_job(&job, &profile, &settings);
        // 首个空移没有前一点不累计距离；第二次空移 (20,0)→(0,0) 共 20mm
        let travel_secs = 20.0 / f64::from(profile.jog_speed) * 60.0;
        let expected = travel_secs
            + 10.0 / 1000.0 * 60.0
            + profile.tool_on_delay
            + 2.0 * profile.tool_off_delay;
        assert!(
            (v.stats.estimated_secs - expected).abs() < 1e-9,
            "{} vs {}",
            v.stats.estimated_secs,
            expected
        );
    }

    #[test]
    fn excessive_pen_delays_warn() {
        let profile = profile_with_limits();
        let settings = AppSettings {
            tool_on_delay: 30.0,
            ..Default::default()
        };
        let v = validate_job(&rectangle_job(), &profile, &settings);
        assert!(!v.is_blocking());
        assert!(v
            .issues
            .iter()
            .any(|i| i.code == IssueCode::PenDelaysExcessive && !i.blocking));
    }

    #[test]
    fn stats_estimate_matches_formula() {
        let profile = profile_with_limits();
        let settings = AppSettings::default(); // feed 1500 / jog 2500 / 延时 0.2
        let job = Toolpath {
            actions: vec![
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(10.0, 0.0),
                },
                Action::PenDown,
                Action::Linear {
                    to: Point::new(20.0, 0.0),
                    feed: 1000,
                },
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(0.0, 10.0),
                },
                Action::PenDown,
                Action::Linear {
                    to: Point::new(0.0, 20.0),
                    feed: 1000,
                },
            ],
        };
        let v = validate_job(&job, &profile, &settings);
        assert_eq!(v.stats.strokes, 2);
        assert!((v.stats.draw_mm - 20.0).abs() < 1e-9);
        let travel = (500.0_f64).sqrt();
        assert!((v.stats.travel_mm - travel).abs() < 1e-9);
        // 绘制 20mm@1000 → 1.2s；空移 √500@2500 → 0.536656s；2 次落笔 + 2 次抬笔延时 → 0.8s
        let expected = 20.0 / 1000.0 * 60.0 + travel / 2500.0 * 60.0 + 0.8;
        assert!(
            (v.stats.estimated_secs - expected).abs() < 1e-9,
            "{} vs {}",
            v.stats.estimated_secs,
            expected
        );
    }
}
