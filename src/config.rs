use std::env;
use std::fs;
use std::io;
use std::path::{self, Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::context::TalonHome;

const CONFIG_FILE: &str = "config.toml";
const FALLBACK_WORK_DIR: &str = "work";

/**
 * 配置文件加载、解析与工作目录校验错误。
 */
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("Failed to read config file {path}: {source}")]
    ReadConfig { path: PathBuf, source: io::Error },

    #[error("Failed to write default config file {path}: {source}")]
    WriteConfig { path: PathBuf, source: io::Error },

    #[error("Failed to parse config file {path}: {source}")]
    ParseConfig {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },

    #[error("Failed to serialize default config: {source}")]
    SerializeConfig { source: toml::ser::Error },

    #[error("Working directory must not be empty in {path}")]
    EmptyWorkDir { path: PathBuf },

    #[error("Working directory path exists and is not a directory: {path}")]
    WorkDirNotDirectory { path: PathBuf },

    #[error("Failed to create working directory {path}: {source}")]
    CreateWorkDir { path: PathBuf, source: io::Error },

    #[error("Failed to resolve absolute working directory {path}: {source}")]
    ResolveWorkDir { path: PathBuf, source: io::Error },

    #[error("Working directory is not readable {path}: {source}")]
    WorkDirNotReadable { path: PathBuf, source: io::Error },
}

/**
 * `config.toml` 原始配置结构。
 */
#[derive(Debug, Default, Serialize, Deserialize)]
struct RawConfig {
    work_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    server_url: Option<String>,
}

/**
 * 已校验并规范化的 talon 运行时配置。
 */
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TalonConfig {
    work_dir: PathBuf,
    server_url: Option<String>,
}

impl TalonConfig {
    /**
     * 从 `<home>/config.toml` 加载配置；若文件不存在则按当前操作系统规范生成默认配置并初始化工作目录。
     *
     * @param home 已初始化的 talon 主目录
     * @return 校验后的 `TalonConfig` 实例
     */
    pub fn load_or_init(home: &TalonHome) -> Result<Self, ConfigError> {
        let default_dir = default_work_dir(home);
        Self::load_or_init_with_default(home, &default_dir)
    }

    /**
     * 加载或初始化配置；当指定了命令行/环境变量覆盖工作目录时，优先使用该工作目录并确保其存在。
     *
     * @param home 已初始化的 talon 主目录
     * @param work_dir_override 可选工作目录覆盖路径
     * @return 校验后的 `TalonConfig` 实例
     */
    pub fn load_or_init_with_override(
        home: &TalonHome,
        work_dir_override: Option<&Path>,
    ) -> Result<Self, ConfigError> {
        let Some(raw_override) = work_dir_override else {
            return Self::load_or_init(home);
        };
        let raw_str = raw_override.to_string_lossy();
        let config_path = home.resolve(CONFIG_FILE);
        let resolved_override = resolve_work_dir(home, &raw_str, &config_path)?;
        let mut config = Self::load_or_init_with_default(home, &resolved_override)?;
        config.work_dir = resolved_override;
        Ok(config)
    }

    /**
     * 使用指定的默认工作目录加载或初始化配置文件（便于测试隔离真实用户目录）。
     *
     * @param home 已初始化的 talon 主目录
     * @param default_dir 未配置 `work_dir` 时使用的默认工作目录
     * @return 校验后的 `TalonConfig` 实例
     */
    pub(crate) fn load_or_init_with_default(
        home: &TalonHome,
        default_dir: &Path,
    ) -> Result<Self, ConfigError> {
        let config_path = home.resolve(CONFIG_FILE);

        let raw_config = if config_path.exists() {
            let content =
                fs::read_to_string(&config_path).map_err(|source| ConfigError::ReadConfig {
                    path: config_path.clone(),
                    source,
                })?;
            toml::from_str::<RawConfig>(&content).map_err(|source| ConfigError::ParseConfig {
                path: config_path.clone(),
                source: Box::new(source),
            })?
        } else {
            let defaults = RawConfig {
                work_dir: Some(default_dir.to_string_lossy().into_owned()),
                server_url: None,
            };
            let serialized = toml::to_string_pretty(&defaults)
                .map_err(|source| ConfigError::SerializeConfig { source })?;
            fs::write(&config_path, serialized).map_err(|source| ConfigError::WriteConfig {
                path: config_path.clone(),
                source,
            })?;
            defaults
        };

        let work_dir = match raw_config.work_dir {
            Some(raw) => resolve_work_dir(home, &raw, &config_path)?,
            None => ensure_work_dir(default_dir)?,
        };
        let server_url = raw_config
            .server_url
            .map(|url| url.trim().trim_end_matches('/').to_string())
            .filter(|url| !url.is_empty());
        Ok(Self {
            work_dir,
            server_url,
        })
    }

