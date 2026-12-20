# Writing Machine 框架设计

> 状态：设计基线 v0.1（2026-12-20）；M1–M3 主线已按本基线实现，实际落地情况、与 Java 对齐细节及缺口见 `implementation-status.md`
> 重写对象：`kuixian-engraving`（奎享雕刻 V1.7.8，442 个 Java 类 / ~3.5 万行，Swing + JOGL + 32 位 JRE + 原生 DLL）

## 1. 目标与非目标

### 1.1 目标

1. **行为等价的现代 Rust 重写**：覆盖原程序的主流程（导入 → 排版 → 路径/预览 → G-code/设备指令 → 串口下发）以及 10 个处理标签页、4 类固件、3 个字库工具。
2. **纯 Rust、跨平台、单二进制**：去掉 JRE、JOGL、OpenCV JNI、potrace.exe、JSSC 等外部运行时依赖；Windows / Linux / macOS 同一套代码。
3. **无界面内核**：所有业务逻辑位于纯库 crate，CLI 与 GUI 只是薄壳；支持 headless 自动化与无硬件测试。
4. **可测试、可回归**：协议、G-code、字库解析都用数据驱动测试锁定，与原 Java 实现做差分验证。
5. **可演进**：数据格式带版本号，设置/模板可迁移；新旧用户数据兼容导入。

### 1.2 非目标（本框架不移植）

- 原程序的类文件加密、授权校验、加密狗（`KvenjoyEncrypt` / `jsyunew3` / `com.softkey`）。这些属于发布保护而非业务能力，是否保留由独立合规评估决定，不进入核心框架。
- 原 Swing 界面的像素级复刻。保留功能结构与交互语义，视觉按现代桌面应用重做。
- 32 位 x86 支持。目标平台为 64 位 Windows / Linux / macOS；若仍有 32 位工控机需求，通过交叉编译的 `i686-pc-windows-msvc` 单独评估。

## 2. 设计原则

| 原则 | 含义 |
| --- | --- |
| 纯核心、薄外壳 | 业务规则只在库 crate；GUI/CLI 不包含算法 |
| 管线化 | 一切处理都是 `输入 → 排版 → Artwork → Toolpath → 指令流 → 输出` 的纯函数变换 |
| 协议即数据 | 固件方言 = 纯文本命令构造 + 行解析；驱动 = 传输 + 流控状态机。导出文件与在线下发共用同一生成器 |
| 兼容优先 | 先保证 `.gfont`、旧 JSON 设置、G-code 输出兼容，再做新能力 |
| 显式错误 | 库内 `thiserror` 枚举错误，禁止用 panic 处理可预期失败 |
| 异步 I/O、同步计算 | 串口/网络用 `tokio`；排版与几何计算在阻塞线程池执行，可取消 |

## 3. 总体分层

```
┌─────────────────────────── 应用层（壳） ───────────────────────────┐
│  wm-gui (eframe/egui 桌面 UI)            wm-cli (wm 命令行)          │
├─────────────────────────── 编排层 ────────────────────────────────┤
│  wm-app：用例、会话状态、事件总线、任务调度（处理/导出/下发）         │
├─────────────────────────── 领域服务层 ────────────────────────────┤
│  wm-layout   wm-raster   wm-vector   wm-doc   wm-font               │
│  wm-gcode    wm-machine  wm-render   wm-storage   wm-cloud(可选)    │
├─────────────────────────── 基础层 ────────────────────────────────┤
│  wm-geometry（2D 路径与变换）      wm-core（领域模型/设置/错误/事件）│
└───────────────────────────────────────────────────────────────────┘
```

依赖方向严格自上而下；`wm-core` 不依赖任何内部 crate；任何业务库不得依赖 `wm-gui` / `wm-cli` / `wm-app`。

## 4. Crate 划分

