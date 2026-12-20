//! 传输抽象：串口 / 内存回环，以及测试用仿真器。

use async_trait::async_trait;
use std::io;

/// 面向行的双向传输。
///
/// 实际实现：
/// - `SerialTransport`（可选 feature `serial`）：`tokio-serial` 的异步串口。
/// - `MockTransport`（见 [`crate::testing`]）：内存回环，配合协议仿真器使用。
#[async_trait]
pub trait Transport: Send + std::any::Any {
    /// 写入一行（驱动已附带行结束符）。
    async fn write_line(&mut self, line: &str) -> io::Result<()>;

    /// 读取一行（已去除行结束符）。
    async fn read_line(&mut self) -> io::Result<String>;

    /// 写入裸字节（Grbl 软复位 0x18、状态查询 `?` 等）。
    async fn write_bytes(&mut self, bytes: &[u8]) -> io::Result<()>;
}

#[cfg(feature = "serial")]
mod serial_impl {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// 真实串口传输。`baud` 常用 115200（Grbl / Marlin）。
    pub struct SerialTransport {
        stream: tokio_serial::SerialStream,
        buf: Vec<u8>,
    }

    impl SerialTransport {
        pub fn open(port: &str, baud: u32) -> io::Result<Self> {
            let builder = tokio_serial::new(port, baud);
            let stream = tokio_serial::SerialStream::open(&builder)
                .map_err(|e| io::Error::other(e.to_string()))?;
            Ok(Self {
                stream,
                buf: Vec::new(),
            })
        }

        /// 枚举系统串口名（Windows 为 `COM3` 等，Linux 为 `/dev/ttyUSB0` 等）。
        pub fn available_ports() -> io::Result<Vec<String>> {
            let ports =
                tokio_serial::available_ports().map_err(|e| io::Error::other(e.to_string()))?;
            Ok(ports.into_iter().map(|p| p.port_name).collect())
        }
    }

    #[async_trait]
    impl Transport for SerialTransport {
        async fn write_line(&mut self, line: &str) -> io::Result<()> {
            self.stream.write_all(line.as_bytes()).await?;
            self.stream.flush().await
        }

        async fn read_line(&mut self) -> io::Result<String> {
            loop {
                if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                    let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
                    line.pop();
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    return Ok(String::from_utf8_lossy(&line).into_owned());
                }
                let mut chunk = [0u8; 256];
                let n = self.stream.read(&mut chunk).await?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "串口已关闭"));
                }
                self.buf.extend_from_slice(&chunk[..n]);
            }
        }

        async fn write_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.stream.write_all(bytes).await?;
            self.stream.flush().await
        }
    }
}

#[cfg(feature = "serial")]
pub use serial_impl::SerialTransport;
