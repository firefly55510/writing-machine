# writing-machine

用现代 Rust 重写**奎享雕刻**（`kuixian-engraving`，原 Java/Swing + JOGL + 32 位 JRE）的框架级实现：
面向写字机 / 笔式绘图机的导入、排版、路径规划、G-code 与设备指令生成、串口控制与桌面界面。

> **当前阶段：M0–M5 主线 + 十标签页 GUI + 工程化加固（P0–P5）已实现**。文字/字库/格子/表格/誊写模板排版、图像四模式（边缘/细化/波浪/扫描线）、
> SVG/DXF 矢量导入（**PDF 导入暂未支持**）、DOCX/XLSX 红字抽取 → 路径规划 → 四方言 G-code/指令（Grbl / Marlin / K_AT / EBB）→
> 预览渲染 → 协议仿真器 / 真实串口 → CLI 与深色主题桌面工作台全部打通；界面层的排版/渲染/导出/设备操作均在后台执行，
> 机器面板支持「仿真器 / 串口设备」连接（端口刷新、波特率、固件自动识别）与下发前安全预检（越界/超速/超功率/笔控兼容性拦截，`MachineLimits` 可在界面编辑）；
> 项目文件 `.wmp`（zip：`project.json` + 按 sha256 校验的内嵌资产）支持新建 / 打开 / 保存（Ctrl+S）/ 另存为 / 最近打开，带脏标记标题栏、
> 定时与静默自动保存、崩溃后启动恢复提示，以及关闭前的「保存 / 不保存 / 取消」确认（文件对话框为原生 `rfd`）；
> 中央预览已升级为交互式矢量画布（滚轮以光标为中心缩放 0.1×–40×、中键/空格拖拽平移、适应页面/1:1、网格/空移/方向箭头/工作区域、越界标红、
> 笔画悬停/点击拾取），并带作业模拟时间线与回放（播放/暂停/重置、1×/4×/16×/最大、拖动进度条、预计耗时与按页统计）；
> 发布准备（P5）：启动未找到字库时弹出「字库目录引导」并记住路径（`WM_FONT_DIR` / 数据目录 `font_dir.json` / 程序目录 `gcodeFonts`）；
> `tests/fixtures/` 放置四固件 G-code 与 SVG/DXF/DOCX/XLSX 样例供 CI 回归；`.github/workflows/release.yml` 产出三平台便携包；
> 操作指南见 **[docs/user-guide.md](docs/user-guide.md)**，打包说明见 **[docs/release.md](docs/release.md)**；
> `cargo test --workspace --all-features` 205 项测试全绿（194 单元 + 11 夹具集成），
> `wm selfcheck` 20 项全 `[ok]`，`tools/serial_verify.sh` 四固件 PTY 回环握手全通过（未接实机）。
> `wm-cloud` 为未实现的占位 crate（默认关闭），不应当作已完成功能使用。
> 各 crate 的详细实现状态、与 Java 原版对齐的细节和剩余缺口见 **[docs/implementation-status.md](docs/implementation-status.md)**，
> 串口验证见 **[docs/serial-verification.md](docs/serial-verification.md)**。

## 设计文档

| 文档 | 内容 |
| --- | --- |
| [docs/architecture.md](docs/architecture.md) | 目标、原则、分层、15 个 crate 的职责与依赖、领域模型、管线、抽象、并发、持久化、兼容契约、测试策略、决策与风险 |
| [docs/module-mapping.md](docs/module-mapping.md) | 原 Java 包 / 类 → Rust crate / 类型对照与迁移顺序 |
| [docs/protocols.md](docs/protocols.md) | Grbl / Marlin / EBB / K_AT 协议细节、固件方言与驱动分层、流控与仿真器 |
| [docs/roadmap.md](docs/roadmap.md) | M0–M6 里程碑、验收标准、开放问题 |
| [docs/implementation-status.md](docs/implementation-status.md) | 各 crate 实现状态、与 Java 对齐确认的细节、测试与冒烟结果、剩余缺口 |
| [docs/serial-verification.md](docs/serial-verification.md) | 串口与四固件握手时序验证（PTY 回环方法、时序日志、结果与实机复测建议） |
| [docs/user-guide.md](docs/user-guide.md) | 用户手册：字库准备 → 连接设备 → 导入 → 排版 → 预检 → 模拟 → 导出/下发，含快捷键与常见问题（P5） |
| [docs/release.md](docs/release.md) | 打包与发布：GitHub Actions 三平台便携包、本地打包命令、后续 MSI/deb/AppImage/dmg 扩展（P5） |

## 设计速览

```
源文件/文本 → decode → SourceInput → layout → Artwork(pages of strokes)
                                              ├─ render → 预览
                                              └─ plan → Toolpath(actions)
                                                          ├─ Dialect::emit → G-code / 指令流（导出）
                                                          └─ Driver::run_job → Transport → 设备
```

- **纯核心、薄外壳**：算法全部在库 crate，`wm-cli` / `wm-gui` 只是壳。
- **统一几何中间表示**：排版输出设备无关的 `Artwork`（mm、页左上为原点）；坐标变换/笔控/速度只存在于规划与发射阶段。
- **协议即数据**：`Dialect` 是纯文本命令构造 + 响应解析（可单测、可快照）；`FirmwareDriver` 是传输 + 流控状态机。
- **兼容优先**：保留 `.gfont`、`default.properties` 键名、`~/.KenjoyDraw/*.json` 语义与四类固件的 G-code/指令输出。

