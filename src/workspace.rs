use std::fs;
use std::path::{Path, PathBuf};

const WORKSPACES_DIR: &str = "workspaces";

/**
 * 为指定流水线在 `talon` 工作根目录下预先分配并创建独立工作目录。
 *
 * @param work_dir `talon` 主工作目录
 * @param pipeline_id 流水线唯一标识
 * @return 创建或复用后的工作目录路径，失败返回英文错误描述
 */
pub fn prepare_workspace(work_dir: &Path, pipeline_id: &str) -> Result<PathBuf, String> {
    let trimmed = pipeline_id.trim();
    if !is_safe_pipeline_id(trimmed) {
        return Err(format!("invalid pipeline_id '{pipeline_id}'"));
    }

    let workspace_dir = work_dir.join(WORKSPACES_DIR).join(trimmed);
    fs::create_dir_all(&workspace_dir).map_err(|err| {
        format!(
            "failed to create workspace directory '{}': {err}",
            workspace_dir.display()
        )
    })?;
    Ok(workspace_dir)
}

/**
 * 校验 `pipeline_id` 是否仅包含安全路径字符且不含路径穿越片段。
 *
 * @param pipeline_id 待校验的流水线标识
 * @return 合法返回 `true`
 */
fn is_safe_pipeline_id(pipeline_id: &str) -> bool {
    !pipeline_id.is_empty()
        && pipeline_id != "."
        && pipeline_id != ".."
        && !pipeline_id.contains("..")
        && pipeline_id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        std::env::temp_dir().join(format!("talon-ws-{name}-{nanos}"))
    }

    #[test]
    fn prepares_and_reuses_pipeline_workspace() {
        let root = temp_root("ok");
        let first = prepare_workspace(&root, "pipe-123_abc").expect("first prepare");
        assert!(first.is_dir());
        assert_eq!(first, root.join("workspaces").join("pipe-123_abc"));

        // 幂等复用已存在的工作目录
        let second = prepare_workspace(&root, "pipe-123_abc").expect("second prepare");
        assert_eq!(first, second);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_blank_or_traversal_pipeline_ids() {
        let root = temp_root("bad");
        for bad in ["", "  ", ".", "..", "../escape", "a/b", "a\\b", "pipe..id"] {
            assert!(
                prepare_workspace(&root, bad).is_err(),
                "expected rejection for '{bad}'"
            );
        }
    }
}