    /**
     * 更新并持久化 `<home>/config.toml` 中的 `server_url` 配置项。
     *
     * @param home 已初始化的 talon 主目录
     * @param server_url 规范化后的 `engine` 基础 URL
     * @return 写入成功返回 `Ok(())`
     */
    pub fn save_server_url(home: &TalonHome, server_url: &str) -> Result<(), ConfigError> {
        let config_path = home.resolve(CONFIG_FILE);
        let mut raw_config = if config_path.exists() {
            let content =
                fs::read_to_string(&config_path).map_err(|source| ConfigError::ReadConfig {
                    path: config_path.clone(),
                    source,
                })?;
            toml::from_str::<RawConfig>(&content).map_err(|source| ConfigError::ParseConfig {
                path: config_path.clone(),
                source: Box::new(source),
            })?
        } else {
            RawConfig {
                work_dir: Some(default_work_dir(home).to_string_lossy().into_owned()),
                server_url: None,
            }
        };

        raw_config.server_url = Some(server_url.trim().trim_end_matches('/').to_string());
        let serialized = toml::to_string_pretty(&raw_config)
            .map_err(|source| ConfigError::SerializeConfig { source })?;
        fs::write(&config_path, serialized).map_err(|source| ConfigError::WriteConfig {
            path: config_path,
            source,
        })?;
        Ok(())
    }

    /**
     * 获取已校验的绝对工作目录路径。
     *
     * @return 工作目录路径切片
     */
    pub fn work_dir(&self) -> &Path {
        &self.work_dir
    }

    /**
     * 获取已配置的 `engine` 基础 URL（若尚未注册则为 `None`）。
     *
     * @return 服务端基础 URL
     */
    pub fn server_url(&self) -> Option<&str> {
        self.server_url.as_deref()
    }
}

/**
 * 按当前操作系统规范计算默认工作目录，环境变量缺失时回落至 `<home>/work`。
 *
 * @param home talon 主目录
 * @return 默认工作目录路径
 */
fn default_work_dir(home: &TalonHome) -> PathBuf {
    let env_lookup = |key: &str| env::var(key).ok();

    #[cfg(target_os = "windows")]
    {
        default_work_dir_windows(home, env_lookup)
    }

    #[cfg(target_os = "macos")]
    {
        default_work_dir_macos(home, env_lookup)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        default_work_dir_linux(home, env_lookup)
    }
}

/**
 * 计算 Windows 规范默认工作目录（`%LOCALAPPDATA%\NoxFalcon\talon\work`）。
 *
 * @param home talon 主目录
 * @param get_env 环境变量读取函数
 * @return 默认工作目录路径
 */
#[cfg(any(target_os = "windows", test))]
fn default_work_dir_windows(home: &TalonHome, get_env: impl Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(local_app_data) = non_empty_env(&get_env, "LOCALAPPDATA") {
        return PathBuf::from(local_app_data)
            .join("NoxFalcon")
            .join("talon")
            .join(FALLBACK_WORK_DIR);
    }
    home.resolve(FALLBACK_WORK_DIR)
}

/**
 * 计算 macOS 规范默认工作目录（`$HOME/Library/Application Support/NoxFalcon/talon/work`）。
 *
 * @param home talon 主目录
 * @param get_env 环境变量读取函数
 * @return 默认工作目录路径
 */
#[cfg(any(target_os = "macos", test))]
fn default_work_dir_macos(home: &TalonHome, get_env: impl Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(user_home) = non_empty_env(&get_env, "HOME") {
        return PathBuf::from(user_home)
            .join("Library")
            .join("Application Support")
            .join("NoxFalcon")
            .join("talon")
            .join(FALLBACK_WORK_DIR);
    }
    home.resolve(FALLBACK_WORK_DIR)
}

