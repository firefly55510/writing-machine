# 实现状态（M0–M5 主线 + GUI + 串口验证）

> 更新：2026-12-21。本文件记录各 crate 的真实实现进度、与 Java 原版对齐时确认的细节与差异、测试/冒烟结果和剩余缺口；
> 设计基线见 `architecture.md` / `protocols.md` / `module-mapping.md`，里程碑划分见 `roadmap.md`，串口验证见 `serial-verification.md`。

## 1. 总览

| Crate | 状态 | 单测 | 说明 |
| --- | --- | --- | --- |
| `wm-core` | ✅ 完成 | 2 | 领域模型、`AppSettings` / `MachineProfile`、四方言/原点/坐标变换、`Artwork`；新增 `MachineLimits`（工作区域/速度/功率上限，旧 JSON 缺省回落未配置），`TextParams` 增首行/悬挂缩进，`Align::Disperse`，Table/Grid/Edge/Thinning/Squiggle/Lines 参数对齐 Java 滑块默认位 |
| `wm-geometry` | ✅ 完成 | 9 | `BBox`、RDP 简化、`smooth`/`resample`/`split_where`/`dedup`；新增 `scanlines`（蛇形扫描线）与 `fill_polylines_evenodd` |
| `wm-font` | ✅ 完成 | 7 | `.gfont` v1–v5（v5 TEA 解密、zip 字形）、笔位度量、`Gfont::from_glyphs` |
| `wm-storage` | ✅ 完成 | 6 | `default.properties` 全键、`settings.json`、legacy 迁移；`MachineProfile` 兼容缺少 `limits` 的旧 JSON |
| `wm-gcode` | ✅ 完成 | 32 | `plan` + 四方言 `Dialect` + `emit_program` + 响应解析；新增 `validate` 作业预检（坐标有限性/越界/速度/激光功率/固件-笔控兼容性 + 笔画/距离/耗时统计） |
| `wm-machine` | ✅ 完成（PTY 回环验证） | 17 | `Transport`（+ `serial` feature 的 `SerialTransport`）、`DeviceDriver` 状态机、四仿真器 + `MockTransport`/`Fault`；串口经 PTY 回环验证四固件握手 |
| `wm-layout` | ✅ 完成 | 29 | `text`（折行/对齐/缩进/分页）、`grid`（每格一字+标点定位+行尾悬挂）、`table`（DOCX/XLSX/TSV→单元格+表格线）、`template`（誊写模板 JSON）；`LayoutService` 分派全部六变体 |
| `wm-render` | ✅ 完成 | 7 | `Viewport::fit`、`render_page_rgba/png`、`render_artwork_png`（tiny-skia）；GUI 预览改用矢量画布后仍供 PNG 导出 |
| `wm-app` | ✅ 完成 | 39（+2 集成） | `AppService`：排版/规划/导出/渲染/连机/下发/点动/回零/写设置；`device` 模块（`ConnectTarget` 仿真器/串口、固件自动识别、`DeviceSession`）、`worker` 模块（`PreviewWorker` 后台排版/G-code/PNG 导出）；`project` 模块（`TabId`、`ProjectTabState`/`Job` 迁入、`Project`、`.wmp` zip 读写 + sha256 资产校验、`ProjectService` 自动保存/最近列表/记住字库目录 `font_dir.json`）；`sim` 模块（`Simulation`/`SimSegment`/`SimKind` 作业模拟时间线）；`validate_current_job`、`send_job` 预检拦截、`send_last_job_confirmed`；`tests/fixtures.rs` 夹具端到端回归 |
| `wm-cli` | ✅ 完成 | — | `version/help/fonts/gcode/render/sim/send/selfcheck`；按扩展名自动分派图像/矢量/文档，`--grid/--table/--image-mode/--vector/--template`；字库目录支持 `--font-dir` 与 `WM_FONT_DIR` |
| `wm-gui` | ✅ 十标签页 + 深色主题 + 薄壳后台任务 + 项目文件 + 矢量画布/模拟回放 + 字库引导 | 3 | eframe/egui 0.31：10 个处理标签页、字库下拉、文件加载/拖拽、模板编辑；机器面板支持「仿真器 / 串口设备」（端口刷新/波特率/固件自动识别）、点动、彩色日志；中央「作业预检」卡片与告警确认框、安全限位编辑；排版/渲染/导出/设备操作全部走 `wm-app` 后台任务；项目工具栏（新建/打开/保存/另存为/最近打开，原生 `rfd` 对话框）、标题脏标记、定时与静默自动保存、启动恢复弹窗、关闭前三选一确认；`canvas` 模块（交互式矢量画布，替代 640×840 位图纹理预览）与模拟回放卡片；启动字库引导弹窗 + 左侧「字库目录…」+ 记住路径（`WM_FONT_DIR` → `font_dir.json` → 程序/工作目录 `gcodeFonts`） |
| `wm-raster` | ✅ 完成（M4） | 18 | `decode`/`binary`/`box_blur`、Zhang–Suen 细化、骨架追踪、crack 边界轮廓、波浪线；`vectorize`/`vectorize_px`/`place_on_page`（image 0.25） |
| `wm-vector` | ✅ 完成（M4） | 14（+3 集成） | SVG（usvg 0.45 曲线展平、96dpi→mm）、DXF（LINE/LWPOLYLINE 含凸度/POLYLINE/CIRCLE/ARC/ELLIPSE/SPLINE/INSERT）；PDF 暂返回未支持；`tests/fixtures.rs` 夹具回归（sample.svg / sample.dxf） |
| `wm-doc` | ✅ 完成（M5） | 11（+2 集成） | DOCX（段落红字、表格 gridSpan/vMerge）、XLSX（红字、日期/百分比格式、合并区、行高列宽）；`extract_bytes`/`first_table_grid`/`first_sheet_grid`（zip 2 + roxmltree 0.20）；`tests/fixtures.rs` 夹具回归（sample.docx / sample.xlsx） |
| `wm-cloud` | ⬜ 可选 feature `cloud`（默认关） | — | 未实现 |

