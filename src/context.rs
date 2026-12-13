use std::fmt;
use std::fs;
use std::io;
use std::path::{self, Path, PathBuf};

use thiserror::Error;

/**
 * 环境变量名：用于指定 talon 运行时主目录。
 */
pub const HOME_ENV: &str = "NOXFALCON_HOME";

/**
 * 运行时主目录初始化与路径校验错误。
 */
#[derive(Debug, Error)]
pub enum ContextError {
    #[error("Home directory path must not be empty")]
    EmptyHomePath,

    #[error("Home path exists and is not a directory: {path}")]
    HomeNotDirectory { path: PathBuf },

    #[error("Failed to create home directory {path}: {source}")]
    CreateHomeFailed { path: PathBuf, source: io::Error },

    #[error("Failed to resolve absolute home directory {path}: {source}")]
    ResolveHomeFailed { path: PathBuf, source: io::Error },

    #[error("Home directory is not readable {path}: {source}")]
    HomeNotReadable { path: PathBuf, source: io::Error },
}

/**
 * talon 主目录，用于存放设备密钥、配置与运行状态。
 */
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TalonHome {
    path: PathBuf,
}

impl TalonHome {
    /**
     * 校验并初始化主目录：目录不存在时自动创建，路径指向普通文件或不可读时返回错误。
     *
     * @param raw 原始主目录路径
     * @return 规范化后的 `TalonHome` 实例，失败时返回 `ContextError`
     */
    pub fn init(raw: &Path) -> Result<Self, ContextError> {
        let target = normalize_raw_path(raw)?;

        if target.exists() {
            if !target.is_dir() {
                return Err(ContextError::HomeNotDirectory { path: target });
            }
        } else {
            fs::create_dir_all(&target).map_err(|source| ContextError::CreateHomeFailed {
                path: target.clone(),
                source,
            })?;
        }

        // 转为绝对路径（不引入 Windows `\\?\` 扩展前缀），避免受工作目录变化影响
        let absolute =
            path::absolute(&target).map_err(|source| ContextError::ResolveHomeFailed {
                path: target,
                source,
            })?;

        fs::read_dir(&absolute).map_err(|source| ContextError::HomeNotReadable {
            path: absolute.clone(),
            source,
        })?;

        Ok(Self { path: absolute })
    }

    /**
     * 将相对路径解析为主目录下的子路径。
     *
     * @param relative 相对于主目录的路径
     * @return 解析后的完整路径
     */
    pub fn resolve(&self, relative: &str) -> PathBuf {
        self.path.join(relative)
    }
}

impl fmt::Display for TalonHome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.path.display())
    }
}

/**
 * 校验并修剪原始路径参数，保留非 UTF-8 字节序列以免信息丢失。
 *
 * @param raw 原始路径切片
 * @return 校验后的 `PathBuf`
 */
fn normalize_raw_path(raw: &Path) -> Result<PathBuf, ContextError> {
    match raw.to_str() {
        Some(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Err(ContextError::EmptyHomePath);
            }
            Ok(PathBuf::from(trimmed))
        }
        None => {
            if raw.as_os_str().is_empty() {
                return Err(ContextError::EmptyHomePath);
            }
            Ok(raw.to_path_buf())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ContextError, TalonHome};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    /**
     * 生成唯一临时测试路径，避免并行测试互相干扰。
     *
     * @param label 测试用例标识
     * @return 临时目录或文件路径
     */
    fn temp_path(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();
        std::env::temp_dir().join(format!("noxfalcon-talon-test-{label}-{nanos}"))
    }

    #[test]
    fn init_creates_missing_directory_and_resolves_children() {
        let dir = temp_path("create-dir");
        let home = TalonHome::init(&dir).expect("should create missing home directory");
        let home_dir = home.resolve("");

        assert!(home_dir.is_absolute());
        assert!(home_dir.is_dir());
        assert_eq!(home.resolve("secrets"), home_dir.join("secrets"));

        let _ = fs::remove_dir_all(home_dir);
    }

    #[test]
    fn init_rejects_empty_path() {
        let err =
            TalonHome::init(std::path::Path::new("   ")).expect_err("should reject blank path");
        assert!(matches!(err, ContextError::EmptyHomePath));
    }

    #[test]
    fn init_rejects_existing_file() {
        let file = temp_path("existing-file");
        fs::write(&file, b"not-a-dir").expect("should create temp file");

        let err = TalonHome::init(&file).expect_err("should reject file path");
        assert!(matches!(err, ContextError::HomeNotDirectory { .. }));

        let _ = fs::remove_file(&file);
    }
}
