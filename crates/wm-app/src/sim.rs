//! 作业模拟：把 [`Toolpath`] 展开为带时长的运动段，供画布回放与耗时统计。
//!
//! 时间模型与 `wm-gcode::validate_job` 完全一致：
//! - `PenUp` 计入 `profile.tool_off_delay`，`PenDown` 计入 `profile.tool_on_delay`；
//! - `Rapid` 按 `profile.jog_speed`（mm/min）计算空移时长；
//! - `Linear` 按其 `feed`（mm/min，缺省为规划时的走线速度）计算绘制时长。
//!
//! 抬落笔延时没有位移，折叠进紧随其后的运动段时长里（序列末尾的延时并入最后一段）；
//! 因此 `Simulation::total_secs` 恒等于 `stats.estimated_secs`。

use std::ops::Range;

use wm_core::{AppSettings, Artwork, MachineProfile, Point};
use wm_gcode::{page_action_ranges, validate_job, Action, JobStats, Toolpath};

/// 运动段类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimKind {
    Rapid,
    Draw,
}

/// 一段带时长的运动（`from == to` 表示原地等待抬落笔延时）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimSegment {
    pub kind: SimKind,
    pub from: Point,
    pub to: Point,
    pub duration_secs: f64,
    /// 所属页序号（0 起）；多页作业在画布上按当前页过滤显示。
    pub page: usize,
}

impl SimSegment {
    /// 段内按比例 `frac∈[0,1]` 插值的位置。
    pub fn point_at(&self, frac: f64) -> Point {
        let f = frac.clamp(0.0, 1.0);
        Point::new(
            self.from.x + (self.to.x - self.from.x) * f,
            self.from.y + (self.to.y - self.from.y) * f,
        )
    }
}

/// 一次作业的模拟时间线。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Simulation {
    pub segments: Vec<SimSegment>,
    /// 总时长（秒，含抬落笔延时），与 `stats.estimated_secs` 一致。
    pub total_secs: f64,
    pub stats: JobStats,
}

fn secs_for(distance_mm: f64, speed_mm_per_min: u32) -> f64 {
    if speed_mm_per_min == 0 || !distance_mm.is_finite() {
        return 0.0;
    }
    distance_mm / f64::from(speed_mm_per_min) * 60.0
}

impl Simulation {
    /// 由动作序列与机器档案/设置构建模拟（耗时统计与预检一致）。
    pub fn build(toolpath: &Toolpath, profile: &MachineProfile, settings: &AppSettings) -> Self {
        Self::build_impl(toolpath, None, profile, settings)
    }

    /// 按作品分页构建模拟：每个运动段记录所属页，便于多页作业在画布上按当前页显示。
    pub fn build_paged(
        toolpath: &Toolpath,
        artwork: &Artwork,
        profile: &MachineProfile,
        settings: &AppSettings,
    ) -> Self {
        let ranges = page_action_ranges(artwork);
        // 动作数与作品分页区间不一致（例如 toolpath 来自过期排版）时退回不分页，避免标错页
        let total = ranges.last().map(|r| r.end).unwrap_or(0);
        let ranges = (total == toolpath.actions.len()).then_some(ranges);
        Self::build_impl(toolpath, ranges.as_deref(), profile, settings)
    }

