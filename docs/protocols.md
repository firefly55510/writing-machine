# 设备协议与机器控制层设计

依据：`kuixian-engraving/src/core/java/com/kenjoy/kenjoycnc/machine/`（`c.java` 固件抽象、`d.java` 代码生成接口、
`ebb/grbl/marlin/kat` 子包）。本文件锁定框架侧抽象，并记录需要与原实现对齐的协议细节。**凡标注「待核对」的条目，
移植时以对应 Java 源文件为准并补充 golden 用例。**

> 实现说明（2026-12-20）：Grbl / Marlin / K_AT / EBB 四方言的命令构造与响应解析已在 `crates/wm-gcode/src/dialect.rs` 实现并由 14 项单测锁定；
> 与下表速览存在出入之处（如 EBB 握手实际发送 `V`）及驱动状态机细节以 `implementation-status.md` §3.3–3.4 为准，接实机后再做最终核对。


## 1. 四类固件速览

| 项 | Grbl | Marlin | EBB | K_AT |
| --- | --- | --- | --- | --- |
| 定位 | 通用 CNC/激光/写字机 | 3D 打印机主板 | EiBotBoard（AxiDraw 系） | 奎享自动换纸写字机 |
| 行结束 | `\r\n` | `\n` | `\r\n` | 同 Marlin |
| 握手/识别 | 读开机横幅 `Grbl x.y`（正则取版本）；`j()` 先发字节 24 软复位；随后 `$$` 拉设置 | 发 `M115`；响应含 `Marlin` / `echo:Marlin` / `FIRMWARE_NAME:Marlin`；版本正则 `x.y.z` | 发 `R`；响应 `EBB ... Version ...`（正则 `EBB.*?(Version.*)`）；设置同步时按机型发 `V` 或 `VV` | 同 Marlin，识别条件为响应含 `K_AT` |
| 就绪 | `ok` | `ok`；`Resend: N` 重发 | `OK` | `ok` |
| 状态 | `<Idle|Run|...>` 状态报告，`[|,]` 分割取首字段 | 无统一状态行 | `QS` 等查询（待核对） | `paper ready`；`Error:` → 纸张/传感器告警 |
| 设置读取 | `$$` 返回 `$N=value (注释)`，正则为每条设置 | `echo:` 行的 `M92/M203/M201` 参数解析 | 无（本地保存，写入时 `SC`） | 同 Marlin |
| 笔控 | `Type::{Servo, Stepper, Laser, Servo_bachin}` 见 §2 | `Type::{Servo, Stepper, EStepper, Fan}` 见 §3 | `SP,1` 抬 / `SP,0` 落 | `G1G90 E0.2/6 F4000` |
| 自定义起止 | `JobScript.start_gcode` / `end_gcode` | 同 | 同 | 同 |

## 2. Grbl 命令构造（源自 `machine/grbl/a.java`、`b.java`、`GrblSettings.java`）

- 程序开始：`startGcode` → `G21` → `G90` → `F{feed_rate}` → 抬笔。
- 程序结束：抬笔 → 落笔延时（`G4 P{delay}`，若 `tool_on_delay>0`）→ `G4 P{delay}`（若 `tool_off_delay>0`）→ `endGcode`。
- 空移/走线（`a(StringBuffer, x, y, jog)`）：`G0 X{x}Y{y}F{jog_speed}` 或 `G1 X{x}Y{y}F{feed_rate}`，坐标 `#0.000` 三位小数。
- 笔控（`b(boolean up)`）按 `GrblSettings.type`：
  - `Stepper`：`G1G90 Z{zOff|zOn}F{zSpeed}`
  - `Laser`：抬 `M5`，落 `M3S{laserS}`
  - `Servo` / `Servo_bachin`：`M3S{penUpPos}` / `M3S{penDownPos}`（`$6` 为 `ecoServo` 开关，`readFromMachine` 遇到 `$83` 时判定为 `Servo_bachin`）
  - > 精确的 `case` → `Type` 映射以 `grbl/b.java` 的 `r()` 查表为准（反编译静态数组，待用测试锁定）。
- 回原点：`G90G0 X0Y0`（`b()`）。
- 点动：固件 ≥ 1.1 用 `$J=G21G91 X{dx}Y{dy}Z{dz}F{feed}`；更老版本降级为 `G21G91 X..Y..`（`a(x,y,z,f)`）。
- 写设置（`applyToMachine`）：`$30={penUpPos}`、`$31={penDownPos}`、`$6={ecoServo?0:1}`；`$SLP` 休眠。
- 状态：`<...>` 行首字段映射为中文状态（`Alarm/Idle/Sleep/Run/Home/Jog`）；`error:N` 映射错误文案。
- 状态轮询线程：500ms 节拍，按计数周期发送 `?`（`grbl/b.java#k()` + `grbl/c.java`），轮询到 `Setting` 应答解析入 `GrblSettings.kv`。

