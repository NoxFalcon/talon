use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::context::TalonHome;

const REGISTRATION_FILE: &str = "registration.json";

/**
 * 设备注册状态持久化错误。
 */
#[derive(Debug, Error)]
pub enum RegistrationError {
    #[error("Failed to read registration state {path}: {source}")]
    Read { path: PathBuf, source: io::Error },

    #[error("Failed to write registration state {path}: {source}")]
    Write { path: PathBuf, source: io::Error },

    #[error("Failed to parse registration state {path}: {source}")]
    Parse {
        path: PathBuf,
        source: serde_json::Error,
    },

    #[error("Failed to serialize registration state: {source}")]
    Serialize { source: serde_json::Error },
}

/**
 * 持久化在 `<home>/registration.json` 中的设备注册状态。
 */
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistrationState {
    pub server_url: String,
    pub name: String,
    pub public_key: String,
    pub enc_public_key: String,
    pub registered_at: i64,
}

impl RegistrationState {
    /**
     * 从主目录加载已保存的注册状态，文件不存在时返回 `Ok(None)`。
     *
     * @param home talon 主目录
     * @return 注册状态（若尚未注册则为 `None`）
     */
    pub fn load(home: &TalonHome) -> Result<Option<Self>, RegistrationError> {
        let path = home.resolve(REGISTRATION_FILE);
        if !path.exists() {
            return Ok(None);
        }

        let raw = fs::read_to_string(&path).map_err(|source| RegistrationError::Read {
            path: path.clone(),
            source,
        })?;
        let state = serde_json::from_str(&raw)
            .map_err(|source| RegistrationError::Parse { path, source })?;
        Ok(Some(state))
    }

    /**
     * 将注册状态序列化并写入 `<home>/registration.json`。
     *
     * @param home talon 主目录
     * @return 写入成功返回 `Ok(())`
     */
    pub fn save(&self, home: &TalonHome) -> Result<(), RegistrationError> {
        let path = home.resolve(REGISTRATION_FILE);
        let content = serde_json::to_string_pretty(self)
            .map_err(|source| RegistrationError::Serialize { source })?;
        fs::write(&path, content).map_err(|source| RegistrationError::Write { path, source })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::RegistrationState;
    use crate::context::TalonHome;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_home(label: &str) -> TalonHome {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("noxfalcon-talon-reg-test-{label}-{nanos}"));
        TalonHome::init(&dir).expect("should create temp home")
    }

    #[test]
    fn load_returns_none_when_missing() {
        let home = temp_home("missing");
        assert_eq!(RegistrationState::load(&home).unwrap(), None);
        let _ = fs::remove_dir_all(home.resolve(""));
    }

    #[test]
    fn save_and_load_roundtrip() {
        let home = temp_home("roundtrip");
        let state = RegistrationState {
            server_url: "http://127.0.0.1:8080".to_string(),
            name: "workstation-01".to_string(),
            public_key: "pub-key".to_string(),
            enc_public_key: "enc-pub-key".to_string(),
            registered_at: 1_797_166_558,
        };

        state.save(&home).expect("should save registration state");
        let loaded = RegistrationState::load(&home).expect("should load registration state");
        assert_eq!(loaded, Some(state));

        let _ = fs::remove_dir_all(home.resolve(""));
    }
}