    fn build_impl(
        toolpath: &Toolpath,
        page_ranges: Option<&[Range<usize>]>,
        profile: &MachineProfile,
        settings: &AppSettings,
    ) -> Self {
        let stats = validate_job(toolpath, profile, settings).stats;
        let mut segments: Vec<SimSegment> = Vec::new();
        let mut pos: Option<Point> = None;
        let mut pending_delay = 0.0f64;
        let page_of = |idx: usize| -> usize {
            page_ranges
                .and_then(|ranges| ranges.iter().position(|r| r.contains(&idx)))
                .unwrap_or(0)
        };

        for (idx, action) in toolpath.actions.iter().enumerate() {
            let page = page_of(idx);
            match action {
                Action::PenUp => pending_delay += profile.tool_off_delay.max(0.0),
                Action::PenDown => pending_delay += profile.tool_on_delay.max(0.0),
                Action::Rapid { to } => {
                    if !(to.x.is_finite() && to.y.is_finite()) {
                        pos = None;
                        pending_delay = 0.0;
                        continue;
                    }
                    let from = pos.unwrap_or(*to);
                    let travel = if pos.is_some() {
                        from.distance(*to)
                    } else {
                        0.0
                    };
                    let duration = pending_delay + secs_for(travel, profile.jog_speed);
                    segments.push(SimSegment {
                        kind: SimKind::Rapid,
                        from,
                        to: *to,
                        duration_secs: duration,
                        page,
                    });
                    pending_delay = 0.0;
                    pos = Some(*to);
                }
                Action::Linear { to, feed } => {
                    if !(to.x.is_finite() && to.y.is_finite()) {
                        pos = None;
                        pending_delay = 0.0;
                        continue;
                    }
                    let from = pos.unwrap_or(*to);
                    let travel = if pos.is_some() {
                        from.distance(*to)
                    } else {
                        0.0
                    };
                    let duration = pending_delay + secs_for(travel, *feed);
                    segments.push(SimSegment {
                        kind: SimKind::Draw,
                        from,
                        to: *to,
                        duration_secs: duration,
                        page,
                    });
                    pending_delay = 0.0;
                    pos = Some(*to);
                }
            }
        }
        // 序列末尾的抬落笔延时没有后续运动可并入：并入最后一段；没有任何运动时只体现在 total_secs。
        if pending_delay > 0.0 {
            if let Some(last) = segments.last_mut() {
                last.duration_secs += pending_delay;
            }
        }

        Self {
            segments,
            total_secs: stats.estimated_secs,
            stats,
        }
    }

