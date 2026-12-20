# Java 模块 → Rust 映射

对照基线：`kuixian-engraving/src/core/java/com/kenjoy/kenjoycnc`（442 类）与 `com/kenjoy/cnc/encrypt`。
优先级：P0 = 主链路必需；P1 = 常用功能；P2 = 工具/可选。

## 1. 顶层包映射

| Java 包 / 类 | 规模 | Rust 归属 | 说明 | 优先级 |
| --- | ---: | --- | --- | --- |
| `KenjoyDraw`（根包 46 类） | 46 类 / 4736 行 | `wm-gui` + `wm-app` | 主窗口、事件粘合、对话框入口；业务逻辑抽到 `wm-app` 用例 | P0 |
| `processTabs/` | 25 类 / 3700 行 | `wm-layout`（文字/网格/表格排版）+ `wm-raster`（图像标签）+ `wm-vector`（SVG/DXF） | `IProcessTab` → `LayoutEngine`；各标签页参数 → `LayoutParams` 变体；渲染与 PDF 预览 → `wm-render` | P0 |
| `machine/`（含 `ebb` `grbl` `marlin` `kat`） | 约 75 类 | `wm-gcode`（方言/发射）+ `wm-machine`（驱动/传输/设置同步）+ `wm-gui`（机器面板） | `machine.d` → `Dialect`；`machine.c` → `FirmwareDriver`；`FirmwareSettings` 子类 → 各固件 `PenConfig`；`MachineType` → `Firmware` | P0 |
| `machine/c_pkg` | 控制器/控制台/设置窗 | `wm-machine`（命令解析、SD 卡操作）+ `wm-gui`（命令窗口、机器设置） | 命令控制台只是 `MachineEvent` 的视图 | P1 |
| `n_pkg` | 91 类 / 6118 行 | `wm-geometry`（主体）+ `wm-raster`（图像相关部分） | 最大单类 `aF`（3189 行）是几何/图像核心，按差分测试逐段迁移 | P0 |
| `fonts/` | 37 类 / 2664 行 | `wm-font` + `wm-layout`（取字形排版）+ `wm-cloud`（`NetFontPanel` 云端字体） | `.gfont`（zip 字形条目）解析/编码/转换/缓存 | P0 |
| `word/`（含 `entites`） | 11 类 / 1169 行 | `wm-doc::docx` | DOCX 段落/表格抽取 | P1 |
| `excel/`（含 `a/b/c/ui`） | 约 45 类 / 717 行（不含依赖库） | `wm-doc::xlsx` + `wm-layout::table` + `wm-gui` | XLSX 读取、单元格布局、模板 JSON、表格 UI | P1 |
| `data/` | 16 类 / 402 行 | `wm-storage` + `wm-core` | `Storage` → `JsonStore`（带版本/迁移）；`PageInfo` → `PageTemplate`；`AdvancedViewData` → `JobScript`；其余为设置数据模型 | P0 |
| `model/` | 2 类 | `wm-core::config` + `wm-storage::defaults` | `DefaultConfig` → 默认配置加载；`Settings` → `AppSettings` | P0 |
| `coordinate/` | 3 类 / 462 行 | `wm-core::config::CoordTransform` + `wm-gui` 坐标系对话框 | 坐标变换在规划阶段施加 | P0 |
| `b/`（含 `b/a`） | 16 类 | `wm-app::tools` + `wm-cli` | `shptool` / `gfonttool` / `oldtool` / 传动计算工具 | P2 |
| 其余 `c/d/e/g/i/j/k/l` 等辅助包 | 约 40 类 | 按职责分散到 `wm-layout` / `wm-raster` / `wm-app` / `wm-gui` | 对话框、图像/文档辅助、字体裁剪等 | P1/P2 |
| `com/kenjoy/cnc/encrypt` + `com/softkey` | 8 类 | 不移植（可选合规适配器） | 类解密/授权/加密狗；见架构文档 §1.2 | — |

## 2. 核心类型对照

