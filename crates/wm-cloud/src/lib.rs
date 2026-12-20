//! `wm-cloud`：可选云端能力（云端字体、检查更新、对象存储凭证），feature = `cloud`，默认关闭。
//!
//! 对应原 `HttpUtils`（`POST {host}/kvenjoyweb/drawsoftdo`，请求/响应 JSON 加解密）与 `BosUtils`（`act=4`
//! 申请 OSS 临时凭证）。默认不启用，不持久化明文凭证；实现前需完成合规评估（见架构 §1.2）。
#![forbid(unsafe_code)]

/// 云端客户端（feature = `cloud` 时实现）。
#[derive(Debug, Clone, Default)]
pub struct CloudClient {
    /// 服务地址，如 `https://kvenjoy.com`。
    pub host: Option<String>,
}
