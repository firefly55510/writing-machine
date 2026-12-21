# 串口与四固件握手时序验证

## 验证范围与诚实声明

**本次验证没有连接真实写字机硬件。** 验证对象是 `wm-machine` 的**真实串口代码路径**
（`SerialTransport`，基于 `tokio-serial`，需 `--features serial` 构建）与四种固件方言的
**握手时序与逐行应答逻辑**。设备侧用 Python 伪终端（PTY）仿真器代替实机：

- 主机侧：`wm send <file.gcode> --port /dev/pts/N --firmware <fw>`，走与实机完全相同的
  `SerialTransport::open` → `DeviceDriver::connect_device`（握手）→ 逐行 `send_raw` 路径。
- 设备侧：`tools/pty_device.py` 在 PTY 主端按各固件协议应答（横幅、`ok`/`OK`、设置回显）。

PTY 回环能验证：串口打开/读写、字节级软复位（Grbl `0x18`）、行结束符、握手命令顺序、
版本解析、设置写入、整程序逐行流控与应答配对。**不能**验证：真实电气时序、机械运动、
笔压/舵机物理行为、长时稳定性。这些仍需实机复测。

## 复现方法

```bash
cargo build -p wm-cli --features serial
tools/serial_verify.sh /path/to/gcodeFonts
```

脚本对每个固件：生成一段中文多行 G-code（楷体「中文书写机器」），启动 PTY 设备，
经真实串口下发，统计「发送命令数 / 收到应答数」是否相等且退出码为 0。

## 握手时序（PTY 日志摘录）

| 固件 | 复位 | 握手命令 | 设备应答 | 版本解析 | 设置写入 |
| --- | --- | --- | --- | --- | --- |
| Grbl | 写 `0x18` | `$$` | `Grbl 1.1f ['$' for help]` → `$0/$30/$31/$6` → `ok` | `1.1f` | `$30/$31/$6` |
| Marlin | 无 | `M115` | `FIRMWARE_NAME:Marlin 2.0.9 …` → `ok` | `2.0.9` | 无（运动指令） |
| KAT | 无 | `M115` | `FIRMWARE_NAME:Marlin 2.0.9 K_AT paper-writer` → `ok` | `2.0.9` | `M998` 出纸 |
| EBB | 无 | `V` | `EBB Version 3.0.2` → `OK` | `3.0.2` | `SC,4/5/11/12` |

Grbl 时序日志（时间戳，秒）：

```
HOST-> [0x18 soft-reset]
DEV->  Grbl 1.1f ['$' for help]
HOST-> $$
DEV->  $0=10 / $30=12000 / $31=18000 / $6=1 / ok
HOST-> $30=… / $31=… / $6=…   （apply_settings）
DEV->  ok …
```

## 结果（2026-12-20，vm Linux + PTY 回环）

| 固件 | 程序行数 | 发送命令 | 收到应答 | 退出码 | 结论 |
| --- | --- | --- | --- | --- | --- |
| grbl | 297 | 301 | 301 | 0 | 通过 |
| marlin | 296 | 297 | 297 | 0 | 通过 |
| kat | 294 | 295 | 295 | 0 | 通过 |
| ebb | 293 | 298 | 298 | 0 | 通过 |

发送命令数 = 程序行数 + 握手/设置命令；每条命令均收到对应 `ok`/`OK`，无丢包、无超时。
另有内置协议仿真器自检（`wm selfcheck` 的 `sim:grbl/marlin/kat/ebb`）覆盖重发、超时、
故障注入等异常路径，与 PTY 回环互补。

## Windows 假硬件验证（com0com COM7↔COM8，2026-12-20）

在 Windows 上用 `kuixian\tool` 目录的 **KuixianFakeHardware.exe**（.NET 假硬件）+
**com0com** 虚拟串口对（`CNCA0=COM7` ↔ `CNCB0=COM8`，115200）做了更接近实机的验证：
假硬件在 COM8 按 Grbl 1.1h / Marlin 2.0.9 / EBB 协议解析每条指令、维护逻辑坐标并应答，
同时写 `session_*.log` 与 `gcode_*.csv`。Rust 侧在 Windows 重新构建
（`cargo build -p wm-cli --features serial`，rustc 1.100.1），`wm send … --port COM7`
走与实机相同的 `SerialTransport`（tokio-serial Windows 后端）路径。

