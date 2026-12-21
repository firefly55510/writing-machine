//! 把 `Artwork` 规划为设备无关的动作序列，并施加机器坐标变换。

use serde::{Deserialize, Serialize};
use wm_core::{Artwork, CoordTransform, Point};

/// 规划参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanOptions {
    /// 走线速度（mm/min）。
    pub feed_rate: u32,
    /// 空移/点动速度（mm/min）。
    pub jog_speed: u32,
    pub transform: CoordTransform,
}

impl Default for PlanOptions {
    fn default() -> Self {
        Self {
            feed_rate: 1500,
            jog_speed: 2500,
            transform: CoordTransform::default(),
        }
    }
}

/// 规划后的原子动作。
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    PenUp,
    PenDown,
    Rapid { to: Point },
    Linear { to: Point, feed: u32 },
}

/// 作业动作序列。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Toolpath {
    pub actions: Vec<Action>,
}

/// 每页在 [`plan`] 生成的动作序列中占用的区间（按页顺序；无笔画/空页为空区间）。
///
/// 与 [`plan`] 的逐笔计数规则保持一致：每个非空笔画固定产生 PenUp + Rapid + PenDown
/// 以及 `points.len() - 1` 条走线（闭合笔画补 1 条回首点）。
pub fn page_action_ranges(artwork: &Artwork) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::with_capacity(artwork.pages.len());
    let mut start = 0usize;
    for page in &artwork.pages {
        let mut count = 0usize;
        for stroke in &page.strokes {
            if stroke.points.is_empty() {
                continue;
            }
            count += 3 + (stroke.points.len() - 1) + usize::from(stroke.closed);
        }
        ranges.push(start..start + count);
        start += count;
    }
    ranges
}

/// 逐页逐笔生成动作：抬笔 → 空移到起笔点 → 落笔 → 走线（闭合笔补回首点）→ 下一笔前抬笔。
///
/// 坐标经 `PlanOptions::transform` 变换；连续重复的抬笔由下游发射器按状态去重。
pub fn plan(artwork: &Artwork, options: &PlanOptions) -> Toolpath {
    let mut actions = Vec::new();
    for page in &artwork.pages {
        let page_size = page.size;
        let map = |p: Point| options.transform.apply_page(p, page_size);
        for stroke in &page.strokes {
            let Some(&first) = stroke.points.first() else {
                continue;
            };

            actions.push(Action::PenUp);
            actions.push(Action::Rapid { to: map(first) });
            actions.push(Action::PenDown);

            let feed = stroke.feed_override.unwrap_or(options.feed_rate);
            for &point in stroke.points.iter().skip(1) {
                actions.push(Action::Linear {
                    to: map(point),
                    feed,
                });
            }
            if stroke.closed {
                actions.push(Action::Linear {
                    to: map(first),
                    feed,
                });
            }
        }
    }

    Toolpath { actions }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wm_core::{Page, Size, Stroke};

    #[test]
    fn closed_stroke_returns_to_start_and_marks_pen_states() {
        let artwork = Artwork {
            pages: vec![Page {
                label: None,
                size: Size::new(209.0, 296.0),
                strokes: vec![Stroke::new(
                    vec![
                        Point::new(0.0, 0.0),
                        Point::new(10.0, 0.0),
                        Point::new(10.0, 5.0),
                    ],
                    true,
                )],
            }],
        };

        let toolpath = plan(&artwork, &PlanOptions::default());
        let kinds: Vec<&str> = toolpath
            .actions
            .iter()
            .map(|action| match action {
                Action::PenUp => "up",
                Action::PenDown => "down",
                Action::Rapid { .. } => "rapid",
                Action::Linear { .. } => "line",
            })
            .collect();

        assert_eq!(kinds, vec!["up", "rapid", "down", "line", "line", "line"]);
        assert_eq!(
            toolpath.actions.last(),
            Some(&Action::Linear {
                to: Point::new(0.0, 0.0),
                feed: 1500
            })
        );
    }

    #[test]
    fn page_action_ranges_cover_multi_page_actions() {
        use wm_core::Page;
        let page0 = Page {
            label: None,
            size: Size::new(100.0, 100.0),
            strokes: vec![
                Stroke::new(vec![Point::new(0.0, 0.0), Point::new(5.0, 0.0)], false),
                // 空笔画不产生动作
                Stroke::new(Vec::new(), false),
                Stroke::new(
                    vec![
                        Point::new(0.0, 0.0),
                        Point::new(10.0, 0.0),
                        Point::new(10.0, 10.0),
                    ],
                    true,
                ),
            ],
        };
        let page1 = Page {
            label: None,
            size: Size::new(200.0, 150.0),
            strokes: vec![Stroke::new(
                vec![
                    Point::new(1.0, 1.0),
                    Point::new(2.0, 1.0),
                    Point::new(3.0, 2.0),
                    Point::new(4.0, 3.0),
                ],
                false,
            )],
        };
        let artwork = Artwork {
            pages: vec![page0, page1],
        };
        let options = PlanOptions::default();
        let ranges = page_action_ranges(&artwork);
        assert_eq!(ranges.len(), 2);
        assert_eq!(ranges[0].start, 0);
        assert_eq!(ranges[0].end, ranges[1].start);
        let all = plan(&artwork, &options).actions.len();
        assert_eq!(ranges[1].end, all);

        // 各页区间长度应与单独规划该页的动作数一致
        for (i, range) in ranges.iter().enumerate() {
            let solo = Artwork {
                pages: vec![artwork.pages[i].clone()],
            };
            let solo_len = plan(&solo, &options).actions.len();
            assert_eq!(range.len(), solo_len, "page {i}");
        }
    }

    #[test]
    fn plan_applies_origin_mirror_and_swaps() {
        use wm_core::Origin;
        let artwork = Artwork {
            pages: vec![Page {
                label: None,
                size: Size::new(100.0, 200.0),
                strokes: vec![Stroke::new(vec![Point::new(10.0, 20.0)], false)],
            }],
        };
        let mut options = PlanOptions::default();
        options.transform.origin = Origin::BottomRight;
        let tp = plan(&artwork, &options);
        let Some(Action::Rapid { to }) = tp.actions.get(1) else {
            panic!("expect rapid")
        };
        assert_eq!(*to, Point::new(90.0, 180.0));

        options.transform = CoordTransform {
            swap_xy: true,
            invert_x: false,
            invert_y: true,
            origin: Origin::TopLeft,
        };
        let tp = plan(&artwork, &options);
        let Some(Action::Rapid { to }) = tp.actions.get(1) else {
            panic!("expect rapid")
        };
        assert_eq!(*to, Point::new(20.0, -10.0));
    }
}