合计 **205** 个测试（**194** 单元 + **11** 夹具集成：wm-vector 3、wm-doc 2、wm-gcode 4、wm-app 2；夹具位于 `tests/fixtures/`，由 `tools/gen_fixtures.py` 生成/复制），`cargo test --workspace --all-features` 全绿。

## 2. 构建与测试

```bash
export PATH="$HOME/.cargo/bin:$PATH"        # 本机工具链 rustc 1.100.1，最低 Rust 1.82+
cd writing-machine
cargo test  --workspace --all-features      # 205 passed（194 单元 + 11 夹具集成）
cargo build --workspace --all-features      # 产出 target/debug/wm 与 target/debug/wm-gui（GUI 默认启用串口）
cargo build -p wm-cli --features serial     # 启用真实串口 `wm send`
tools/serial_verify.sh /path/to/gcodeFonts  # 四固件 PTY 回环握手验证
wm selfcheck --font-dir /path/to/gcodeFonts # 20 项功能自检
```

## 3. 与 Java 原版对齐时确认的关键细节

### 3.1 `wm-font`

- 真实 `.gfont` 字形轮廓即**笔划中心线折线**（命令仅 `0=moveTo`、`1=lineTo`），解析层不做额外平滑。
- `metrics::place_glyph` 以笔位为原点：`left_bearing = max(0, -local_min.x)`，`advance = local_width + max(0, local_min.x)`。
- v5 头部 TEA 解密，密钥 `[1,9,8,9,0,8,2,6,1,9,9,2,0,8,2,8]`；v1–v5 均支持。
- 样本 13 个 `.gfont` 全可加载，共 16 926 字形。

### 3.2 `wm-layout::text`（对照 `g_pkg/a.java`、`word/entites/{b,c,f}.java`）