| 固件 | 假硬件模式 | 发送命令 | 收到 ok/OK | error/Resend | 退出码 | 结论 |
| --- | --- | --- | --- | --- | --- | --- |
| grbl | Grbl 1.1h | 423 | 423 | 0 | 0 | 通过 |
| marlin | Marlin 2.0.9 | 419 | 419 | 0 | 0 | 通过 |
| ebb | EBB | 420 | 420 | 0 | 0 | 通过 |
| kat | Marlin 2.0.9（KAT 为 Marlin 系） | 295 | 295 | 0 | 0 | 通过 |

设备侧 `gcode_*.csv` 独立确认：Grbl 423 条 `OK`、EBB 420 条 `OK`、Marlin 418 条 `OK`
（另 1 条为 `M115` 固件识别行，非 `OK`，属正常）。

Grbl 握手时序（假硬件 `session_*.log` 摘录，含耗时）：

```
RX <0x18>            → TX Grbl 1.1h ['$' for help]      (19.7ms, BANNER)
RX $$                → TX $0…$132（34 项）+ ok           (115.2ms)
RX $30=50            → TX ok   （软件识别为抬笔 penUpPos）
RX $31=0             → TX ok   （软件识别为落笔 penDownPos）
RX $6=1              → TX ok   （舵机 eco 模式）
RX G21 / G90 / …     → TX ok   （逐条运动指令）
```

假硬件工具自带三固件自测（`scripts\test-fake-hardware.ps1`）：**PASS=23，FAIL=0**。
日志位于 `kuixian\tool\logs\wm-verify\`（`send_*.out` 为主机侧、`fh_*\` 为设备侧）。

> 说明：假硬件只做协议级/逻辑级模拟（解析、坐标、应答），不做真实加减速与机械时序；
> 电气特性、笔压/舵机物理行为与长时稳定性仍需实机复测。

## 实机复测建议

1. Windows：`cargo build -p wm-cli --features serial`，`wm send job.gcode --port COM7 --firmware grbl --baud 115200`。
2. 先用 `wm sim` 核对命令文本，再短程序试写，确认笔起落与坐标方向。
3. 逐固件核对 `default.properties` 的 `pen_up_pos/pen_down_pos/servo_speed` 与机械行程。

## GUI 串口连接与固件自动识别（2026-12-21，P2）

`wm-gui`（默认启用 `serial` feature）机器面板的「串口设备」模式复用同一条 `SerialTransport`
路径，流程为：`ConnectTarget::Serial { port, baud, firmware }` → `wm-app::device::prepare_connect`
（打开串口；打开失败映射为「打开串口 COMx 失败: …」并恢复界面）→ `ConnectRequest::connect`
（后台任务内握手）→ 成功后 `DeviceSession` 归还 `AppService`，并把实际 `name / port / baud / firmware`
回写 `workspace.profile`。

固件选择「自动识别」时（`firmware: None`）按以下顺序探测，仍失败则提示「无法自动识别固件，请手动选择固件类型」：

1. 写 `0x18` 软复位，最多读 4 行 / 每行 600ms，匹配 `Grbl`、`EBB`、`K_AT`、`FIRMWARE_NAME`/`echo:Marlin` 横幅；
2. 写 `V` 读 EBB 版本行（同样按真实横幅判定类型，延迟到达的 Grbl 横幅不会被误判成 EBB）；
3. 写 `M115` 找 `FIRMWARE_NAME:` 并在 `ok` 处结束（KAT 与 Marlin 同方言，自动识别归为 Marlin；需要 KAT 专有行为时在界面手动选择）。

识别成功后按实际固件重建默认档案（如 EBB 的 `pen_up_pos/pen_down_pos = 12000/18000`），同时保留端口、
波特率、用户速度/延时与安全限位（`MachineLimits`）设置。

**验证状态**：`wm-app::device` 单测覆盖了延迟 Grbl 横幅不被误判为 EBB、自动识别后按新固件重建档案
并保留限位/端口/速率；`wm-app` 单测覆盖不存在端口的报错文案（`打开串口`）；GUI 面板逻辑经编译与
`cargo clippy -D warnings` 验证。**GUI 串口面板与自动识别尚未在真实硬件或 com0com 假硬件上做界面级
点击冒烟**，实机复测时按上面流程接 `COMx` 逐固件确认一次即可。