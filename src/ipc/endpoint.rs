use std::env;

/**
 * 获取当前平台的标准本地 IPC 端点路径，CLI 无需 `--home` 即可定位运行中的 daemon。
 *
 * @return 平台标准命名管道或 Unix Socket 路径
 */
pub fn default_endpoint() -> String {
    let env_lookup = |key: &str| env::var(key).ok();

    #[cfg(target_os = "windows")]
    {
        let _ = env_lookup;
        default_endpoint_windows()
    }

    #[cfg(target_os = "macos")]
    {
        default_endpoint_macos(env_lookup)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        default_endpoint_linux(env_lookup)
    }
}

/**
 * Windows 标准命名管道端点（`\\.\pipe\noxfalcon-talon`）。
 *
 * @return 命名管道路径
 */
#[cfg(any(target_os = "windows", test))]
fn default_endpoint_windows() -> String {
    r"\\.\pipe\noxfalcon-talon".to_string()
}

/**
 * macOS 标准 Unix Socket 端点：优先使用 `$TMPDIR/noxfalcon/talon.sock`，否则回落至 `/var/run/noxfalcon/talon.sock`。
 *
 * @param get_env 环境变量读取函数
 * @return Socket 路径文本
 */
#[cfg(any(target_os = "macos", test))]
fn default_endpoint_macos(get_env: impl Fn(&str) -> Option<String>) -> String {
    if let Some(tmpdir) = non_empty_env(&get_env, "TMPDIR") {
        let path = std::path::PathBuf::from(tmpdir)
            .join("noxfalcon")
            .join("talon.sock");
        return path.to_string_lossy().into_owned();
    }
    "/var/run/noxfalcon/talon.sock".to_string()
}

/**
 * Linux 标准 Unix Socket 端点：优先使用 `$XDG_RUNTIME_DIR/noxfalcon/talon.sock`，否则回落至 `/run/noxfalcon/talon.sock`。
 *
 * @param get_env 环境变量读取函数
 * @return Socket 路径文本
 */
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn default_endpoint_linux(get_env: impl Fn(&str) -> Option<String>) -> String {
    if let Some(runtime_dir) = non_empty_env(&get_env, "XDG_RUNTIME_DIR") {
        let path = std::path::PathBuf::from(runtime_dir)
            .join("noxfalcon")
            .join("talon.sock");
        return path.to_string_lossy().into_owned();
    }
    "/run/noxfalcon/talon.sock".to_string()
}

/**
 * 读取非空环境变量文本。
 *
 * @param get_env 环境变量读取函数
 * @param key 环境变量键名
 * @return 去除首尾空白后的非空字符串
 */
#[cfg(any(unix, test))]
fn non_empty_env(get_env: &impl Fn(&str) -> Option<String>, key: &str) -> Option<String> {
    get_env(key)
        .map(|val| val.trim().to_string())
        .filter(|val| !val.is_empty())
}

#[cfg(test)]
mod tests {
    use super::{default_endpoint_linux, default_endpoint_macos, default_endpoint_windows};
    use std::path::PathBuf;

    #[test]
    fn default_endpoints_follow_platform_conventions() {
        assert_eq!(default_endpoint_windows(), r"\\.\pipe\noxfalcon-talon");

        assert_eq!(
            default_endpoint_linux(|k| (k == "XDG_RUNTIME_DIR").then(|| "/run/user/1000".into())),
            PathBuf::from("/run/user/1000")
                .join("noxfalcon")
                .join("talon.sock")
                .to_string_lossy()
        );
        assert_eq!(
            default_endpoint_linux(|_| None),
            "/run/noxfalcon/talon.sock"
        );

        assert_eq!(
            default_endpoint_macos(|k| (k == "TMPDIR").then(|| "/var/folders/xx/T".into())),
            PathBuf::from("/var/folders/xx/T")
                .join("noxfalcon")
                .join("talon.sock")
                .to_string_lossy()
        );
        assert_eq!(
            default_endpoint_macos(|_| None),
            "/var/run/noxfalcon/talon.sock"
        );
    }
}
