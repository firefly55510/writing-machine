//! `wm-storage`：配置与持久化（替代原 `data.Storage`、`model.Settings`、`DefaultConfig`）。
//!
//! - `defaults`：内置默认值 + 兼容读取 `default.properties`。
//! - `store`：用户目录下的 JSON 文件存取（原子写入）。
//! - `legacy`：读取 `~/.KenjoyDraw/**/*.json` 并迁移。
#![forbid(unsafe_code)]

pub mod defaults;
pub mod legacy;
pub mod store;

pub use defaults::Defaults;
pub use store::JsonStore;