| Crate | 替代的 Java 模块 | 职责 | 主要依赖 |
| --- | --- | --- | --- |
| `wm-core` | `data/`、`model/`、根包公共类型 | 单位与领域模型（`Point` / `Stroke` / `Page` / `Artwork`）、`AppSettings` / `MachineProfile`、`LayoutParams`、`LayoutEngine` trait、错误 | `serde` `thiserror` |
| `wm-geometry` | `n_pkg`（91 类，约 6100 行） | 变换、包围盒、长度、简化（RDP）、平滑、重采样、偏置、扫描线/填充、曲线拟合、多边形运算 | `wm-core` |
| `wm-font` | `fonts/`（37 类） | `.gfont` 读写（zip + 每字形条目）、字形轮廓与缓存、字体库扫描、SHP/GFont 转换核心；可选 TTF 轮廓 | `wm-core` `wm-geometry` |
| `wm-raster` | 图像类 `processTabs` + `n_pkg` 图像部分 | 位图解码、边缘提取、细化、波浪线（Squiggle）、扫描线（Lines）、potrace 矢量化 | `wm-core` `wm-geometry` `wm-font` |
| `wm-vector` | `SvgTab` `DxfTab`、PDF 导入 | SVG / DXF / PDF → 路径集合，单位归一化、路径简化与曲线拟合 | `wm-core` `wm-geometry` |
| `wm-doc` | `word/`、`excel/`（约 45 类） | DOCX / XLSX / 纯文本抽取为统一的表格/段落模型 | `wm-core` |
| `wm-layout` | `processTabs`（Note/Font/Grid/Excel）+ `PageInfo` | 页面模板、分页、文本流式排版、表格/网格布局、图文对齐与旋转 → `Artwork` | `wm-core` `wm-geometry` `wm-font` `wm-doc` `wm-raster` `wm-vector` |
| `wm-gcode` | `machine/*/a.java`、`machine/d.java`、`AdvancedViewData` | Artwork → Toolpath 规划（含坐标变换、起止自定义代码）；固件方言（Grbl/Marlin/EBB/KAT）的命令构造与响应解析 | `wm-core` `wm-geometry` |
| `wm-machine` | `machine/` 串口与控制器、四类固件状态机、`FirmwareEvent*` | 传输抽象（串口/内存）、驱动状态机、作业流式下发与流控、暂停/停止、设置同步、事件流 | `wm-core` `wm-gcode` `tokio` |
| `wm-storage` | `data/Storage`、`model/Settings`、`DefaultConfig` | 路径解析、默认配置、用户 JSON 存储（带 schema 版本）、旧数据导入、设置导出/导入 zip | `wm-core` `serde` |
| `wm-render` | 画布渲染、`renderToImage` | `Artwork`/`Toolpath` 栅格预览（`tiny-skia`）、UI 用路径细分（可选 `lyon`）、视口/分页视图模型 | `wm-core` `wm-geometry` |
| `wm-cloud` | `HttpUtils` `BosUtils` `NetFontPanel` | 可选云端字体/更新/对象存储凭证；默认关闭，feature = `cloud` | `wm-core` |
| `wm-app` | `KenjoyDraw` 的事件粘合、对话框流程、工具入口 | 用例编排：打开→处理→预览→导出→下发；任务与取消；会话状态；对外事件 | 业务库 |
| `wm-cli` | 启动器、`shptool/gfonttool/oldtool`、`--selfcheck` | `wm` 二进制：`gcode` / `render` / `send` / `fonts` / `selfcheck` / `version` | `wm-app` |
| `wm-gui` | Swing 界面 + JOGL 画布 | `eframe/egui` 桌面应用：处理标签页、机器面板、命令控制台、预览画布、设置对话框 | `wm-app` `wm-render` |

> 说明：路由表里 `wm-layout` 依赖 `wm-doc` / `wm-raster` / `wm-vector` 是为了让「标签页」的输入预处理与排版收口在同一 crate；若后续想解耦，可把解码器下沉为 `wm-decode`。

## 5. 核心领域模型

```rust
// wm-core
pub struct Point { x: f64, y: f64 }              // 单位 mm，原点在页面左上
pub struct Size { width: f64, height: f64 }

pub struct Stroke { points: Vec<Point>, closed: bool, feed_override: Option<u32> } // 一次落笔的连续轨迹
pub struct Page   { label: Option<String>, size: Size, strokes: Vec<Stroke> }
pub struct Artwork { pages: Vec<Page> }           // 排版后的最终几何结果（与设备无关）

pub enum LayoutParams {                           // 对应 IProcessTab 各标签页参数
    Text(TextParams), FontText(TextParams), Table(TableParams),
    Grid(GridParams), Image(ImageParams), Vector(VectorParams),
}

pub enum SourceInput { Text(String), File(PathBuf), Bytes { name: Option<String>, data: Vec<u8> } }

pub trait LayoutEngine: Send + Sync {
    fn supports(&self, params: &LayoutParams) -> bool;
    fn layout(&self, input: &SourceInput, params: &LayoutParams, ctx: &ProcessContext)
        -> Result<Artwork>;
}
```