- 行数 `rows = max(1, floor(content_h / (10mm × line_height)))`（加 `1e-6` 容差）；`scale = row_height / font.font_size × pct/100`；基线 `top + row×row_height + row_height×0.75`。
- 空格/缺字前进量 `row_height × pct × 0.3`；换行禁则（行尾标点不另起行）。
- 对齐 `Left/Center/Right/Disperse`（分散把剩余宽度均分到字间）；首行缩进 `first_line_indent`、悬挂缩进 `hanging_indent`（mm）作用于行游标起点。
- 字库匹配 `title`→文件名 stem→`name`→第一个；`layout_text_with` 逐字回退。

### 3.3 `wm-layout::grid`（对照 `g_pkg/a.java` 438–556、`n_pkg/q.java`）

- `cell_w=(W-(cols-1)·colGap)/cols`，`cell_h=(H-(rows-1)·rowGap)/rows`，`base=min`；`scale=base/font.font_size×fontSize%/100`。
- 格中心 `cx=col·(cell_w+colGap)+cell_w/2`，`cy=row·(cell_h+rowGap)+cell_h/2`；字形缩放归一化后按标点类别平移：
  默认 `(cx-w/2, cy+miny+cell_h/4)`；`。，、：,` / `？！》）` / `《（` / `“` / `”` 各有独立公式（与原实现逐分支一致）。
- 行满后下一字属 `。，、：,？！》）”…` 则悬挂到末格右侧外一格；末列开括号 `《（“` 与下一字共挤末格（开括号放 `cx-cell_w/3`）。
- `\n` 结束行；自动分页；返回每行 `GridLine{index,count,start}`（count 含消费的换行符，与原实现一致）。

### 3.4 `wm-layout::table` / `template`（对照 `excel/`、`word/entites/f`）

- `table`：列宽/行高可选（缺省等宽、行高 `10mm×line_height`），单元格内复用 `text` 引擎（取第一页裁剪），按行高累计自动分页，`draw_grid` 绘单元格边框。
- `template`：`CopyTemplate{page,vertical,background_alpha,items}`，`TextItem{x,y,w,h,text,font_size,line_height,letter_spacing,align,indent,font}`；
  JSON 键沿用原 `speType/speValue/leftValue/rightValue`（`IndentKind::{None,FirstLine,Hanging}`）；纸张预设 A4/A5/16开/32开，横向交换宽高。

### 3.5 `wm-raster`（M4，对照 `image/` 各 Tab）

- `decode(bytes,max_size)`→灰度 `Bitmap`；`binary`/`box_blur`（可分离）；`PX_PER_MM=96/25.4≈3.7795`。
- Edge：二值化（阈值 0..1）→ crack 边界追踪 → 鞋带面积去杂点（`denoise`）；可选先细化。
- Thinning：Zhang–Suen 细化 → 8 邻域骨架追踪（对角边仅在两正交桥像素均非墨迹时成立，避免误判 junction）→ RDP 简化。
- Squiggle：按亮度调制振幅的水平波浪线（`lines_per_mm/strength/detail/smooth/brightness_min/max`）。
- Lines：轮廓 + `scanlines` 蛇形扫描线（间距 `mm2px(1)/lines_per_mm`，水平/垂直/轮廓）。
- `vectorize`/`vectorize_px`/`place_on_page`（按页面模板缩放居中）。

### 3.6 `wm-vector`（M4）

- SVG：usvg 0.45（`dpi:96`、系统字体），递归 `root().children()`，`abs_transform`，曲线自适应展平为折线；96dpi→mm。
- DXF：手写 ASCII 解析 LINE/LWPOLYLINE（含凸度组码 42，正凸度=顺时针扫掠、圆心在弦右侧）/POLYLINE+VERTEX/CIRCLE/ARC/ELLIPSE/SPLINE/INSERT；y 翻转。
- PDF：按 roadmap 开放问题暂返回明确「未支持」错误。

### 3.7 `wm-doc`（M5）

- DOCX：段落红字=首 run `w:color w:val=FF0000`（`w:val` 为命名空间属性，须 `attribute((W_NS,"val"))`）；表格 `gridSpan`/`vMerge` 展开。
- XLSX：红字=字体纯红（r>0,g=0,b=0）；数值按格式串归一化（日期/百分比/去尾零）；合并区、行高列宽。
- `extract_bytes(name,bytes)` 按扩展名分派；`first_table_grid(red_only)`/`first_sheet_grid(red_only)`/`red_paragraphs`。