    /// 给定时刻（秒）的笔尖位置（超过总时长取末位置；无运动返回 `None`）。
    pub fn pen_at(&self, secs: f64) -> Option<Point> {
        let mut acc = 0.0;
        for seg in &self.segments {
            if secs <= acc + seg.duration_secs {
                let frac = if seg.duration_secs > 0.0 {
                    (secs - acc) / seg.duration_secs
                } else {
                    1.0
                };
                return Some(seg.point_at(frac));
            }
            acc += seg.duration_secs;
        }
        self.segments.last().map(|seg| seg.to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wm_core::{Firmware, Page, PenMode, Size, Stroke};

    fn profile_with_delays(off: f64, on: f64, jog_speed: u32) -> MachineProfile {
        MachineProfile {
            tool_off_delay: off,
            tool_on_delay: on,
            jog_speed,
            ..Default::default()
        }
    }

    #[test]
    fn build_segments_and_total_include_pen_delays() {
        let profile = profile_with_delays(0.5, 1.0, 2000);
        let settings = AppSettings::default();
        let toolpath = Toolpath {
            actions: vec![
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(0.0, 0.0),
                },
                Action::PenDown,
                Action::Linear {
                    to: Point::new(10.0, 0.0),
                    feed: 1000,
                },
                Action::Linear {
                    to: Point::new(10.0, 10.0),
                    feed: 1000,
                },
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(0.0, 0.0),
                },
                Action::PenDown,
                Action::Linear {
                    to: Point::new(0.0, 10.0),
                    feed: 500,
                },
            ],
        };
        let sim = Simulation::build(&toolpath, &profile, &settings);
        // 5 段运动（2 Rapid + 3 Draw），抬落笔延时折叠进运动段
        assert_eq!(sim.segments.len(), 5);
        let kinds: Vec<SimKind> = sim.segments.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            vec![
                SimKind::Rapid,
                SimKind::Draw,
                SimKind::Draw,
                SimKind::Rapid,
                SimKind::Draw
            ]
        );
        // 段 0：PenUp 0.5s + 首次 Rapid（无位移）0s
        assert!((sim.segments[0].duration_secs - 0.5).abs() < 1e-9);
        // 段 1：PenDown 1.0s + 10mm @ 1000 mm/min = 0.6s
        assert!((sim.segments[1].duration_secs - 1.6).abs() < 1e-9);
        // 段 2：10mm @ 1000 = 0.6s
        assert!((sim.segments[2].duration_secs - 0.6).abs() < 1e-9);
        // 段 3：PenUp 0.5s + √200 mm @ 2000 mm/min
        let rapid = (200.0f64).sqrt() / 2000.0 * 60.0;
        assert!((sim.segments[3].duration_secs - (0.5 + rapid)).abs() < 1e-9);
        // 段 4：PenDown 1.0s + 10mm @ 500 mm/min = 1.2s
        assert!((sim.segments[4].duration_secs - 2.2).abs() < 1e-9);
        let sum: f64 = sim.segments.iter().map(|s| s.duration_secs).sum();
        let expected = 0.5 + 1.6 + 0.6 + 0.5 + rapid + 2.2;
        assert!((sum - expected).abs() < 1e-9, "sum={sum}");
        assert!((sim.total_secs - expected).abs() < 1e-9);
        assert_eq!(sim.stats.strokes, 2);
        assert!((sim.stats.draw_mm - 30.0).abs() < 1e-9);
        assert!((sim.stats.travel_mm - (200.0f64).sqrt()).abs() < 1e-9);
    }

    #[test]
    fn trailing_pen_delay_is_folded_into_last_segment_or_total() {
        let profile = profile_with_delays(0.25, 0.75, 2000);
        let settings = AppSettings::default();

        // 末尾 PenDown 延时并入最后一段
        let toolpath = Toolpath {
            actions: vec![
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(0.0, 0.0),
                },
                Action::PenDown,
            ],
        };
        let sim = Simulation::build(&toolpath, &profile, &settings);
        assert_eq!(sim.segments.len(), 1);
        // 段 0：PenUp 0.25s + 首次 Rapid 无位移 0s；末尾 PenDown 0.75s 并入 → 1.0s
        assert!((sim.segments[0].duration_secs - 1.0).abs() < 1e-9);
        assert!((sim.total_secs - 1.0).abs() < 1e-9);

        // 没有任何运动：段为空，总时长仍含抬落笔延时
        let only_pen = Toolpath {
            actions: vec![Action::PenUp, Action::PenDown],
        };
        let sim = Simulation::build(&only_pen, &profile, &settings);
        assert!(sim.segments.is_empty());
        assert!((sim.total_secs - 1.0).abs() < 1e-9);

        // 空 Toolpath：全零
        let empty = Simulation::build(&Toolpath::default(), &profile, &settings);
        assert!(empty.segments.is_empty());
        assert_eq!(empty.total_secs, 0.0);
        assert_eq!(empty.stats, JobStats::default());
        assert_eq!(empty.pen_at(1.0), None);
    }

    #[test]
    fn total_and_stats_match_validate_job() {
        let profile = profile_with_delays(0.2, 0.3, 2500);
        let settings = AppSettings::default();
        let artwork = wm_core::Artwork {
            pages: vec![Page {
                label: None,
                size: Size::new(100.0, 100.0),
                strokes: vec![
                    Stroke::new(
                        vec![
                            Point::new(10.0, 10.0),
                            Point::new(20.0, 10.0),
                            Point::new(20.0, 30.0),
                        ],
                        false,
                    ),
                    Stroke::new(vec![Point::new(50.0, 50.0), Point::new(60.0, 70.0)], true),
                ],
            }],
        };
        let options = wm_gcode::PlanOptions {
            feed_rate: 1200,
            jog_speed: settings.jog_speed,
            transform: wm_core::CoordTransform::default(),
        };
        let toolpath = wm_gcode::plan(&artwork, &options);
        let validation = validate_job(&toolpath, &profile, &settings);
        let sim = Simulation::build(&toolpath, &profile, &settings);
        assert_eq!(sim.stats, validation.stats);
        assert!((sim.total_secs - validation.stats.estimated_secs).abs() < 1e-12);
        let seg_sum: f64 = sim.segments.iter().map(|s| s.duration_secs).sum();
        assert!(!sim.segments.is_empty());
        assert!(
            (seg_sum - sim.total_secs).abs() < 1e-9,
            "seg_sum={seg_sum} total={}",
            sim.total_secs
        );
        // 笔尖位置：0 秒在起点，末时刻在最后一段终点
        assert_eq!(sim.pen_at(0.0), Some(sim.segments[0].from));
        assert_eq!(
            sim.pen_at(sim.total_secs + 5.0),
            sim.segments.last().map(|s| s.to)
        );
        // 段内插值
        let seg = SimSegment {
            kind: SimKind::Draw,
            from: Point::new(0.0, 0.0),
            to: Point::new(10.0, 20.0),
            duration_secs: 2.0,
            page: 0,
        };
        assert_eq!(seg.point_at(0.5), Point::new(5.0, 10.0));
        assert_eq!(seg.point_at(-1.0), Point::new(0.0, 0.0));
        assert_eq!(seg.point_at(2.0), Point::new(10.0, 20.0));
    }

    #[test]
    fn ebb_xm_duration_matches_simulation_for_axis_move() {
        // EBB 的 XM 时长 = max(|dx_steps|, |dy_steps|) / speed_steps_per_s；
        // 对单轴水平运动，应与模拟的 距离/速度 一致（允许 1ms 取整误差）。
        let mut profile = profile_with_delays(0.0, 0.0, 2000);
        profile.firmware = Firmware::Ebb;
        profile.pen_mode = PenMode::Servo;
        profile.mm_to_steps = 80;
        let settings = AppSettings::default();
        let toolpath = Toolpath {
            actions: vec![
                Action::PenUp,
                Action::Rapid {
                    to: Point::new(0.0, 0.0),
                },
                Action::PenDown,
                Action::Linear {
                    to: Point::new(10.0, 0.0),
                    feed: 600,
                },
            ],
        };
        let sim = Simulation::build(&toolpath, &profile, &settings);
        let draw = sim
            .segments
            .iter()
            .find(|s| s.kind == SimKind::Draw)
            .expect("draw segment");
        assert!(
            (draw.duration_secs - 1.0).abs() < 1e-12,
            "10mm @ 600mm/min = 1s"
        );

        let mut dialect = wm_gcode::dialect_for(wm_gcode::DialectConfig::new(profile.clone()));
        let gcode = wm_gcode::emit_program(&toolpath, dialect.as_mut());
        // 找到真正走线的 XM 行（ix=800 步 = 10mm × 80 步/mm）
        let xm_ms: i64 = gcode
            .lines()
            .filter_map(|line| line.strip_prefix("XM,"))
            .filter_map(|rest| {
                let mut parts = rest.split(',');
                let ms: i64 = parts.next()?.parse().ok()?;
                let ix: i64 = parts.next()?.parse().ok()?;
                let iy: i64 = parts.next()?.parse().ok()?;
                (ix == 800 && iy == 0).then_some(ms)
            })
            .sum();
        assert_eq!(xm_ms, 1000, "gcode:\n{gcode}");
        assert!((draw.duration_secs * 1000.0 - xm_ms as f64).abs() <= 1.0);
    }

    #[test]
    fn paged_build_tags_segments_with_page_and_matches_flat_build() {
        let profile = profile_with_delays(0.2, 0.3, 2500);
        let settings = AppSettings::default();
        let artwork = wm_core::Artwork {
            pages: vec![
                Page {
                    label: None,
                    size: Size::new(100.0, 100.0),
                    strokes: vec![Stroke::new(
                        vec![Point::new(5.0, 5.0), Point::new(25.0, 5.0)],
                        false,
                    )],
                },
                Page {
                    label: None,
                    size: Size::new(120.0, 80.0),
                    strokes: vec![
                        Stroke::new(vec![Point::new(10.0, 10.0), Point::new(10.0, 40.0)], false),
                        Stroke::new(
                            vec![
                                Point::new(30.0, 20.0),
                                Point::new(60.0, 20.0),
                                Point::new(60.0, 50.0),
                            ],
                            true,
                        ),
                    ],
                },
            ],
        };
        let options = wm_gcode::PlanOptions {
            feed_rate: 1200,
            jog_speed: settings.jog_speed,
            transform: wm_core::CoordTransform::default(),
        };
        let toolpath = wm_gcode::plan(&artwork, &options);
        let flat = Simulation::build(&toolpath, &profile, &settings);
        let paged = Simulation::build_paged(&toolpath, &artwork, &profile, &settings);

        assert_eq!(paged.total_secs, flat.total_secs);
        assert_eq!(paged.stats, flat.stats);
        assert_eq!(paged.segments.len(), flat.segments.len());
        for (a, b) in paged.segments.iter().zip(&flat.segments) {
            assert_eq!(a.kind, b.kind);
            assert_eq!(a.from, b.from);
            assert_eq!(a.to, b.to);
            assert_eq!(a.duration_secs, b.duration_secs);
        }
        assert!(
            paged.segments.iter().any(|s| s.page == 0),
            "第一页应有运动段"
        );
        assert!(
            paged.segments.iter().any(|s| s.page == 1),
            "第二页应有运动段"
        );
        assert!(paged.segments.iter().all(|s| s.page <= 1));
        // 第一页只有 1 个笔画：PenUp 延时 + Rapid + PenDown 延时 + Linear
        let first_page_count = paged.segments.iter().filter(|s| s.page == 0).count();
        assert_eq!(first_page_count, 2, "第一页应有 1 段空移 + 1 段走线");
    }
}