| Java | Rust | 备注 |
| --- | --- | --- |
| `processTabs.IProcessTab` | `wm_core::LayoutEngine` + `LayoutParams` | 参数、算法、UI 绑定三者分离 |
| `processTabs.BaseTab` / `ImageTab` / `DotTab` | `wm-layout` 内共享辅助 + `wm-raster` | 去掉 Swing 继承，改为组合 |
| `machine.MachineType` | `wm_core::Firmware { Ebb, Grbl, Marlin, Kat }` | serde 小写序列化，兼容旧配置字符串时另做映射 |
| `machine.FirmwareSettings` 及 EBB/GRBL/Marlin/KAT 子类 | `wm_core::config::{PenMode, MachineProfile}` + 各固件 `PenConfig` | `apply_to_machine()` → `Dialect::apply_settings()` |
| `machine.c`（固件抽象） | `wm_machine::FirmwareDriver` | 抽象方法 `a()/a(boolean)/b(boolean)/b()/a(x,y,z,f)` 对应 `line_ending/pen/rapid/linear/jog` |
| `machine.d`（代码生成接口） | `wm_gcode::Dialect` 的 `begin/end/pen/linear/...` | `a(StringBuffer)`→`begin`、`b`→`end`、`c/d`→`pen`、`a(StringBuffer,x,y,jog)`→`rapid/linear` |
| `machine.b_pkg.b`（`FirmwareEvent*`） | `wm_machine::MachineEvent` | 事件名转为枚举变体；文本日志保留在 `CommandSent`/`Response` |
| `data.Storage` | `wm_storage::JsonStore` | `getStore`/`flashAll` → `load`/`save`，按文件而不是按类型名 |
| `data.PageInfo` | `wm_core::PageTemplate` | 保留默认纸张模板表 |
| `data.AdvancedViewData` | `wm_core::JobScript { start_gcode, end_gcode, macro1..3, z_jog_step }` | 自定义起止代码影响 `Dialect::begin/end` |
| `model.Settings` | `wm_core::AppSettings` | 字段名用 camelCase serde 兼容旧 `settings.json` |
| `model.DefaultConfig` | `wm_storage::defaults` | 读 `default.properties` 全部键 |
| `coordinate.Position` | `wm_core::Point` | mm |
| `data.MachineData` | `wm_core::MachineProfile` | 多机型档案列表 |
| `excel.ui.ContentAlign`、`data.LineAlign` | `wm_core::Align` | 对齐方式统一枚举 |
| `fsm` 事件 `flash.events.*` | 直接用 `tokio` 通道 / `tracing` | 第三方 ActionScript 兼容层不移植 |

## 3. 处理标签页（`processTabs`）逐项映射

| 原标签页 | Rust 模块 | `LayoutParams` 变体 | 主要实现 |
| --- | --- | --- | --- |
| `NoteTab` | `wm-layout::text` | `Text(TextParams)` | 文本流式排版、分页、行数/行距/字距、模板存取 |
| `processTabs.k`（字体/字符排版） | `wm-layout::text` + `wm-font` | `FontText(TextParams)` | 按 `.gfont` 字形轮廓排版、字体随机/权重 |
| `ExcelTab` | `wm-layout::table` + `wm-doc::xlsx` | `Table(TableParams)` | 单元格对齐、红字导入、模板 JSON、背景透明度 |
| `GridTab` | `wm-layout::grid` | `Grid(GridParams)` | 书写区域、行列数、行列间距 |
| `SquiggleTab` | `wm-raster::squiggle` | `Image(ImageParams { mode: Squiggle })` | 每毫米行数、弯曲强度、细节、平滑、亮度范围 |
| `ThinningTab` | `wm-raster::thinning` | `Image(ImageParams { mode: Thinning })` | 平滑、简化、灰度阈值、骨架细化 |
| `EdgeTab` | `wm-raster::edge` | `Image(ImageParams { mode: Edge })` | 轮廓提取、去杂点、PDF 页处理 |
| `LinesTab` | `wm-raster::lines` | `Image(ImageParams { mode: Lines })` | 扫描线模式、工具大小 |
| `SvgTab` | `wm-vector::svg` | `Vector(VectorParams)` | 路径简化、编码类型 |
| `DxfTab` | `wm-vector::dxf` | `Vector(VectorParams)` | 复用矢量管线 |
| `BaseTab` / `ImageTab` / `DotTab` / `IProcessTab` | `wm-layout::engine`（共享辅助） | — | 文件类型识别、异步处理、导出、分页预览 |

