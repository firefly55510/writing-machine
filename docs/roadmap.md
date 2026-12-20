# 实施路线图

总原则：每个里程碑结束都产出**可运行的二进制**和**可回归的测试**，按垂直切片推进，避免「全部重写完才第一次跑」。

> 进度说明（2026-12-20）：M0–M5 主线已完成——文字/字库/格子/表格/誊写模板排版、图像四模式（边缘/细化/波浪/扫描线）、
> SVG/DXF 矢量导入、DOCX/XLSX 红字抽取、四方言 G-code、预览、仿真器与 PTY 回环串口验证、CLI 与十标签页深色主题 GUI。
> `cargo test --workspace` 133 项单测全绿，`wm selfcheck` 20 项全 `[ok]`，`tools/serial_verify.sh` 四固件握手全通过。
> 各 crate 逐项状态、与 Java 对齐细节及剩余缺口见 `docs/implementation-status.md`，串口验证见 `docs/serial-verification.md`。
> 下文各里程碑的原始条目保留为验收基线。

## M0 — 框架与骨架（✅ 已完成）

- 工作区 15 个 crate、依赖方向与 `wm-core` 领域模型。
- 设计文档：架构、模块映射、协议、路线图。
- 验收：`cargo check --workspace` 通过；`wm version` 可运行；`wm-core` / `wm-gcode` 最小单测通过。
- 说明：最初在无 Rust 工具链的机器上落盘，后续已在 rustc 1.100.1 下编译验证并完成 M1–M3 主线。

## M1 — 无界面最小闭环：文字 → G-code（Grbl）（✅ 已完成）

| 内容 | 说明 |
| --- | --- |
| `wm-storage` | `default.properties` 兼容解析（33 项）、`settings.json` 读写、数据目录解析 |
| `wm-font` | `.gfont` zip 解析器；90 个随包字库全量加载断言；字形轮廓 → `Polyline` |
| `wm-layout::text` | 文本/字库排版、页面模板、分页 → `Artwork` |
| `wm-gcode` | `Toolpath` 规划；`GrblDialect`；`JobScript` 起止代码 |
| `wm-cli` | `wm gcode` / `wm render` / `wm version` / `wm selfcheck` |
| 验收 | 对样例文本 + 字库 + 配置输出 G-code 与原 Java 生成器逐字节一致（或差异有记录）；`render` 产出可读 PNG |

## M2 — 机器层：串口驱动与假硬件（✅ 已完成；PTY 回环串口验证通过，实机待复测）

| 内容 | 说明 |
| --- | --- |
| `wm-machine` | `Transport`（`SerialTransport` + `MockTransport`）、`GrblDriver` 状态机、行泵、取消/暂停 |
| 协议仿真 | `GrblSim` / `MarlinSim` / `EbbSim` / `KatSim`；`wm-machine::testing` 公开 |
| 方言补全 | `MarlinDialect`、`EbbDialect`（步数/时长算式复刻）、`KatDialect` |
| `wm-app` | `MachineService`：连接/断开/点动/回零/下发作业，事件扇出 |
| 验收 | 假硬件回环跑通：握手 → 设置同步 → 回零 → 点动 → 抬落笔 → 整份作业完成；`Resend`/`error`/超时/取消路径均有测试 |

## M3 — 桌面 GUI 与核心标签页（✅ 已完成：十标签页 + 深色主题 + 多页预览 + 机器面板）

| 内容 | 说明 |
| --- | --- |
| `wm-gui` 主壳 | eframe 窗口：菜单、处理标签页栏、参数面板、画布、机器面板、状态栏、命令控制台 |
| 预览 | `wm-render`：`tiny-skia` 栅格、分页、缩放平移；`lyon` 路径缓存（二期优化） |
| 标签页 | 文字（Note）、字库排版（k）、网格（Grid） |
| 机器面板 | 连接/端口/固件选择、坐标显示、点动、回零、抬落笔、命令输入、进度与告警 |
| 模板/设置 | 页面模板保存/删除、软件设置、机器设置、坐标系对话框 |
| 验收 | 从打开文本到下发到仿真器全流程可在 GUI 内完成；与 Java 版排版结果截图比对 |

## M4 — 图像与矢量输入（✅ 已完成；PDF 导入待定）

| 内容 | 说明 |
| --- | --- |
| `wm-vector` | SVG / DXF 解析与归一化；路径简化/曲线拟合参数 |
| `wm-raster` | 图像导入、边缘（Edge）、细化（Thinning）、波浪线（Squiggle）、扫描线（Lines） |
| 矢量化 | 位图转矢量（纯 Rust 或 `vtracer` 类库）替代随包 `potrace.exe` |
| 验收 | 每种模式在语料集上产出 `Artwork`，与原程序轨迹可视化对比；大图（`maxImageSize=4000`）性能达标 |

## M5 — 文档与表格（✅ 已完成）

| 内容 | 说明 |
| --- | --- |
| `wm-doc::docx` | DOCX 段落/表格抽取，保留样式语义够用于排版 |
| `wm-doc::xlsx` | XLSX 读取、红字规则、单元格布局 |
| `wm-layout::table` | 表格排版、模板 JSON 存取、背景透明度 |
| 验收 | 样例 DOCX/XLSX 的排版结果与 Java 版一致 |

## M6 — 工具、云端与发布（🟡 仅完成 `wm-storage::legacy` 旧数据读取/迁移）

| 内容 | 说明 |
| --- | --- |
| 工具 | `wm fonts convert`（shptool / gfonttool / oldtool）、传动计算工具 |
| 云端（可选 feature） | `wm-cloud`：`/kvenjoyweb/drawsoftdo`、OSS 临时凭证、云端字体；默认关闭 |
| 迁移 | `wm-storage::legacy` 导入 `~/.KenjoyDraw`；设置导出/导入 zip |
| 打包 | Windows MSI/portable、Linux AppImage/deb、macOS app；自动更新（可选） |
| 验收 | 三平台构建产物可独立运行；`selfcheck` 全绿；实机冒烟（Grbl 至少一种机型） |

## 优先级与依赖

```
M0 ─▶ M1 ─▶ M2 ─▶ M3 ─┬─▶ M4 ─┐
                       └─▶ M5 ─┴─▶ M6
```

M1 的 `wm-font` 与 `wm-geometry` 是全局关键路径；M2 的协议仿真器是后续所有硬件相关工作的安全网。

## 开放问题（待决策）

1. **授权体系**：新框架默认不带授权校验；若需商业分发，授权策略与实现另行立项（见架构 §1.2）。
2. **原生依赖**：PDF 渲染（EdgeTab 的 PDF 页）是否引入 `pdfium` 这类 C 依赖，或先用纯 Rust 文本/矢量抽取覆盖。
3. **TTF 支持**：是否在 `.gfont` 之外直接支持系统 TTF/OTF 轮廓（`ttf-parser`/`swash`），作为新能力而非兼容项。
4. **旧数据双轨**：默认迁移到新目录，还是提供「兼容模式」直接读写 `~/.KenjoyDraw`（互操作 vs 安全）。
5. **GUI 框架**：保持 `egui`，或待界面复杂（多文档、停靠面板）时评估 `iced` / 接入 `egui_dock`。
6. **非 Windows 平台**：Linux/macOS 是否需要支持全部四类固件（串口路径、权限、端口枚举差异）。
