//! `wm-gui` 可执行入口。

fn main() -> Result<(), Box<dyn std::error::Error>> {
    wm_gui::run()
}