### 3.8 `wm-gcode` 方言与 `wm-machine`

四方言（Grbl/Marlin/K_AT/EBB）行结束符、起止脚本、笔控/运动、设置与响应解析见 `protocols.md`。
`DeviceDriver::connect_device` 握手：Grbl 写 `0x18` 读横幅（超时 `min(timeout,400ms)`）→ `$$`；Marlin/K_AT 发 `M115`；EBB 发 `V`；随后 `apply_settings`。
`Resend` 自动重发（`MAX_RESENDS=5`）。串口经 PTY 回环验证（见 `serial-verification.md`），**未接实机**。

### 3.9 已知差异 / 待核对

- EBB 握手发 `V`，`protocols.md` 速览表记「发 `R`」；以原 Java `ebb/*.java` 与实机再核对。
- PDF 导入未实现（roadmap 开放问题）。
- 誊写模板背景图仅记录路径与透明度（预览用），不参与几何。

## 4. `wm-cli` 用法与冒烟结果

```bash
wm fonts /home/user/work/gcodeFonts
wm gcode "中文" --font 宋 --firmware grbl -o out.gcode --font-dir …
wm render "中文字体测试" --font 宋 --font-text --line-height 3 -o out.png
# M4/M5：按扩展名自动分派
wm render box.svg -o svg.png            # SVG 矢量
wm render box.dxf -o dxf.png            # DXF
wm render circle.png --image-mode lines -o lines.png   # 图像四模式 edge/thinning/squiggle/lines
wm render grid.txt --grid --rows 5 --cols 5 --font 楷体 -o grid.png
wm gcode report.xlsx --table -o table.gcode            # DOCX/XLSX 红字表格
wm render page.json --template -o tpl.png              # 誊写模板
wm selfcheck --font-dir …               # 20 项全 ok
```

2026-12-20 vm 冒烟：`selfcheck` 20 项全 `[ok]`（含 grid/table/image:edge/thinning/squiggle/lines/vector:svg + 四仿真器下发 Completed）；
SVG（rect+circle 2 笔画）、DXF（4 线+圆 5 笔画）、楷体格子（48 笔画）、圆扫描线（48 笔画）渲染目检正确。

## 5. GUI（`wm-gui`）

- 顶部标题 + 全局动作（刷新预览/导出 G-code/导出 PNG/输出路径）+ 十标签页栏：
  文字 / 字库 / 誊写模板 / 格子 / 波浪图 / 单线字 / 边缘图 / 实心图 / SVG 矢量 / CAD 图纸。
