//! 旧数据兼容：读取 `~/.KenjoyDraw` 下的 Gson JSON（M6）。
//!
//! 迁移策略：每个文件由 Gson camelCase 结构反序列化为对应的新类型，原样写入 `WritingMachine/`
//! （新格式与旧格式键名一致，均为 camelCase，无需额外版本标记）；原文件保留不动。
//! 兼容模式可直接把 `JsonStore` 根指向旧目录。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use wm_core::{AppSettings, Error, Firmware, MachineProfile, Result};

/// 旧目录下的设置文件名。
pub const LEGACY_SETTINGS_FILE: &str = "settings.json";

/// 旧版 `MachineData` JSON 的宽松映射（字段名对齐 Gson 输出）。
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LegacyMachineData {
    pub name: Option<String>,
    pub firmware: Option<String>,
    pub machine_type: Option<String>,
    pub port: Option<String>,
    pub baud: Option<u32>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

/// 读取旧目录的 `settings.json`；不存在返回 `Ok(None)`。
pub fn read_legacy_settings(legacy_dir: &Path) -> Result<Option<AppSettings>> {
    let path = legacy_dir.join(LEGACY_SETTINGS_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(Error::Io(err)),
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|err| Error::Storage(format!("{}: {err}", path.display())))
}

/// 扫描旧目录下的机器 JSON（`<机型名>/*.json` 或 `machines.json`）。
pub fn read_legacy_machines(legacy_dir: &Path) -> Result<Vec<MachineProfile>> {
    let mut out = Vec::new();
    let machines_json = legacy_dir.join("machines.json");
    if machines_json.is_file() {
        let text = std::fs::read_to_string(&machines_json)?;
        let items: Vec<LegacyMachineData> = serde_json::from_str(&text)
            .map_err(|err| Error::Storage(format!("{}: {err}", machines_json.display())))?;
        out.extend(items.into_iter().filter_map(legacy_to_profile));
        return Ok(out);
    }
    for entry in std::fs::read_dir(legacy_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("json")
            && path.file_name().and_then(|s| s.to_str()) != Some(LEGACY_SETTINGS_FILE)
        {
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Ok(data) = serde_json::from_str::<LegacyMachineData>(&text) {
                    if let Some(profile) = legacy_to_profile(data) {
                        out.push(profile);
                    }
                }
            }
        }
    }
    Ok(out)
}

fn legacy_to_profile(data: LegacyMachineData) -> Option<MachineProfile> {
    let raw = data
        .firmware
        .clone()
        .or(data.machine_type.clone())
        .or_else(|| {
            data.rest
                .get("type")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })?;
    let firmware = Firmware::parse(&raw)?;
    let mut profile = MachineProfile::for_firmware(firmware);
    if let Some(name) = data.name {
        profile.name = name;
    }
    profile.port = data.port;
    if let Some(baud) = data.baud {
        profile.baud = baud;
    }
    Some(profile)
}

/// 把旧目录迁移到新目录（保留原文件）。返回迁移的文件数。
pub fn migrate_legacy_dir(legacy_dir: &Path, target_dir: &Path) -> Result<usize> {
    std::fs::create_dir_all(target_dir)?;
    let mut count = 0;
    if let Some(settings) = read_legacy_settings(legacy_dir)? {
        let path = target_dir.join("settings.json");
        if !path.exists() {
            let text = serde_json::to_string_pretty(&settings)
                .map_err(|err| Error::Storage(err.to_string()))?;
            std::fs::write(&path, text)?;
            count += 1;
        }
    }
    let machines = read_legacy_machines(legacy_dir)?;
    if !machines.is_empty() {
        let path = target_dir.join("machines.json");
        if !path.exists() {
            let text = serde_json::to_string_pretty(&machines)
                .map_err(|err| Error::Storage(err.to_string()))?;
            std::fs::write(&path, text)?;
            count += 1;
        }
    }
    Ok(count)
}

/// 默认的旧数据目录 `~/.KenjoyDraw`。
pub fn default_legacy_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(".KenjoyDraw"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_settings_and_machines_roundtrip() {
        let dir = std::env::temp_dir().join(format!("wm-legacy-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let settings = AppSettings {
            feed_rate: 1800,
            offset_x: 1.5,
            ..Default::default()
        };
        std::fs::write(
            dir.join("settings.json"),
            serde_json::to_string(&settings).unwrap(),
        )
        .unwrap();
        let machines = vec![LegacyMachineData {
            name: Some("EBB-1".into()),
            firmware: Some("ebb".into()),
            port: Some("COM3".into()),
            baud: Some(9600),
            ..Default::default()
        }];
        std::fs::write(
            dir.join("machines.json"),
            serde_json::to_string(&machines).unwrap(),
        )
        .unwrap();

        let loaded = read_legacy_settings(&dir).unwrap().unwrap();
        assert_eq!(loaded.feed_rate, 1800);
        assert_eq!(loaded.offset_x, 1.5);
        let profiles = read_legacy_machines(&dir).unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].firmware, Firmware::Ebb);
        assert_eq!(profiles[0].pen_up_pos, 12000);

        let target = std::env::temp_dir().join(format!("wm-legacy-target-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&target);
        let n = migrate_legacy_dir(&dir, &target).unwrap();
        assert_eq!(n, 2);
        assert!(target.join("settings.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&target);
    }

    #[test]
    fn machine_json_without_limits_falls_back_to_unset() {
        // 旧版 MachineProfile JSON 没有 limits 字段 → 回落为“未配置”（只告警不拦截）
        let old = r#"{"firmware":"grbl","baud":115200,"feed_rate":1500}"#;
        let profile: MachineProfile = serde_json::from_str(old).unwrap();
        assert_eq!(profile.limits, wm_core::MachineLimits::default());
        assert!(!profile.limits.has_area());

        let with_limits = r#"{"firmware":"grbl","limits":{"width":200.0,"height":150.0,"max_feed_rate":3000,"max_jog_speed":5000,"max_laser_power":800}}"#;
        let profile: MachineProfile = serde_json::from_str(with_limits).unwrap();
        assert_eq!(profile.limits.width, 200.0);
        assert_eq!(profile.limits.height, 150.0);
        assert_eq!(profile.limits.max_feed_rate, 3000);
        assert_eq!(profile.limits.max_jog_speed, 5000);
        assert_eq!(profile.limits.max_laser_power, 800);
        assert!(profile.limits.has_area());

        // 写回再读保持 round-trip
        let json = serde_json::to_string(&profile).unwrap();
        let back: MachineProfile = serde_json::from_str(&json).unwrap();
        assert_eq!(back, profile);
    }
}
