# 打包与发布

> 更新：2026-12-21。对应实施计划 P5.3。CI 定义见 `.github/workflows/release.yml`。

## 1. 自动发布（GitHub Actions）

- **触发**：推送形如 `v0.1.0` 的标签，或在 Actions 页面手动运行 `Release`（手动运行只上传构建产物，不创建 Release）。
- **产物**（便携压缩包，解压即用，无需安装）：

| 平台 | 产物 | 内容 |
| --- | --- | --- |
| Windows x64 | `writing-machine-windows-x64.zip` | `wm.exe`（CLI）、`wm-gui.exe`（桌面端）、`README.md`、`LICENSE`、`docs/user-guide.md`、`docs/release.md` |
| Linux x64 | `writing-machine-linux-x64.tar.gz` | `wm`、`wm-gui` 及同样文档 |
| macOS arm64 | `writing-machine-macos-arm64.tar.gz` | `wm`、`wm-gui` 及同样文档 |

- **构建命令**：`cargo build --release --all-features -p wm-cli -p wm-gui`（Linux 需先安装 `pkg-config libudev-dev libxkbcommon-dev`）。
- **不包含**：`gcodeFonts` 字库目录（版权原因不随包分发，见第 3 节）；`default.properties` / 用户设置（首次运行使用内置默认值，可在界面中修改或通过 `runtime/default.properties` 提供）。

发布步骤：

```bash
# 1. 本地跑完质量门禁（见 README「快速开始」）
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test  --workspace --all-features
# 2. 打标签并推送，触发 Release 工作流
git tag v0.1.0
git push origin v0.1.0
```

## 2. 本地构建便携包

```powershell
# Windows（PowerShell）
cargo build --release --all-features -p wm-cli -p wm-gui
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target/release/wm.exe, target/release/wm-gui.exe dist/
Compress-Archive -Path dist/* -DestinationPath writing-machine-windows-x64.zip
```

```bash
# Linux / macOS
cargo build --release --all-features -p wm-cli -p wm-gui
mkdir -p dist && cp target/release/wm target/release/wm-gui dist/
tar -czf writing-machine-linux-x64.tar.gz -C dist .
```

## 3. 随包/本地放置字库

字库目录 `gcodeFonts`（`.gfont` 文件）不随仓库和发布包分发，需从合法授权来源获取：

- 启动 `wm-gui` 时若未找到字库会弹出「字库目录引导」，选择 `gcodeFonts` 目录即可加载，并记住路径（写入数据目录 `font_dir.json`，下次启动自动加载）。
- 也可以放到程序同级的 `gcodeFonts/` 目录，或用环境变量指定：
  - `WM_FONT_DIR=/path/to/gcodeFonts`（GUI 与 `wm` CLI 均优先读取）；
  - `WM_DATA_DIR=/path/to/data` 可覆盖数据目录（默认 `%APPDATA%\writing-machine` 或 `~/.local/share/writing-machine`）。
- CLI：`wm fonts <dir>`、`wm gcode ... --font-dir <dir>`。

## 4. 平台安装包（后续可扩展）

当前工作流产出便携包；如需系统级安装包，可在此基础上增加独立任务（本仓库暂未纳入 CI，避免未验证的打包脚本阻塞发布）：

- **Windows MSI**：`cargo install cargo-wix` + `cargo wix`（需 WiX Toolset 3.x），在 `wix/main.wxs` 中配置 `wm.exe` / `wm-gui.exe` 快捷方式与安装目录。
- **Linux `.deb`**：`cargo install cargo-deb`，在 `crates/wm-gui/Cargo.toml` 增加 `[package.metadata.deb]` 资产列表后 `cargo deb -p wm-gui`。
- **Linux AppImage**：用 `linuxdeploy` 封装 `wm-gui` 及 GTK/X11 依赖。
- **macOS `.app` / `.dmg`**：用 `cargo-bundle` 或脚本组装 `writing-machine.app`（含 `Info.plist`），再用 `hdiutil` 生成 dmg；如需分发需开发者签名与公证。