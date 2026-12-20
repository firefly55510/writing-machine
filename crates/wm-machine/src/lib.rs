//! `wm-machine`：传输、固件驱动状态机、作业流式下发与事件（替代原 `machine.*`）。
#![forbid(unsafe_code)]

pub mod driver;
pub mod event;
pub mod testing;
pub mod transport;

pub use driver::{
    DeviceDriver, DriverState, FirmwareDriver, FirmwareInfo, MachineError, MAX_RESENDS,
};
pub use event::{EventSink, JobOutcome, MachineEvent};
pub use testing::{DeviceSim, EbbSim, Fault, GrblSim, KatSim, MarlinSim, MockTransport};
#[cfg(feature = "serial")]
pub use transport::SerialTransport;
pub use transport::Transport;