- 左侧：字库下拉 + 回退开关 + 当前标签页参数 + 页面设置（A4/A5/16开/32开、边距）+「应用并预览」。
- 中央：交互式矢量画布（P4，`crates/wm-gui/src/canvas.rs`，直接以 `egui::Painter` 绘制当前页笔画折线，不再使用 640×840 位图纹理与 ScrollArea；`wm-render` 仅保留 PNG 导出）+ 多页翻页（上一页/下一页）+ 工具条「适应页面 / 1:1 / 网格 / 空移 / 方向 / 工作区」；下方「作业模拟」卡片与「作业预检」卡片（笔画数、绘制/空移距离、预计耗时与阻塞错误/告警列表）。
- 右侧：连接方式切换（仿真器 / 串口设备）；串口设备支持端口下拉 + 刷新、常用波特率（115200/250000/9600/57600/230400）、固件下拉（自动识别/Grbl/Marlin/EBB/KAT），连接中显示 spinner 并禁用按钮，连接后显示固件与版本；下发作业在预检有阻塞错误时禁用并提示原因，仅有告警时弹出确认框；点动 X±/Y±/回零/写入机器设置、机器档案与安全限位编辑（笔控、激光功率、工作宽高、最大走线/点动速度、激光最大功率）、彩色命令日志；串口 I/O 失败（热拔出/掉线）时提示连接中断并降级为未连接。
- 排版/预览/导出/连接/点动/下发全部经 `wm-app` 的 `PreviewWorker` 与 `DeviceSession` 在后台执行，UI 线程不阻塞；过期预览结果按 generation 丢弃。
- 图像/矢量标签页支持路径加载与文件拖拽，加载后自动刷新预览；誊写模板支持多文本框增删与缩进编辑。
- 靛蓝深色主题（`apply_theme`），系统中文字体回退（msyh/simhei/NotoSansCJK/PingFang）。
- 项目文件（P3）：顶栏显示项目名与未保存 `*`，提供「新建 / 打开… / 保存（Ctrl+S）/ 另存为…（Ctrl+Shift+S）/ 最近打开」，文件对话框为原生 `rfd`（仅 `wm-gui` 依赖）；标题栏同步为 `项目名 — writing-machine`；有未保存修改时新建/打开/关闭窗口统一弹出「保存 / 不保存 / 取消」三选一（关闭走 `close_requested` + `ViewportCommand::CancelClose`）。
- 自动保存：有修改且距最后一次改动 ≥5 秒（静默）或距上次写入 ≥60 秒时写 `<数据目录>/autosave.wmp`（默认 `%APPDATA%\writing-machine`，可用 `WM_DATA_DIR` 覆盖）；正常退出（`Drop`）清除自动保存，崩溃/强杀后重启弹出「恢复未保存的工作 / 丢弃」。
- 字库目录引导（P5）：启动未发现可用 `.gfont` 时弹出引导窗；左侧面板提供「字库目录…」按钮与无字库提示；加载成功的目录写入数据目录 `font_dir.json` 供下次启动优先使用。
- 已在 vm Xvfb + 软件 GL 下截图验证：文字/格子/实心图标签页、机器连接握手日志均正常渲染（P2 串口面板/预检卡片、P3 项目工具栏/弹窗、P4 矢量画布与模拟回放仅通过编译、clippy 与逻辑单测验证，尚未截图目检或手动点按冒烟）。

## 5.1 项目文件 `.wmp`（P3）

- 数据模型在 `crates/wm-app/src/project.rs`：`TabId`（10 个标签页，serde snake_case）、`ProjectTabState`（原 `wm-gui` 的 `TabState`，含十个标签页参数、`CopyTemplate`、`file_data` 仅内存）、`Job`、`Project`（`version/tab/tabs/selected_font/font_fallback/firmware/workspace(设置+机器档案含 limits)/source_paths/assets`）、`ProjectResource { name, sha256, bytes }`；`wm-gui/src/tabs.rs` 只保留 egui 渲染函数。
- 文件为 zip 容器：`project.json`（`#[serde(default)]` 缺字段回落默认，`version > PROJECT_VERSION` 拒绝并提示升级）+ `assets/<sha256前16位>_<原文件名>`；加载逐项校验 sha256，不匹配/缺失给出含资产名与期望/实际值的可读错误。保存为原子写入（`.tmp` + rename）。
- `ProjectService`：`save/load/save_autosave/load_autosave/take_autosave/clear_autosave/recent/add_recent`；最近列表存 `<数据目录>/recent.json`（`wm-storage::JsonStore`），上限 10、去重置顶、失效路径自动剔除并回写。
- 单测（`wm-app` 新增 7 项）：`Project` 往返（十标签页参数/模板/sha256 嵌入资产）、旧 JSON 缺字段回落默认、篡改资产/缺资产的 sha256 可读错误、高版本与非 zip 拒绝、自动保存 save/take/clear、最近列表去重/上限/剔除失效（含 60 秒级与字库扫描慢测试无关的独立用例）、`ProjectTabState::job` 在 serde 迁移后仍可构造排版作业。
- 手动验收尚未在 GUI 中逐项点按（自动保存/恢复需通过结束进程模拟崩溃）；逻辑由上述单测覆盖。

## 5.2 矢量画布与作业模拟（P4）