## 3. Marlin / KAT 命令构造（源自 `machine/marlin/a.java`、`b.java`、`kat/b.java`）

- 握手：`M115`；`echo:` 行交给 `MarlinSettings.parseSettings()`（正则 `M(\d+) X.. Y.. Z.. E..` 提取步进/速度/加速度）。
- 程序开始：`startGcode` → `G21` → `G90` → `firmware.b()`（`b()` 返回点动归位类指令，Marlin 为 `G0 X0Y0F{jogSpeed}`）。
- 程序结束：抬笔 → 延时（`G4 P{ms}`）→ `b()` → `endGcode`。
- 笔控（`b(boolean up)`）按 `MarlinSettings.type`：
  - `Servo`：`M280 P0 S{penUpPos|penDownPos}`
  - `Stepper`：`G1G90 Z{penUpMM|penDownMM}F{zSpeed}`
  - `EStepper`：`G1G90 E{penUpMM|penDownMM}F{zSpeed}`
  - `Fan`：抬 `M107`，落 `M106 S{fanSpeed}`
- 点动：`G91` 后 `G0 X{dx}Y{dy}F{feed}`。
- 重发：`Resend: N` → `MachineEvent::Resend`，由流控回退对应行；默认逐行 `ok` 流控。
- SD 卡：`Begin file list` / `End file list` 之间为文件列表，`File deleted` 等事件（Marlin SD 面板）。
- **KAT 覆盖**：检测 `K_AT`；笔控固定 `G1G90 E0.2 F4000`（抬）/ `G1G90 E6 F4000`（落）；收到 `paper ready` 发事件；`Error:` 触发缺纸/传感器告警提示；换纸相关动作 `G0 Y420 F8000` / `G0 X290 F3000`。

## 4. EBB 命令构造（源自 `machine/ebb/a.java`、`b.java`、`EbbSettings.java`）

- 程序开始：`startGcode`；结束：先抬笔，再空移到累计坐标取反处（`XM`），再 `endGcode`。
- 笔控：落 `SP,0,{toolOnDelay_ms}`，抬 `SP,1,{toolOffDelay_ms}`。
- 移动：每一步由 `ebb.b.a(dx, dy, speed, mode, fracErr, outSteps)` 生成：
  - `dx_mm * mm_to_steps` 取整，**保留小数步累积**（`fracErr` 跨步累加，避免长距离漂移）；
  - 速度换算 `v = speed/60 * mm_to_steps`，上限 25000 步/秒；
  - 时长 `dur_ms = round(max(|dx_steps|, |dy_steps|) / v * 1000)`，下限 1ms；
  - 输出 `XM,{dur_ms},{dx_steps},{dy_steps}`；
  - 固件应答里的时长字段被用作节流依据（`ebb.b.c(String)` 返回 `SP` 第三字段或 `XM` 第二字段）。
- 设置：`SC,4,penUpPos`、`SC,5,penDownPos`、`SC,11,penUpSpeed`、`SC,12,penDownSpeed`、`V`（或熊仔书法家 `VV`）。
- 其他：`R` 复位；`e()` 发 `EM,0,0`、`S2,0,4`；点动由累计坐标 `h/i` 取反生成 `XM`。
- 参数：`mm_to_steps`、`max_pen_speed`、`max_pen_value`、`servo_speed`。

## 5. 框架抽象（Rust）

```
Transport（tokio-serial / MockTransport / 可选 TCP）
   │  write_line / read_line
   ▼
FirmwareDriver  ←─ 状态机：Disconnected → Handshaking → Ready → Running → Ready
   │  持有 Dialect、Transport、PenConfig、LinePump
   ├─ run_job(&Toolpath)：逐 Action 调 Dialect → CommandStream → LinePump（流控）→ Transport
   ├─ jog/home/send_raw/apply_settings
   └─ EventSink：Connected / Response / Status / Resend / Error / Progress / JobFinished
```

### 5.1 分层

| 层 | 类型 | 是否 I/O | 测试方式 |
| --- | --- | --- | --- |
| 方言 | `wm_gcode::dialect::{GrblDialect, MarlinDialect, EbbDialect, KatDialect}` | 否 | 输入 `Action`/`MachineProfile`，断言命令字符串；输入响应行，断言 `DeviceResponse` |
| 作业流 | `wm_gcode::job::{Action, Toolpath, plan}` | 否 | 对 `Artwork` 快照断言动作序列 |
| 传输 | `wm_machine::transport::{Transport, SerialTransport, MockTransport}` | 是 | 内存回环 |
| 驱动 | `wm_machine::driver::{GrblDriver, MarlinDriver, EbbDriver, KatDriver}` | 是 | `MockTransport` + 协议仿真器（`wm-machine::testing`） |
| 编排 | `wm_app::machine::{MachineService, JobHandle}` | 是 | 假硬件端到端（沿用现有 COM7↔COM8 场景） |

### 5.2 驱动状态机

