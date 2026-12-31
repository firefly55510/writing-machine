//! 夹具端到端回归：`tests/fixtures/sample.svg` / `sample.dxf` → 排版 → 导出 G-code → 预检 → 模拟时间线。

use std::path::PathBuf;

use wm_app::{AppService, Simulation};
use wm_core::{LayoutParams, SourceInput, VectorParams};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

fn run_vector_fixture(name: &str) -> (AppService, String) {
    let mut app = AppService::new();
    let params = LayoutParams::Vector(VectorParams::default());
    let gcode = app
        .export_gcode(&SourceInput::File(fixture(name)), &params)
        .unwrap_or_else(|e| panic!("导出 {name} 失败: {e}"));
    (app, gcode)
}

#[test]
fn svg_fixture_end_to_end() {
    let (app, gcode) = run_vector_fixture("sample.svg");
    let validation = app.validate_current_job().expect("应有预检结果");
    assert!(
        validation.stats.strokes >= 4,
        "笔画数 {}",
        validation.stats.strokes
    );
    assert!(validation.stats.draw_mm > 10.0, "绘制距离过小");
    assert!(validation.stats.estimated_secs > 0.0);
    assert!(!gcode.trim().is_empty());
    assert!(gcode.lines().count() > 5, "G-code 行数过少");
    // 模拟时间线与预检统计一致
    let sim = Simulation::build(
        app.toolpath.as_ref().expect("toolpath"),
        &app.workspace.profile,
        &app.workspace.settings,
    );
    assert_eq!(sim.stats, validation.stats);
    assert!((sim.total_secs - validation.stats.estimated_secs).abs() < 1e-6);
    assert!(!sim.segments.is_empty());
    // 回放可采样：起点与终点都有笔尖位置
    let start = sim.pen_at(0.0).expect("起点笔尖");
    let end = sim.pen_at(sim.total_secs).expect("终点笔尖");
    assert!(start.x.is_finite() && start.y.is_finite());
    assert!(end.x.is_finite() && end.y.is_finite());
}

#[test]
fn dxf_fixture_end_to_end_and_all_dialects() {
    let (mut app, gcode) = run_vector_fixture("sample.dxf");
    let validation = app.validate_current_job().expect("应有预检结果");
    assert!(
        validation.stats.strokes >= 5,
        "笔画数 {}",
        validation.stats.strokes
    );
    assert!(validation.stats.travel_mm > 0.0);
    assert!(gcode.lines().count() > 10);

    // 切到 EBB 固件重新导出：应出现 SP/XM 指令
    app.workspace.profile.firmware = wm_core::Firmware::Ebb;
    let params = LayoutParams::Vector(VectorParams::default());
    let ebb = app
        .export_gcode(&SourceInput::File(fixture("sample.dxf")), &params)
        .expect("EBB 导出");
    assert!(ebb.contains("SP,") && ebb.contains("XM,"));
}