/**
 * 计算 Linux/XDG 规范默认工作目录（`$XDG_DATA_HOME/noxfalcon/talon/work` 或 `$HOME/.local/share/noxfalcon/talon/work`）。
 *
 * @param home talon 主目录
 * @param get_env 环境变量读取函数
 * @return 默认工作目录路径
 */
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn default_work_dir_linux(home: &TalonHome, get_env: impl Fn(&str) -> Option<String>) -> PathBuf {
    if let Some(xdg_data_home) = non_empty_env(&get_env, "XDG_DATA_HOME") {
        return PathBuf::from(xdg_data_home)
            .join("noxfalcon")
            .join("talon")
            .join(FALLBACK_WORK_DIR);
    }
    if let Some(user_home) = non_empty_env(&get_env, "HOME") {
        return PathBuf::from(user_home)
            .join(".local")
            .join("share")
            .join("noxfalcon")
            .join("talon")
            .join(FALLBACK_WORK_DIR);
    }
    home.resolve(FALLBACK_WORK_DIR)
}

/**
 * 读取非空环境变量文本。
 *
 * @param get_env 环境变量读取函数
 * @param key 环境变量键名
 * @return 去除首尾空白后的非空字符串
 */
fn non_empty_env(get_env: &impl Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    get_env(key)
        .map(|val| val.trim().to_string())
        .filter(|val| !val.is_empty())
}

/**
 * 解析配置中的工作目录：相对路径基于主目录解析，再交由 `ensure_work_dir` 校验。
 *
 * @param home talon 主目录
 * @param raw_work_dir 配置中的原始工作目录文本
 * @param config_path 配置文件路径（用于错误上下文）
 * @return 规范化后的绝对工作目录路径
 */
fn resolve_work_dir(
    home: &TalonHome,
    raw_work_dir: &str,
    config_path: &Path,
) -> Result<PathBuf, ConfigError> {
    let trimmed = raw_work_dir.trim();
    if trimmed.is_empty() {
        return Err(ConfigError::EmptyWorkDir {
            path: config_path.to_path_buf(),
        });
    }

    let candidate = Path::new(trimmed);
    let target = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        home.resolve(trimmed)
    };

    ensure_work_dir(&target)
}

/**
 * 确保工作目录存在、为目录类型、规范化为绝对路径且当前进程可读。
 *
 * @param target 目标工作目录路径
 * @return 规范化后的绝对路径
 */
fn ensure_work_dir(target: &Path) -> Result<PathBuf, ConfigError> {
    if target.exists() {
        if !target.is_dir() {
            return Err(ConfigError::WorkDirNotDirectory {
                path: target.to_path_buf(),
            });
        }
    } else {
        fs::create_dir_all(target).map_err(|source| ConfigError::CreateWorkDir {
            path: target.to_path_buf(),
            source,
        })?;
    }

    let absolute = path::absolute(target).map_err(|source| ConfigError::ResolveWorkDir {
        path: target.to_path_buf(),
        source,
    })?;

    fs::read_dir(&absolute).map_err(|source| ConfigError::WorkDirNotReadable {
        path: absolute.clone(),
        source,
    })?;

    Ok(absolute)
}