- `wm-app::sim`（`crates/wm-app/src/sim.rs`）：`Simulation { segments, total_secs, stats }`、`SimSegment { kind: SimKind::{Rapid, Draw}, from, to, duration_secs }`（`point_at(frac)` 线性插值）；`Simulation::build(&Toolpath, &MachineProfile, &AppSettings)` 与 `wm-gcode::validate_job` 同口径——`PenUp/PenDown` 延时折叠进紧随其后的运动段（末尾剩余并入最后一段，无运动时仅体现在 `total_secs`），`Rapid` 用 `jog_speed`、`Linear` 用动作自带 `feed`，`total_secs == stats.estimated_secs`；`Simulation::pen_at(secs)` 返回任意时刻笔尖（机器坐标）位置，供逐帧回放。
- `wm-app::sim` 单测 4 项：段数与总时长含抬落笔延时、末尾延时折叠、`total_secs/stats` 与 `validate_job` 一致、EBB 单轴 `XM` 行时长与模拟 draw 时长抽查一致（允许 1 ms 取整）。
- `wm-gui::canvas`（`crates/wm-gui/src/canvas.rs`）：`CanvasState::show(ui, &CanvasParams)`；滚轮以光标为中心缩放（0.1×–40×）、中键或 空格+左键 拖拽平移、「适应页面」/「1:1（96 dpi）」；页面边框、边距虚线、工作区域矩形（`limits.has_area()`，将页面点经 `CoordTransform::apply_page` 判定越界，越界笔画标红）；「空移」淡虚线、「方向」每笔起点小箭头、「网格」5/10/50 mm 自适应；悬停青色、点击选中黄色（点空白取消），状态栏显示「已选/悬停 第 N 笔画：点数 · 长度 mm」；空格键轻按切换模拟播放/暂停（输入框聚焦或用于平移时不触发）。
- 大文档优化：每页笔画 AABB 缓存（`artwork_gen/page` 变化时重建），按视口 AABB 裁剪；笔画数 > 2 万时限制单帧提交 25,000 笔画并提示「已按视口裁剪」，方向箭头单帧上限 3,000；缩放较小时（< 1.5 / < 0.5 px/mm）对点位密集的笔画 1/2、1/4 抽稀（始终保留末点与闭合边）。
- 模拟回放：卡片提供「▶ 播放 / ⏸ 暂停 / ⏮ 重置」、速度 1×/4×/16×/最大（64×）、可拖动进度条与 `MM:SS.s` 时钟；「模拟叠层」在画布上叠加已完成绘制实线（绿）、当前笔尖（橙色圆点）、空移淡虚线（勾选空移时）与未绘制部分的淡灰底图；信息行显示总笔画数、绘制/空移距离、预计耗时，并按页列出「笔画数 / 长度 mm」；`MachineEvent::Progress{sent,total}` 下发进度按比例同步回放光标（可选联动）。
- `wm-gui::canvas` 单测 3 项：`machine_to_page` 是 `apply_page` 的逆变换（4 原点 × swap/invert 全组合）、限位矩形与越界判定随轴反转正确、笔画 AABB 与点/线段拾取距离。
- 验证：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace --all-features`（205 项全绿）、`cargo build --workspace --all-features`；GUI 画布缩放/平移/回放手感尚未在窗口内手动目检。

## 5.3 发布准备（P5）

- **字库资源引导**：`ProjectService` 新增 `load_font_dir / save_font_dir / clear_font_dir`（数据目录 `font_dir.json`，空字符串视为未记住）；`wm-gui` 启动顺序改为 `WM_FONT_DIR` → 记住的路径 → 程序目录/工作目录候选（`gcodeFonts`、`runtime/gcodeFonts` 等），仅当扫描出 ≥1 个字库才采用；无可用字库时自动弹出「字库目录引导」弹窗（说明字库不随软件分发、合法性来源、查找顺序，提供「选择 gcodeFonts 目录…」与「稍后再说」），加载失败显示可读原因；左侧面板常驻「字库目录…」按钮与当前目录名，无字库时显示提示与快捷按钮；加载成功后记住路径并刷新预览。字库扫描/解析全部在后台 `spawn_blocking` 执行（启动探测与运行中选择目录均异步，加载中按钮禁用并显示进度，不阻塞界面），且只有扫描到 ≥1 个字库才替换当前字库（空目录/失败保留已加载字库）。`wm-cli` 的 `find_font_dir` 依次优先读取 `--font-dir`、`WM_FONT_DIR` 与 GUI 记住的 `font_dir.json`。单测：`remembered_font_dir_roundtrip_and_clear`、`loading_empty_font_dir_keeps_existing_fonts`（wm-app）。
- **夹具回归**：`tests/fixtures/` 放置四固件 G-code（`job_grbl/marlin/kat/ebb.gcode`，取自 CLI 验证输出）与 `sample.svg` / `sample.dxf` / `sample.docx` / `sample.xlsx`（`tools/gen_fixtures.py` 生成，固定时间戳可复现）。集成测试：`wm-vector/tests/fixtures.rs`（SVG 4 笔画/3 闭合、DXF 5 实体、PDF 未支持）、`wm-doc/tests/fixtures.rs`（DOCX 红字段落 + gridSpan/vMerge 表格、XLSX 红字/数值/黑字过滤）、`wm-gcode/tests/fixtures.rs`（四固件程序头、抬落笔指令、行格式）、`wm-app/tests/fixtures.rs`（SVG/DXF → 导出 G-code → 预检 → 模拟时间线与统计一致 → EBB 方言切换）。说明：现有目录未找到真实 DOCX/XLSX/DXF/SVG 素材，样例为结构真实的最小合成文件；G-code 为真实 CLI 输出。
- **打包与发布**：`.github/workflows/release.yml` 在推送 `v*` 标签或手动触发时，在 Windows / Ubuntu / macOS 三平台执行 `cargo build --release --all-features -p wm-cli -p wm-gui`，打包便携归档 `writing-machine-windows-x64.zip` / `writing-machine-linux-x64.tar.gz` / `writing-machine-macos-arm64.tar.gz` 并上传 artifact；标签触发时自动创建 GitHub Release。打包/本地构建/后续 MSI、deb、AppImage、dmg 扩展说明见 `docs/release.md`。该工作流尚未在 GitHub 上实际运行验证（本地无法执行 Actions）。
- **用户手册**：`docs/user-guide.md` 覆盖字库准备、数据目录与环境变量、界面速览、设备连接、导入与排版、预检、矢量画布操作、模拟回放、导出/下发、项目文件与自动保存、快捷键、CLI 速查与常见问题。
- **egui/eframe 升级 0.38.1（未执行）**：按计划属于独立窗口期（需先打 tag、单独分支逐项迁移 `Frame`/`CornerRadius`/`ViewportBuilder` 等 API），本轮未改动依赖版本，当前保持 eframe/egui 0.31 且全部门禁全绿，便于升级归因。
- 验证：`cargo fmt --all`、`cargo clippy --workspace --all-targets --all-features -- -D warnings`、`cargo test --workspace --all-features`（205 项全绿）、`cargo build --workspace --all-features`；字库引导弹窗、左侧字库目录按钮未在窗口内手动点按目检（逻辑单测 + 编译覆盖）。

## 6. 剩余工作

1. 实机/实串口复测 `wm send` 与 GUI 串口连接（含固件自动识别）的四固件握手（PTY 回环已通过，见 `serial-verification.md`）。
2. PDF 导入（`wm-vector`）。
3. 誊写模板背景图渲染。
4. GUI 内手动冒烟：P3（保存→关闭→重新打开、杀进程后恢复提示、关闭前三选一）、P4（3000 笔画缩放平移流畅度、回放拖动/暂停、模拟叠层）、P5（字库引导弹窗与记住路径、无字库提示）。
5. Windows 中文环境确认系统字体加载与真实串口枚举（COM 口）。
6. egui/eframe 0.31 → 0.38.1 升级（独立窗口期，先打 tag / 单独分支）。
7. 系统级安装包（Windows MSI、Linux deb/AppImage、macOS app/dmg）与 release 工作流首跑验证；有授权素材后把 `tests/fixtures/` 的合成 Office/矢量样例替换为真实业务样例。