关键点：

- **Artwork 与设备无关**：坐标是 mm、页面左上为原点；坐标轴反转/交换/原点角、速度、笔控方式属于机器配置，在规划阶段一次性施加。
- **`IProcessTab` 拆成三件事**：参数（`LayoutParams`，可序列化为模板/设置）、纯函数引擎（`LayoutEngine`）、表现层绑定（GUI 控件）。
- **分页是排版产物**：每个 `Page` 对应一次导出的可选分页（PDF/G-code 分页），保留原程序的 `getPageNum()` / 分页预览语义。

## 6. 数据流与管线

```
源文件 / 文本
   │  decode（wm-doc / wm-vector / wm-raster / wm-font）
   ▼
SourceInput ──layout(LayoutParams, 字体库, 模板)──▶ Artwork { pages: [Page { strokes }] }
   │
   ├─ render(wm-render) ──▶ 预览位图 / GPU 图元
   │
   └─ plan(CoordTransform, feed/jog) ──▶ Toolpath { actions: [PenUp|PenDown|Rapid|Linear] }
                                              ├─ emit(Dialect) ──▶ 文本指令流 ──▶ 导出文件 / 预览
                                              └─ run_job(Driver) ──▶ Transport ──▶ 设备
```

1. **排版**（CPU 密集，`spawn_blocking`，可取消）：按标签页参数把输入转成 `Artwork`。
2. **规划**：逐页逐笔生成动作序列，应用坐标系变换（`axe_rev_xy` / `axe_reverse_x` / `axe_reverse_y` / `axe_pos`）与速度。
3. **发射**：`Dialect` 将动作翻译为固件命令；导出 G-code 与在线下发共用同一个 `Dialect`，保证「文件里是什么，机器就收到什么」。
4. **下发**：`FirmwareDriver` 负责握手、逐行流控、应答解析、错误/重发/中止，并通过事件通道汇报进度与状态。

## 7. 关键抽象

### 7.1 固件方言（纯函数，可单测）

```rust
// wm-gcode::dialect
pub trait Dialect: Send + Sync {
    fn firmware(&self) -> Firmware;
    fn line_ending(&self) -> &'static str;              // Grbl/EBB: "\r\n"，Marlin/KAT: "\n"
    fn handshake(&self) -> Vec<String>;
    fn begin(&self) -> Vec<String>;                     // G21/G90/F、自定义起始代码
    fn end(&self) -> Vec<String>;                       // 自定义结束代码、回原点动作
    fn pen(&self, down: bool) -> Vec<String>;           // 落笔/抬笔（各机型笔控方式）
    fn rapid(&self, to: Point) -> Vec<String>;          // G0 / 空移
    fn linear(&self, to: Point, feed: u32) -> Vec<String>; // G1 / XM
    fn home(&self) -> Vec<String>;
    fn jog(&self, delta: Point, feed: u32) -> Vec<String>;
    fn apply_settings(&self) -> Vec<String>;            // 把当前笔参数写入设备
    fn parse(&self, line: &str) -> Vec<DeviceResponse>; // ok / error / Resend / <status> / 设置行
}
```

`DeviceResponse`：`Ok | Error(String) | Resend(u32) | Status { state, position } | Info(String) | Setting { key, value } | Raw(String)`。

### 7.2 传输与驱动

```rust
#[async_trait]
pub trait Transport: Send {
    async fn write_line(&mut self, line: &str) -> io::Result<()>;
    async fn read_line(&mut self) -> io::Result<String>;
}

#[async_trait]
pub trait FirmwareDriver: Send {
    fn firmware(&self) -> Firmware;
    async fn connect(&mut self) -> Result<FirmwareInfo, MachineError>;
    async fn disconnect(&mut self) -> Result<(), MachineError>;
    async fn home(&mut self) -> Result<(), MachineError>;
    async fn jog(&mut self, delta: Point, feed: u32) -> Result<(), MachineError>;
    async fn run_job(&mut self, job: &Toolpath) -> Result<JobOutcome, MachineError>;
    async fn send_raw(&mut self, line: &str) -> Result<(), MachineError>;
}
```