```
Idle ──connect()──▶ Opening ──port ok──▶ Handshaking ──banner/ok──▶ Ready
                                               │ 超时/错误                │
                                               ▼                         ├─ run_job ─▶ Running（流控中）
                                            Failed ◀───── error/alarm ────┘                │
                                                                                          ├─ 完成 ─▶ Ready
                                                                                          └─ cancel ─▶ Stopping ─▶ Ready
```

- 连接超时、握手超时、行应答超时均可配置（默认建议：打开 3s、握手 5s、单行 5s）。
- `GrblDriver` 连接后发软复位字节（0x18）并等待横幅；`MarlinDriver` 发 `M115`；`EbbDriver` 发 `R`；`KatDriver` 复用 Marlin 并加 `K_AT` 判定。
- 任何 I/O 错误 → `Failed` 并发 `MachineEvent::Error`，上层可发起重连。

### 5.3 行泵（流控）

- **AckPerLine（v1）**：发送一行 → 等待 `Ok`（或 `Status`/`Info` 等非阻断行）→ 发下一行；`Error` → 中止并上报；`Resend(n)` → 回退到第 n 行重发（Marlin）。
- **EbbPacing**：EBB 无逐行 `ok` 概念时（`OK` 仅表示语法接收），按应答返回的时长为待发队列节流，保持固件运动队列不溢出。
- **CharacterCounting（v2）**：Grbl ≥1.1 按 RX 缓冲预算批发送，提高高波特率下的吞吐。
- 暂停/停止：`JobCommand::Cancel` 触发 `CancellationToken`；驱动在安全点停止发送并下发固件级 stop（Grbl 软复位 / EBB `ES` 等，按固件实现）。
- 单步模式：`settings.single_step_command` → 每行后等待显式 `Continue` 再发下一行（对应原 `singleStep`）。

### 5.4 设置同步（`apply_settings`）

| 固件 | 同步命令 | 说明 |
| --- | --- | --- |
| Grbl | `$30=..`、`$31=..`、`$6=..` | 仅固件 ≥1.1 且非步进笔控时执行（对应 `GrblSettings.applyToMachine`） |
| Marlin | 无（空实现，原样保留语义） | 仅使用本地参数生成笔控指令 |
| EBB | `SC,4/5/11/12` + `V`/`VV` | 对应 `EbbSettings.applyToMachine` |
| KAT | 继承 Marlin（空实现） | — |

## 6. 事件模型

```rust
pub enum MachineEvent {
    Connected { firmware: Firmware, version: Option<String> },
    Disconnected,
    CommandSent(String),                  // ">>> ..."
    Response(String),                     // "<<< ..."
    Ok,
    Error(String),                        // 固件 error:N / Error: / I/O
    Resend(u32),
    Status { state: String, position: Option<Point> },
    Info(String),
    Progress { sent: usize, total: usize },
    JobFinished(JobOutcome),
}
```

- 命令控制台 = 订阅 `CommandSent`/`Response` 的视图（对应原 `machine.a` 的“命令”窗口）。
- 状态栏 = `Connected`/`Status`/`Progress` 的视图。
- 上报通道：`tokio::sync::mpsc::UnboundedSender<MachineEvent>`，由 `wm-app` 统一扇出到 GUI 与日志。

## 7. 测试用仿真器

`wm-machine::testing` 提供按脚本应答的 `MockTransport`：

- `GrblSim`：首行 `Grbl 1.1h`，`$$` 输出设置表，`?` 输出 `<Idle|MPos:0,0,0>`，每条命令回 `ok`，可注入 `error:2`。
- `MarlinSim`：`M115` 回 `FIRMWARE_NAME:Marlin 2.0`，`echo:` 设置行，可注入 `Resend: N` 验证回退。
- `EbbSim`：`V`/`R` 回 `OK`/版本串，`XM`/`SP` 回带时长的应答，校验步数/时长算式。
- `KatSim`：Marlin 基础 + `K_AT`、`paper ready`、`Error:`。
- 端到端：把仿真器挂到「假硬件」USB 串口对（沿用现有 `COM7 ↔ COM8` 场景的等价内存实现），跑通 `握手 → 设置 → 回零 → 点动 → 抬落笔 → 完整作业`。

## 8. 待办核对清单（移植前必须锁定的细节）

- [ ] Grbl：`r()` 类型查表与 `ecoServo` 的完整判定分支；`j()` 软复位后等待的横幅匹配；`?` 轮询周期的确切计数逻辑。
- [ ] Marlin：SD 卡指令集（`M20/M21/M23/M24/M27/M28/M29/M30` 等）与文件面板交互流程。
- [ ] EBB：`SP`/`XM`/`QS`/`ES` 各应答格式与错误码；`V` 与 `VV` 的选择条件（`c.c == "xiongzai"` 来源）。
- [ ] KAT：换纸流程触发的全部动作与纸张事件名称。
- [ ] 各固件的连接失败/断开清理步骤（复位命令、监听线程退出）。