#[cfg(test)]
mod tests {
    use super::{
        CONFIG_FILE, ConfigError, TalonConfig, default_work_dir_linux, default_work_dir_macos,
        default_work_dir_windows,
    };
    use crate::context::TalonHome;
    use std::fs;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    /**
     * 生成唯一临时主目录，避免并行测试互相干扰。
     *
     * @param label 测试用例标识
     * @return 已初始化的临时 `TalonHome`
     */
    fn temp_home(label: &str) -> TalonHome {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("noxfalcon-talon-cfg-test-{label}-{nanos}"));
        TalonHome::init(&dir).expect("should create temp home")
    }

    #[test]
    fn load_or_init_creates_default_config_and_work_dir() {
        let home = temp_home("defaults");
        let expected_work = home.resolve("default-work");

        let config = TalonConfig::load_or_init_with_default(&home, &expected_work)
            .expect("should create default config");
        assert!(home.resolve(CONFIG_FILE).is_file());
        assert_eq!(config.work_dir(), expected_work);
        assert!(config.work_dir().is_dir());

        let _ = fs::remove_dir_all(home.resolve(""));
    }

    #[test]
    fn load_or_init_supports_custom_absolute_work_dir() {
        let home = temp_home("custom-abs");
        let custom_work = home.resolve("custom-workspace");
        let toml_text = format!(
            "work_dir = '{}'\n",
            custom_work.to_string_lossy().replace('\'', "''")
        );
        fs::write(home.resolve(CONFIG_FILE), toml_text).expect("should write config");

        let config = TalonConfig::load_or_init_with_default(&home, &home.resolve("unused"))
            .expect("should load custom work_dir");
        assert_eq!(config.work_dir(), custom_work);
        assert!(config.work_dir().is_dir());

        let _ = fs::remove_dir_all(home.resolve(""));
    }

    #[test]
    fn load_or_init_rejects_empty_work_dir() {
        let home = temp_home("empty-work-dir");
        fs::write(home.resolve(CONFIG_FILE), "work_dir = \"   \"\n")
            .expect("should write invalid config");

        let err = TalonConfig::load_or_init_with_default(&home, &home.resolve("unused"))
            .expect_err("should reject empty work_dir");
        assert!(matches!(err, ConfigError::EmptyWorkDir { .. }));

        let _ = fs::remove_dir_all(home.resolve(""));
    }

    #[test]
    fn default_work_dir_follows_os_conventions() {
        let home = temp_home("os-conventions");

        let win = default_work_dir_windows(&home, |k| {
            (k == "LOCALAPPDATA").then(|| r"C:\Users\alice\AppData\Local".to_string())
        });
        assert_eq!(
            win,
            PathBuf::from(r"C:\Users\alice\AppData\Local")
                .join("NoxFalcon")
                .join("talon")
                .join("work")
        );

        let mac =
            default_work_dir_macos(&home, |k| (k == "HOME").then(|| "/Users/alice".to_string()));
        assert_eq!(
            mac,
            PathBuf::from("/Users/alice")
                .join("Library")
                .join("Application Support")
                .join("NoxFalcon")
                .join("talon")
                .join("work")
        );

        let linux_xdg = default_work_dir_linux(&home, |k| match k {
            "XDG_DATA_HOME" => Some("/var/lib/xdg".to_string()),
            "HOME" => Some("/home/alice".to_string()),
            _ => None,
        });
        assert_eq!(
            linux_xdg,
            PathBuf::from("/var/lib/xdg")
                .join("noxfalcon")
                .join("talon")
                .join("work")
        );

        let linux_home =
            default_work_dir_linux(&home, |k| (k == "HOME").then(|| "/home/alice".to_string()));
        assert_eq!(
            linux_home,
            PathBuf::from("/home/alice")
                .join(".local")
                .join("share")
                .join("noxfalcon")
                .join("talon")
                .join("work")
        );

        // 环境变量缺失时统一回落至 <home>/work
        assert_eq!(
            default_work_dir_windows(&home, |_| None),
            home.resolve("work")
        );
        assert_eq!(
            default_work_dir_macos(&home, |_| None),
            home.resolve("work")
        );
        assert_eq!(
            default_work_dir_linux(&home, |_| None),
            home.resolve("work")
        );

        let _ = fs::remove_dir_all(home.resolve(""));
    }

    #[test]
    fn save_server_url_persists_without_losing_work_dir() {
        let home = temp_home("save-url");
        let work_dir = home.resolve("custom-work");
        let cfg = TalonConfig::load_or_init_with_default(&home, &work_dir)
            .expect("should init default config");
        assert_eq!(cfg.server_url(), None);

        TalonConfig::save_server_url(&home, "http://localhost:8080/")
            .expect("should save server_url");

        let reloaded = TalonConfig::load_or_init_with_default(&home, &home.resolve("unused"))
            .expect("should reload config");
        assert_eq!(reloaded.work_dir(), work_dir);
        assert_eq!(reloaded.server_url(), Some("http://localhost:8080"));

        let _ = fs::remove_dir_all(home.resolve(""));
    }
}