- 具体驱动：`GrblDriver`、`MarlinDriver`、`EbbDriver`、`KatDriver`（KAT 复用 Marlin 主体，仅检测与笔控覆盖）。
- 传输实现：`SerialTransport`（`tokio-serial`，端口枚举用 `serialport`）、`MockTransport`（内存回环，用于协议仿真与 e2e 测试）、后续可选 TCP/文件传输。
- 事件：`MachineEvent::{Connected, Disconnected, CommandSent, Response, Ok, Error, Resend, Status, Progress, JobFinished}` 经 `tokio::sync::mpsc::UnboundedSender<MachineEvent>` 上报。

### 7.3 流控策略

| 策略 | 适用 | 说明 |
| --- | --- | --- |
| `AckPerLine` | 全部固件（默认） | 发一行等一个 `ok`/`OK`，最稳，速度受往返延迟限制 |
| `CharacterCounting` | Grbl ≥ 1.1 | 用 RX 缓冲预算提前发送，高波特率下提速（二期） |
| `Window` | EBB | 利用 `QM` 查询运动队列余量，维持窗口（二期） |
| `Resend` | Marlin | `Resend: N` 时回退重发（默认不带行号；带行号模式可选） |

暂停/停止：`CancellationToken` 取消作业 + 固件级 feed hold / reset（Grbl `!` / `~` / `Ctrl-X`，EBB `ES` 等，按机型在驱动中封装）。

## 8. 异步与线程模型

- 每个设备一个 I/O 任务，独占 `Transport`（读写半部在任务内串行化，避免并发写串口）。
- 作业下发任务通过通道接收 `JobCommand::{Start, Pause, Resume, Stop}`，通过 `EventSink` 输出事件。
- 纯 CPU 的处理任务用 `tokio::task::spawn_blocking` + 取消令牌；不阻塞 UI 线程。
- GUI 主线程运行 `eframe`，通过 `wm-app` 的命令接口提交任务、轮询/订阅事件快照。
- 不使用 `unsafe`（核心 crate `#![forbid(unsafe_code)]`）。

## 9. 配置与持久化

优先级（高 → 低）：命令行/显式参数 → 用户设置 `settings.json` → 机型 `MachineProfile` → 随程序 `defaults.toml`（兼容读取旧 `default.properties`）→ 内置默认值。

- **默认配置**：保留全部原 key（`feed_rate`、`tool_on_delay`、`pen_up_pos`、`axe_pos`、`laser_power`、`mm_to_steps` 等 33 项），由 `wm-storage::defaults` 强类型解析。
- **用户数据**：新目录 `WritingMachine/`（`directories` crate，Windows 为 `%APPDATA%\WritingMachine`），JSON 带 `schema_version`；每个文件独立读写，写临时文件后原子替换。
- **旧数据导入**：`wm-storage::legacy` 读取 `~/.KenjoyDraw/*.json` 与 `<机型名>/*.json`（Gson camelCase，`#[serde(rename_all = "camelCase", default)]`），一次性迁移并保留原文件。第一版兼容模式也可直接指向旧目录。
- **模板/设置导入导出**：`export-settings` / `import-settings` 生成/消费 zip（遍历数据目录），与原软件互通。

## 10. 渲染与预览

- **无头栅格**：`wm-render` 用 `tiny-skia` 把 `Artwork`/`Toolpath` 画到像素缓冲，替代 `BufferedImage`/`renderToImage`，服务于缩略图、PDF 分页预览、测试截图。
- **交互画布**：`egui` 自绘（`Painter`）；大批量路径先用 `lyon` 做展平/三角化缓存，再按视口变换绘制；平移/缩放只改变换矩阵。
- 预览元素：页面框、笔画、空移轨迹（可关）、当前页、处理进度。
- 图像算法（边缘/细化/波浪线/扫描线）输出仍是 `Artwork`，与文字排版统一进入同一渲染与规划管线。

