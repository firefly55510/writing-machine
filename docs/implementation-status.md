# 实现状态（M0–M5 主线 + GUI + 串口验证）

> 更新：2026-12-21。本文件记录各 crate 的真实实现进度、与 Java 原版对齐时确认的细节与差异、测试/冒烟结果和剩余缺口；
> 设计基线见 `architecture.md` / `protocols.md` / `module-mapping.md`，里程碑划分见 `roadmap.md`，串口验证见 `serial-verification.md`。

## 1. 总览

| Crate | 状态 | 单测 | 说明 |
| --- | --- | --- | --- |
| `wm-core` | ✅ 完成 | 2 | 领域模型、`AppSettings` / `MachineProfile`、四方言/原点/坐标变换、`Artwork`；新增 `MachineLimits`（工作区域/速度/功率上限，旧 JSON 缺省回落未配置），`TextParams` 增首行/悬挂缩进，`Align::Disperse`，Table/Grid/Edge/Thinning/Squiggle/Lines 参数对齐 Java 滑块默认位 |
| `wm-geometry` | ✅ 完成 | 9 | `BBox`、RDP 简化、`smooth`/`resample`/`split_where`/`dedup`；新增 `scanlines`（蛇形扫描线）与 `fill_polylines_evenodd` |
| `wm-font` | ✅ 完成 | 6 | `.gfont` v1–v5（v5 TEA 解密、zip 字形）、笔位度量、`Gfont::from_glyphs` |
| `wm-storage` | ✅ 完成 | 6 | `default.properties` 全键、`settings.json`、legacy 迁移；`MachineProfile` 兼容缺少 `limits` 的旧 JSON |
| `wm-gcode` | ✅ 完成 | 31 | `plan` + 四方言 `Dialect` + `emit_program` + 响应解析；新增 `validate` 作业预检（坐标有限性/越界/速度/激光功率/固件-笔控兼容性 + 笔画/距离/耗时统计） |
| `wm-machine` | ✅ 完成（PTY 回环验证） | 16 | `Transport`（+ `serial` feature 的 `SerialTransport`）、`DeviceDriver` 状态机、四仿真器 + `MockTransport`/`Fault`；串口经 PTY 回环验证四固件握手 |
| `wm-layout` | ✅ 完成 | 28 | `text`（折行/对齐/缩进/分页）、`grid`（每格一字+标点定位+行尾悬挂）、`table`（DOCX/XLSX/TSV→单元格+表格线）、`template`（誊写模板 JSON）；`LayoutService` 分派全部六变体 |
| `wm-render` | ✅ 完成 | 7 | `Viewport::fit`、`render_page_rgba/png`、`render_artwork_png`（tiny-skia） |
| `wm-app` | ✅ 完成 | 24 | `AppService`：排版/规划/导出/渲染/连机/下发/点动/回零/写设置；`device` 模块（`ConnectTarget` 仿真器/串口、固件自动识别、`DeviceSession`）、`worker` 模块（`PreviewWorker` 后台排版/分页渲染/G-code/PNG 导出）；`validate_current_job`、`send_job` 预检拦截、`send_last_job_confirmed` |
| `wm-cli` | ✅ 完成 | — | `version/help/fonts/gcode/render/sim/send/selfcheck`；按扩展名自动分派图像/矢量/文档，`--grid/--table/--image-mode/--vector/--template` |
| `wm-gui` | ✅ 十标签页 + 深色主题 + 薄壳后台任务 | — | eframe/egui 0.31：10 个处理标签页、字库下拉、多页预览、文件加载/拖拽、模板编辑；机器面板支持「仿真器 / 串口设备」（端口刷新/波特率/固件自动识别）、点动、彩色日志；中央「作业预检」卡片与告警确认框、安全限位编辑；排版/渲染/导出/设备操作全部走 `wm-app` 后台任务 |
| `wm-raster` | ✅ 完成（M4） | 17 | `decode`/`binary`/`box_blur`、Zhang–Suen 细化、骨架追踪、crack 边界轮廓、波浪线；`vectorize`/`vectorize_px`/`place_on_page`（image 0.25） |
| `wm-vector` | ✅ 完成（M4） | 11 | SVG（usvg 0.45 曲线展平、96dpi→mm）、DXF（LINE/LWPOLYLINE 含凸度/POLYLINE/CIRCLE/ARC/ELLIPSE/SPLINE/INSERT）；PDF 暂返回未支持 |
| `wm-doc` | ✅ 完成（M5） | 9 | DOCX（段落红字、表格 gridSpan/vMerge）、XLSX（红字、日期/百分比格式、合并区、行高列宽）；`extract_bytes`/`first_table_grid`/`first_sheet_grid`（zip 2 + roxmltree 0.20） |
| `wm-cloud` | ⬜ 可选 feature `cloud`（默认关） | — | 未实现 |

合计 **175** 个单元测试，`cargo test --workspace --all-features` 全绿。

## 2. 构建与测试

```bash
export PATH="$HOME/.cargo/bin:$PATH"        # 本机工具链 rustc 1.100.1，最低 Rust 1.82+
cd writing-machine
cargo test  --workspace --all-features      # 175 passed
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
- 中央：深色画布预览，多页翻页（上一页/下一页），笔画计数；预览下方「作业预检」卡片显示笔画数、绘制/空移距离、预计耗时与阻塞错误/告警列表。
- 右侧：连接方式切换（仿真器 / 串口设备）；串口设备支持端口下拉 + 刷新、常用波特率（115200/250000/9600/57600/230400）、固件下拉（自动识别/Grbl/Marlin/EBB/KAT），连接中显示 spinner 并禁用按钮，连接后显示固件与版本；下发作业在预检有阻塞错误时禁用并提示原因，仅有告警时弹出确认框；点动 X±/Y±/回零/写入机器设置、机器档案与安全限位编辑（笔控、激光功率、工作宽高、最大走线/点动速度、激光最大功率）、彩色命令日志；串口 I/O 失败（热拔出/掉线）时提示连接中断并降级为未连接。
- 排版/预览/分页渲染/导出/连接/点动/下发全部经 `wm-app` 的 `PreviewWorker` 与 `DeviceSession` 在后台执行，UI 线程不阻塞；过期预览结果按 generation 丢弃。
- 图像/矢量标签页支持路径加载与文件拖拽，加载后自动刷新预览；誊写模板支持多文本框增删与缩进编辑。
- 靛蓝深色主题（`apply_theme`），系统中文字体回退（msyh/simhei/NotoSansCJK/PingFang）。
- 已在 vm Xvfb + 软件 GL 下截图验证：文字/格子/实心图标签页、机器连接握手日志均正常渲染（P2 串口面板/预检卡片仅通过编译与逻辑单测验证，尚未截图目检）。

## 6. 剩余工作

1. 实机/实串口复测 `wm send` 与 GUI 串口连接（含固件自动识别）的四固件握手（PTY 回环已通过，见 `serial-verification.md`）。
2. PDF 导入（`wm-vector`）。
3. 誊写模板背景图渲染、GUI 缩放平移与进度条增强。
4. 项目文件 `.wmp`、自动保存与恢复、原生文件对话框（P3）。
5. 矢量交互画布与作业模拟回放（P4）。
6. Windows 中文环境确认系统字体加载与真实串口枚举（COM 口）。