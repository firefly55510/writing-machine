//! 设备无关的几何产物：排版的结果、预览与规划的共同输入。

use serde::{Deserialize, Serialize};

/// 页面坐标（单位 mm，原点在页面左上角，x 向右、y 向下）。
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };

    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    pub fn distance(self, other: Self) -> f64 {
        ((self.x - other.x).powi(2) + (self.y - other.y).powi(2)).sqrt()
    }
}

/// 物理尺寸或页面尺寸（mm）。
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Size {
    pub width: f64,
    pub height: f64,
}

impl Size {
    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

/// 开放或闭合的折线；曲线在进入 `Artwork` 之前已被展平为折线。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Polyline {
    pub points: Vec<Point>,
    pub closed: bool,
}

/// 一次连续落笔的轨迹。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stroke {
    pub points: Vec<Point>,
    pub closed: bool,
    /// 覆盖本笔画的走线速度（mm/min）；`None` 表示使用设备配置的走线速度。
    #[serde(default)]
    pub feed_override: Option<u32>,
}

impl Stroke {
    pub fn new(points: Vec<Point>, closed: bool) -> Self {
        Self {
            points,
            closed,
            feed_override: None,
        }
    }

    /// 轨迹长度（mm），不含闭合边。
    pub fn length(&self) -> f64 {
        self.points
            .windows(2)
            .map(|pair| pair[0].distance(pair[1]))
            .sum()
    }
}

/// 单页排版结果。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Page {
    pub label: Option<String>,
    pub size: Size,
    pub strokes: Vec<Stroke>,
}

/// 排版后的最终几何结果：与设备、固件、坐标系无关。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Artwork {
    pub pages: Vec<Page>,
}

impl Artwork {
    pub fn stroke_count(&self) -> usize {
        self.pages.iter().map(|page| page.strokes.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.pages.iter().all(|page| page.strokes.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stroke_length_counts_segments() {
        let stroke = Stroke::new(vec![Point::new(0.0, 0.0), Point::new(3.0, 4.0)], false);
        assert!((stroke.length() - 5.0).abs() < 1e-9);
    }

    #[test]
    fn artwork_counts_strokes_across_pages() {
        let page = |n: usize| Page {
            label: None,
            size: Size::new(209.0, 296.0),
            strokes: vec![Stroke::new(vec![Point::ZERO], false); n],
        };
        let artwork = Artwork {
            pages: vec![page(2), page(3)],
        };
        assert_eq!(artwork.stroke_count(), 5);
        assert!(!artwork.is_empty());
    }
}