## 11. GUI 与 CLI

### GUI（`wm-gui`）

- 选型：`eframe/egui 0.31`。理由：纯 Rust、跨平台、即时模式便于把「参数面板 + 画布 + 机器面板」快速搭起来，自绘画布成熟；长期可迁移到 `iced`（见 ADR 摘要）。
- 布局对齐原程序：左侧处理标签页（文字、字库、Excel、网格、波浪线、细化、边缘、扫描线、SVG、DXF）+ 中间参数面板 + 画布 + 右侧机器控制面板 + 底部状态栏（固件/连接状态/进度）；菜单：文件 / 设置 / 窗口 / 计划任务 / 工具 / 帮助（保留语义，计划任务可后续用 OS 任务接口实现）。
- 语言包：沿用 `MessagesBundle_zh_CN/en_US` 的键值，启动时加载到简单 i18n 表（后续可迁移 `fluent`）。

### CLI（`wm-cli`，二进制 `wm`）

```
wm gcode  <input> --params p.json --profile grbl.toml -o out.gcode   # 无界面生成 G-code
wm render <input> --params p.json -o preview.png                     # 无界面预览
wm send   out.gcode --port COM7 --firmware grbl                      # 直接下发
wm fonts  convert --from shp --to gfont ...                          # 字库工具
wm selfcheck [--runtime-dir DIR]                                     # 资源/字库/协议自检
wm version
```

原启动器参数 `--shptool / --gfonttool / --oldtool` 映射到 `wm fonts` 子命令，便于脚本兼容。

## 12. 错误处理与可观测性

- 每个库 crate 暴露自己的 `Error`（`thiserror`），`wm-core::Error` 提供跨层通用变体（`Io` / `InvalidData` / `UnsupportedFormat` / `Cancelled` / `Machine` / `Storage`）。
- 面向用户的错误带错误码 + i18n 键（如 `error.grbl.alarm.1`），GUI 查表显示中文；日志用 `tracing` + `tracing-subscriber`（`RUST_LOG` 过滤），协议收发按 `>>>` / `<<<` 记录到命令控制台与日志。
- 禁止在库代码中 `unwrap`/`expect` 处理外部输入；关键不变量用类型与单元测试保证。

## 13. 兼容性契约（验收基线）

| 项 | 契约 | 验证方式 |
| --- | --- | --- |
| `.gfont` | 随包 90 个字库全部解析成功；转换工具产出可被原程序读取 | 全量加载测试 + 往返测试 |
| G-code | 同类输入 + 同一配置下，各固件输出与原 Java 生成器逐字节一致（允许在明确记录的差异项上放宽） | 采集原程序输出为 golden 文件 |
| 旧配置 | 读取 `default.properties` 全部键；导入 `~/.KenjoyDraw` 下 JSON 不丢字段 | 样例数据回归 |
| 固件协议 | 握手、状态、笔控、移动、点动、回零、设置同步行为与原实现一致 | 协议仿真器 + 假硬件回环 e2e |
| 输入格式 | SVG/DXF/PDF/DOCX/XLSX/位图 → 可预览的 Artwork | 语料集 + 视觉/几何断言 |
| 启动语义 | `selfcheck`、`version`、字体工具命令退出码与产出一致 | CLI 冒烟 |

> 兼容性只针对**用户可见行为与文件格式**；内部类结构、混淆命名不要求保留。

## 14. 测试策略

1. **单元测试**：每个 crate 内；几何用 `proptest` 验证不变量（简化不增点、包围盒包含、长度单调等）。
2. **Golden / 快照测试**：`insta` 锁定方言输出、解析器对 `ok`/`error`/`<Idle|MPos:...>`/`Resend` 的结果。
3. **协议仿真**：`wm-machine::testing` 提供 Grbl/Marlin/EBB/KAT 的 `MockDevice`，按真实应答序列驱动驱动状态机，覆盖超时、乱序、`Resend`、错误中止。
4. **差分测试**：保留 Java 原程序作为 oracle（离线脚本），对随机/典型文档比较 G-code 输出。
5. **端到端**：内存回环模拟「假硬件」跑完整 `打开→排版→规划→下发`；GUI 冒烟用 `egui_kittest`（可选）。
6. **CI**：Windows / Linux / macOS 三平台 `fmt + clippy -D warnings + test`；core 库开 `#![forbid(unsafe_code)]`。

