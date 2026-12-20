//! 跨 crate 的通用错误类型。

/// 库级通用错误；各 crate 可定义更细的错误并 `#[from]` 转换到本类型。
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O 错误: {0}")]
    Io(#[from] std::io::Error),

    #[error("不支持的文件格式: {0}")]
    UnsupportedFormat(String),

    #[error("数据无效: {0}")]
    InvalidData(String),

    #[error("任务已取消")]
    Cancelled,

    #[error("机器错误: {0}")]
    Machine(String),

    #[error("存储错误: {0}")]
    Storage(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