## 4. 固件相关类映射

| 原类 | Rust 归属 | 说明 |
| --- | --- | --- |
| `machine.ebb.EbbSettings` / `ebb.b` / `ebb.a` | `wm-gcode::dialect::EbbDialect` + `wm-machine::drivers::ebb` | `SC/SP/XM/R` 命令构造与 EBB 响应解析；`mm_to_steps`、小数步累积、时长计算 |
| `machine.grbl.GrblSettings` / `grbl.b` / `grbl.a` | `wm-gcode::dialect::GrblDialect` + `wm-machine::drivers::grbl` | `$$` 设置、`$J=` 点动、`<...>` 状态、`M3S/Z` 笔控 |
| `machine.marlin.MarlinSettings` / `marlin.b` / `marlin.a` | `wm-gcode::dialect::MarlinDialect` + `wm-machine::drivers::marlin` | `M115` 握手、`ok`/`Resend`、`M280` 等笔控、SD 卡文件 |
| `machine.kat.*` | `KatDialect`（复用 Marlin）+ `KatDriver`（复用 Marlin） | 检测 `K_AT`、`G1G90 E` 笔控、纸张事件 |
| `machine.MachineType` / `machine.g`（工厂）/ `machine.e` | `wm-app::machine_registry` | 机型发现、连接、自动连接 |

## 5. 工具与外部能力

| 能力 | 原实现 | Rust 方案 | 优先级 |
| --- | --- | --- | --- |
| 位图转矢量 | 随包 `potrace.exe`（win32/win64） | 纯 Rust 实现或 `vtracer` 类库；`wm-raster::trace` | P1 |
| 串口 | JSSC | `tokio-serial` + `serialport`（枚举端口） | P0 |
| SVG | Batik | `usvg`/`svgtypes` 或自研解析后归一化路径 | P1 |
| DXF | Kabeja | `dxf` crate | P1 |
| PDF | PDFBox | `pdf`/`lopdf` + `pdfium` 可选（渲染页到图像用于 EdgeTab） | P2 |
| DOCX | Apache POI | `zip` + `quick-xml`（读 `word/document.xml`） | P1 |
| XLSX | Apache POI | `calamine` | P1 |
| 字体 | 自研 `.gfont` + FontBox/TTF | 自研 `.gfont`；TTF 用 `ttf-parser`/`swash`（可选） | P0/P2 |
| 云端接口 | Apache HttpClient + Gson + 加解密 | `reqwest` + `serde_json`，feature `cloud` 默认关 | P2 |
| 日志/线程 | Log4j + SwingWorker/线程 | `tracing` + `tokio` | P0 |
| 国际化 | `MessagesBundle_*.properties` | 键值表兼容加载（后续可迁移 `fluent`） | P1 |

## 6. 迁移顺序建议

1. `wm-core` + `wm-storage` + `wm-font`（读）+ `wm-layout::text` + `wm-gcode`（Grbl）→ 用 CLI 产出 G-code，对照原程序。
2. `wm-geometry`（被排版/字体共同依赖的部分）+ `wm-machine`（Grbl 驱动 + 仿真器）→ 无界面下发。
3. `wm-gui` 主壳 + 预览 + 文字/字库标签页。
4. 其余固件方言与驱动（EBB → Marlin → KAT）。
5. 图像/矢量/文档标签页。
6. 工具窗口、云端、分发打包。
