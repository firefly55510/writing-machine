//! `wm-core`：全工作区共享的领域模型、设置类型、处理参数与错误定义。
//!
//! 本 crate 不依赖任何内部 crate；只被依赖，不被反向引用。
#![forbid(unsafe_code)]

pub mod artwork;
pub mod config;
pub mod error;
pub mod process;

pub use artwork::{Artwork, Page, Point, Polyline, Size, Stroke};
pub use config::{
    Align, AppSettings, CoordTransform, DrawQuality, Firmware, MachineLimits, MachineProfile,
    Origin, PenMode,
};
pub use error::{Error, Result};
pub use process::{
    EdgeParams, GridParams, ImageMode, ImageParams, LayoutEngine, LayoutParams, LinesParams,
    PageTemplate, ProcessContext, ScanMode, SourceInput, SquiggleParams, TableParams, TextParams,
    ThinningParams, VectorParams,
};
