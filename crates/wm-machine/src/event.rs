//! 机器事件：`EventSink` 是驱动向应用层上报的唯一出口。

use tokio::sync::mpsc::UnboundedSender;
use wm_core::{Firmware, Point};

/// 作业执行结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobOutcome {
    Completed,
    Cancelled,
    /// 作业中途失败（设备错误 / 超时 / IO）。
    Failed,
}

/// 机器/协议事件（替代原 `FirmwareEvent*` 与命令日志事件）。
#[derive(Debug, Clone, PartialEq)]
pub enum MachineEvent {
    Connected {
        firmware: Firmware,
        version: Option<String>,
    },
    Disconnected,
    /// 发往设备的原始行（命令控制台显示为 `>>> ...`）。
    CommandSent(String),
    /// 设备返回的原始行（`<<< ...`）。
    Response(String),
    Ok,
    Error(String),
    Resend(u32),
    Status {
        state: String,
        position: Option<Point>,
    },
    Info(String),
    Progress {
        sent: usize,
        total: usize,
    },
    JobFinished(JobOutcome),
}

/// 事件上报通道。
pub type EventSink = UnboundedSender<MachineEvent>;
