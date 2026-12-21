//! `wm-gcode`：Artwork → Toolpath 规划，以及各固件的文本指令方言。
//!
//! - `plan`：与设备无关的动作序列（PenUp / PenDown / Rapid / Linear）。
//! - `dialect`：命令构造与响应解析；导出文件与在线下发共用。
#![forbid(unsafe_code)]

pub mod dialect;
pub mod plan;
pub mod validate;

pub use dialect::{
    dialect_for, emit_program, DeviceResponse, Dialect, DialectConfig, EbbDialect, GrblDialect,
    MarlinDialect,
};
pub use plan::{page_action_ranges, plan, Action, PlanOptions, Toolpath};
pub use validate::{validate_job, IssueCode, JobStats, JobValidation, ValidationIssue};