## 工作区结构

```
writing-machine/
├── Cargo.toml              工作区与共享依赖
├── docs/                   设计文档
└── crates/
    ├── wm-core             领域模型、设置、处理参数、错误
    ├── wm-geometry         2D 路径/变换/简化/扫描线等几何运算
    ├── wm-font             .gfont 解析与字形轮廓、字库管理
    ├── wm-raster           位图 → 矢量（边缘/细化/波浪线/扫描线）
    ├── wm-vector           SVG / DXF 导入（PDF 暂未支持）
    ├── wm-doc              DOCX / XLSX / 文本抽取
    ├── wm-layout           排版、分页、模板 → Artwork
    ├── wm-gcode            Toolpath 规划、固件方言（Grbl/Marlin/EBB/KAT）
    ├── wm-machine          传输、驱动状态机、作业流式下发
    ├── wm-storage          配置、JSON 持久化、旧数据迁移
    ├── wm-render           预览栅格化与路径细分
    ├── wm-cloud            云端占位（未实现；feature = cloud，默认关）
    ├── wm-app              用例编排、会话状态、事件总线
    ├── wm-cli              命令行 `wm`
    └── wm-gui              eframe/egui 桌面应用
```

## 快速开始

需要 Rust 1.82+（开发验证使用 rustc 1.100.1）。

```bash
cargo test  --workspace --all-features     # 205 项测试（194 单元 + 11 夹具集成）
cargo build --workspace --all-features     # target/debug/wm 与 target/debug/wm-gui（GUI 默认启用串口）
cargo build -p wm-cli --features serial    # 启用真实串口 wm send
cargo run -p wm-cli -- version
cargo run -p wm-cli -- help
```

常用命令（`wm` 为 `wm-cli` 产出的二进制）：

```bash
wm fonts  <dir>                                             # 列出并加载字库目录中的 .gfont
wm gcode  "中文" --font 宋 --font-dir gcodeFonts -o out.gcode  # 文字/文件/标准输入 → G-code
wm render "中文" --font 宋 -o preview.png                    # 渲染 PNG 预览
# M4/M5：按扩展名自动分派，或用标志显式指定
wm render box.svg -o svg.png                                # SVG 矢量
wm render box.dxf -o dxf.png                                # DXF CAD
wm render photo.png --image-mode lines -o lines.png         # 图像 edge/thinning/squiggle/lines
wm render text.txt --grid --rows 20 --cols 20 -o grid.png   # 格子排版
wm gcode report.xlsx --table -o table.gcode                 # DOCX/XLSX 红字表格
wm render template.json --template -o tpl.png               # 誊写模板
wm sim    out.gcode --firmware grbl                         # 用协议仿真器逐行应答
wm selfcheck --font-dir gcodeFonts                          # 资源与功能自检（20 项）
wm send   out.gcode --port COM7 --baud 115200               # 串口下发，需 --features serial
tools/serial_verify.sh gcodeFonts                           # 四固件 PTY 回环握手验证
wm-gui                                                      # 桌面工作台（十标签页，矢量画布/模拟回放，仿真器/串口连接，作业预检，项目文件）
```

未指定字库目录时自动探测 `gcodeFonts`、`runtime/gcodeFonts` 等位置（环境变量 `WM_FONT_DIR` 优先）；未指定 `--defaults` 时自动读取 `runtime/default.properties`，否则使用内置默认值。

## 下载与发布（P5）

- 推送 `v*` 标签（如 `v0.1.0`）或手动运行 GitHub Actions 的 **Release** 工作流，产出三平台便携包：`writing-machine-windows-x64.zip`、`writing-machine-linux-x64.tar.gz`、`writing-machine-macos-arm64.tar.gz`（内含 `wm` / `wm-gui` 及文档）；打标签时自动创建 GitHub Release。详见 [docs/release.md](docs/release.md)。
- 发布包**不包含 `gcodeFonts` 字库**：首次启动按「字库目录引导」选择合法获得的字库目录，或用 `WM_FONT_DIR` 指定。
- 首次使用请阅读 [docs/user-guide.md](docs/user-guide.md)。

`gcode` / `render` 支持 `--font-dir --font --font-text --page WxH --left/--right/--top/--bottom
--font-size --line-height --spacing --align --first-indent --hang-indent --defaults --firmware --feed --jog
--start-gcode --end-gcode --grid --table --image-mode --vector --template --width --height -o` 等选项，完整列表见 `wm help`。

## 非目标

不移植原程序的类加密、授权校验、加密狗等发布保护层；详见 `docs/architecture.md` §1.2。

## 许可证与第三方资源

本仓库代码为专有软件（Proprietary，All rights reserved），见 [LICENSE](LICENSE)。

- `gcodeFonts` 字库目录不随仓库分发，需自行从合法来源获取后在软件中指定；字库的授权不在本仓库范围内。
- 本项目是原「奎享雕刻」Java 程序的 Rust 重写，原程序及其资源的权利归各自权利人所有。
