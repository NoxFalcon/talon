use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::process::Command;
use tokio::time::timeout;

use crate::protocol::v1::{ExecuteShellRequest, ExecuteShellResult};

const DEFAULT_TIMEOUT_SECS: u64 = 60;

/**
 * 在指定工作目录下带超时执行 Shell 脚本并构造结果回执。
 *
 * @param req 来自 `engine` 的脚本执行请求
 * @param work_dir 已校验的工作目录
 * @return 包含退出码、标准输出/错误及完成时间的 `ExecuteShellResult`
 */
pub async fn execute_shell(req: &ExecuteShellRequest, work_dir: &Path) -> ExecuteShellResult {
    if req.script.trim().is_empty() {
        return ExecuteShellResult {
            task_id: req.task_id.clone(),
            exit_code: -1,
            stdout: String::new(),
            stderr: String::new(),
            error: "Script must not be empty".to_string(),
            finished_at: current_unix_seconds(),
        };
    }

    let limit = if req.timeout_seconds > 0 {
        Duration::from_secs(req.timeout_seconds as u64)
    } else {
        Duration::from_secs(DEFAULT_TIMEOUT_SECS)
    };

    let mut cmd = build_shell_command(&req.script);
    cmd.current_dir(work_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            return ExecuteShellResult {
                task_id: req.task_id.clone(),
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                error: format!("Failed to spawn shell process: {err}"),
                finished_at: current_unix_seconds(),
            };
        }
    };

    match timeout(limit, child.wait_with_output()).await {
        Ok(Ok(output)) => ExecuteShellResult {
            task_id: req.task_id.clone(),
            exit_code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            error: String::new(),
            finished_at: current_unix_seconds(),
        },
        Ok(Err(err)) => ExecuteShellResult {
            task_id: req.task_id.clone(),
            exit_code: -1,
            stdout: String::new(),
            stderr: String::new(),
            error: format!("Failed while waiting for shell process: {err}"),
            finished_at: current_unix_seconds(),
        },
        Err(_) => ExecuteShellResult {
            task_id: req.task_id.clone(),
            exit_code: -1,
            stdout: String::new(),
            stderr: String::new(),
            error: format!("Command timed out after {}s", limit.as_secs()),
            finished_at: current_unix_seconds(),
        },
    }
}

/**
 * 按当前操作系统构建对应的 Shell 命令执行器。
 *
 * @param script 待执行的脚本文本
 * @return 已配置参数但尚未启动的 `Command`
 */
fn build_shell_command(script: &str) -> Command {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script]);
        cmd
    }

    #[cfg(not(windows))]
    {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    }
}

/**
 * 获取当前 Unix 秒级时间戳。
 *
 * @return Unix 秒级时间戳
 */
fn current_unix_seconds() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    i64::try_from(secs).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::execute_shell;
    use crate::context::TalonHome;
    use crate::protocol::v1::ExecuteShellRequest;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_work_dir(label: &str) -> TalonHome {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("noxfalcon-talon-shell-test-{label}-{nanos}"));
        TalonHome::init(&dir).expect("should create temp work dir")
    }

    #[tokio::test]
    async fn execute_shell_runs_in_work_dir_and_captures_stdout() {
        let dir = temp_work_dir("stdout");
        let work_dir = dir.resolve("");
        let req = ExecuteShellRequest {
            task_id: "task-1".to_string(),
            script: "echo hello-noxfalcon".to_string(),
            timeout_seconds: 10,
        };

        let res = execute_shell(&req, &work_dir).await;
        assert_eq!(res.task_id, "task-1");
        assert_eq!(res.exit_code, 0);
        assert!(res.error.is_empty());
        assert!(res.stdout.contains("hello-noxfalcon"));

        let _ = fs::remove_dir_all(work_dir);
    }

    #[tokio::test]
    async fn execute_shell_captures_non_zero_exit_and_stderr() {
        let dir = temp_work_dir("stderr");
        let work_dir = dir.resolve("");
        #[cfg(windows)]
        let script = "[Console]::Error.WriteLine('boom'); exit 42";
        #[cfg(not(windows))]
        let script = "echo boom >&2; exit 42";

        let req = ExecuteShellRequest {
            task_id: "task-2".to_string(),
            script: script.to_string(),
            timeout_seconds: 10,
        };

        let res = execute_shell(&req, &work_dir).await;
        assert_eq!(res.exit_code, 42);
        assert!(res.stderr.contains("boom"));
        assert!(res.error.is_empty());

        let _ = fs::remove_dir_all(work_dir);
    }

    #[tokio::test]
    async fn execute_shell_enforces_timeout() {
        let dir = temp_work_dir("timeout");
        let work_dir = dir.resolve("");
        #[cfg(windows)]
        let script = "Start-Sleep -Seconds 5";
        #[cfg(not(windows))]
        let script = "sleep 5";

        let req = ExecuteShellRequest {
            task_id: "task-3".to_string(),
            script: script.to_string(),
            timeout_seconds: 1,
        };

        let res = execute_shell(&req, &work_dir).await;
        assert_eq!(res.exit_code, -1);
        assert!(res.error.contains("timed out"));

        let _ = fs::remove_dir_all(work_dir);
    }

    #[tokio::test]
    async fn execute_shell_rejects_empty_script() {
        let dir = temp_work_dir("empty");
        let work_dir = dir.resolve("");
        let req = ExecuteShellRequest {
            task_id: "task-4".to_string(),
            script: "   ".to_string(),
            timeout_seconds: 10,
        };

        let res = execute_shell(&req, &work_dir).await;
        assert_eq!(res.exit_code, -1);
        assert!(res.error.contains("must not be empty"));

        let _ = fs::remove_dir_all(work_dir);
    }
}
