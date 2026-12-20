//! 用户数据目录下的 JSON 文件存储。

use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;
use wm_core::{Error, Result};

/// 以文件为单位的 JSON 存储（每个逻辑对象一个 `<name>.json`）。
#[derive(Debug, Clone)]
pub struct JsonStore {
    root: PathBuf,
}

impl JsonStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path_for(&self, name: &str) -> PathBuf {
        self.root.join(format!("{name}.json"))
    }

    /// 读取；文件不存在返回 `Ok(None)`，解析失败返回 `Error::Storage`。
    pub fn load<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>> {
        let path = self.path_for(name);
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .map(Some)
                .map_err(|err| Error::Storage(format!("{}: {err}", path.display()))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(Error::Io(err)),
        }
    }

    /// 原子写入：先写临时文件再替换目标文件。
    pub fn save<T: Serialize>(&self, name: &str, value: &T) -> Result<()> {
        std::fs::create_dir_all(&self.root)?;
        let path = self.path_for(name);
        let tmp = path.with_extension("json.tmp");
        let data = serde_json::to_vec_pretty(value)
            .map_err(|err| Error::Storage(format!("{}: {err}", path.display())))?;
        std::fs::write(&tmp, data)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}
