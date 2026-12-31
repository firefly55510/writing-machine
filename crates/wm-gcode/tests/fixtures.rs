//! 夹具回归测试：`tests/fixtures/job_*.gcode`（四固件真实输出样例，由 CLI 流程生成并已通过预检）。

use std::path::PathBuf;

fn fixture_text(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name);
    let bytes =
        std::fs::read(&path).unwrap_or_else(|e| panic!("读取夹具 {} 失败: {e}", path.display()));
    assert!(
        bytes
            .iter()
            .all(|b| b.is_ascii() || *b == b'\n' || *b == b'\r'),
        "{name} 应只包含 ASCII 文本"
    );
    String::from_utf8(bytes)
        .expect("夹具应为 UTF-8")
        .replace("\r\n", "\n")
}

#[test]
fn grbl_fixture_is_well_formed() {
    let g = fixture_text("job_grbl.gcode");
    assert!(g.starts_with("G21\nG90\n"), "Grbl 程序头");
    assert!(g.contains("G0 X"), "应包含空移");
    assert!(g.contains("G1 X"), "应包含绘制段");
    assert!(g.contains("M3S1000"), "抬笔/落笔指令");
    assert!(g.contains("M5"));
    assert!(g.lines().count() > 100, "真实作业应包含大量运动行");
}

#[test]
fn marlin_fixture_is_well_formed() {
    let g = fixture_text("job_marlin.gcode");
    assert!(g.starts_with("G21\nG90\nG92X0Y0Z0\n"), "Marlin 程序头");
    assert!(
        g.contains("M280P0S0") && g.contains("M280P0S50"),
        "Marlin 舵机抬落笔"
    );
    assert!(g.contains("G1 X"));
    assert!(g.lines().count() > 100);
}

#[test]
fn kat_fixture_is_well_formed() {
    let g = fixture_text("job_kat.gcode");
    assert!(g.starts_with("G0 X"), "KAT 首行应为空移");
    assert!(g.contains("G1G90 E6F4000"), "落笔指令");
    assert!(g.contains("G1G90 E0.2F4000"), "抬笔指令");
    assert!(g.lines().count() > 100);
}

#[test]
fn ebb_fixture_is_well_formed() {
    let g = fixture_text("job_ebb.gcode");
    assert!(g.starts_with("SP,1,200\n"), "EBB 先落笔");
    assert!(g.contains("\nXM,"), "EBB 运动行");
    assert!(g.contains("\nSP,0,200\n"), "抬笔指令");
    assert!(
        g.lines()
            .all(|l| { l.starts_with("SP,") || l.starts_with("XM,") || l.starts_with("SM,") }),
        "只应出现 SP/XM/SM 指令"
    );
    assert!(g.lines().count() > 100);
}