## 15. 关键设计决策（ADR 摘要）

| 编号 | 决策 | 备选 | 理由 |
| --- | --- | --- | --- |
| D-01 | 多 crate 工作区，`wm-core` 零内部依赖 | 单 crate 多模块 | 强制分层，业务库可被 CLI/测试独立复用，编译增量快 |
| D-02 | 排版输出统一为 `Artwork`，设备相关只存在于 Plan/Dialect/Driver | 每个标签页各自生成 G-code | 预览、导出、下发共用结果；坐标系变换只做一次 |
| D-03 | `Dialect`（纯文本）与 `Driver`（I/O 状态机）分离 | 每个固件一个类 | 协议逻辑可单测、可仿真；导出与下发共享同一命令构造 |
| D-04 | `egui/eframe` 作为 GUI | `iced` / `slint` / Tauri | 纯 Rust、自绘画布简单、迭代快；保留迁移可能 |
| D-05 | `tiny-skia` 栅格 + `lyon` 细分 | 直接 `wgpu` | 无头渲染可测；复杂度低，满足笔式绘图预览需求 |
| D-06 | 持久化继续用 JSON（serde），新增 `schema_version` | SQLite | 单用户小数据量；便于与旧数据互通和人工排查 |
| D-07 | 保留 `.gfont` 与 `default.properties` 键名 | 全新格式 | 90 个既有字库和用户模板零转换成本是第一优先级 |
| D-08 | 不移植授权/加密层，云端能力 feature-gate 默认关闭 | 全量照搬 | 合规与安全；离线核心可独立使用 |
| D-09 | 图像矢量化为纯 Rust（自研 + `image` / 可用 `vtracer` 类库） | 捆绑 potrace.exe | 跨平台单二进制；算法结果用 golden 比对 |

## 16. 风险与对策

| 风险 | 影响 | 对策 |
| --- | --- | --- |
| `n_pkg/aF.java`（3189 行）承载核心路径算法，语义未完全文档化 | 高：几何结果偏差 | 先建立差分测试夹具（Java oracle 输出 → 快照），按输入类型逐类迁移 |
| `.gfont` 内部编码与 SHP/GFont 转换细节只在混淆代码里 | 高：字库不可用 | 优先产出格式说明文档与最小解码器；对 90 个字库做全量加载断言 |
| EBB 的步数取整/小数步累积/时长计算对精度敏感 | 中：走线偏差 | 直接按 `machine/ebb/b.java` 逐式复刻，配单元向量测试 |
| 硬件型号差异与实机验证成本 | 中 | 先做协议仿真器（含既有 Grbl 假硬件流程），实机放在里程碑验收 |
| 范围大（442 类） | 中：周期失控 | 按里程碑切垂直切片，每个里程碑都产出可运行二进制 |
| 新旧数据/文件双轨 | 低 | 明确兼容契约 + 样例语料纳入 CI |

## 17. 目录结构

```
writing-machine/
├── Cargo.toml                 工作区与共享依赖
├── README.md
├── docs/
│   ├── architecture.md        本文件
│   ├── module-mapping.md      Java 模块 → Rust crate/类型 对照
│   ├── protocols.md           串口协议与流控设计
│   └── roadmap.md             里程碑、优先级与开放问题
└── crates/
    ├── wm-core/               领域模型、设置、处理参数、错误
    ├── wm-geometry/           2D 几何与路径运算
    ├── wm-font/               .gfont 与字形
    ├── wm-raster/             位图 → 矢量
    ├── wm-vector/             SVG/DXF/PDF
    ├── wm-doc/                DOCX/XLSX/文本
    ├── wm-layout/             排版与分页
    ├── wm-gcode/              Toolpath、方言、G-code
    ├── wm-machine/            传输、驱动、作业下发
    ├── wm-storage/            配置与持久化
    ├── wm-render/             预览渲染
    ├── wm-cloud/              可选云端服务
    ├── wm-app/                用例编排
    ├── wm-cli/                命令行
    └── wm-gui/                桌面界面
```
