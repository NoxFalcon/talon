use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

use crate::protocol::v1::{
    ExecuteShellOutputChunk, ExecuteShellRequest, ExecuteShellResult, ShellOutputStream,
};

const DEFAULT_TIMEOUT_SECS: u64 = 60;
const MAX_STREAM_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_LINE_READ_BYTES: u64 = 64 * 1024;
const TRUNCATED_NOTICE: &str = "\n[output truncated]\n";

/**
 * 在指定工作目录下带超时执行 Shell 脚本并构造结果回执。
 *
 * @param req 来自 `engine` 的脚本执行请求
 * @param work_dir 已校验的工作目录
 * @return 包含退出码、标准输出/错误及完成时间的 `ExecuteShellResult`
 */
#[allow(dead_code)]
pub async fn execute_shell(req: &ExecuteShellRequest, work_dir: &Path) -> ExecuteShellResult {
    execute_shell_streaming(req, work_dir, None).await
}

/**
 * 在指定工作目录下带超时执行 Shell 脚本，并通过可选通道实时回传增量输出块。
 *
 * @param req 来自 `engine` 的脚本执行请求
 * @param work_dir 已校验的工作目录
 * @param chunk_tx 可选增量输出发送通道
 * @return 包含退出码、标准输出/错误及完成时间的 `ExecuteShellResult`
 */
#[allow(dead_code)]
pub async fn execute_shell_streaming(
    req: &ExecuteShellRequest,
    work_dir: &Path,
    chunk_tx: Option<mpsc::Sender<ExecuteShellOutputChunk>>,
) -> ExecuteShellResult {
    execute_shell_cancellable(req, work_dir, chunk_tx, None).await
}

/**
 * 在指定工作目录下带超时与取消信号执行 Shell 脚本，并实时回传增量输出块。
 *
 * @param req 来自 `engine` 的脚本执行请求
 * @param work_dir 已校验的工作目录
 * @param chunk_tx 可选增量输出发送通道
 * @param cancel_rx 可选取消信号接收端
 * @return 包含退出码、标准输出/错误及完成时间的 `ExecuteShellResult`
 */
pub async fn execute_shell_cancellable(
    req: &ExecuteShellRequest,
    work_dir: &Path,
    chunk_tx: Option<mpsc::Sender<ExecuteShellOutputChunk>>,
    cancel_rx: Option<oneshot::Receiver<()>>,
) -> ExecuteShellResult {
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

    let effective_work_dir = match resolve_working_dir(work_dir, &req.working_dir) {
        Ok(dir) => dir,
        Err(err) => {
            return ExecuteShellResult {
                task_id: req.task_id.clone(),
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                error: err,
                finished_at: current_unix_seconds(),
            };
        }
    };

    let mut cmd = build_shell_command(&req.script);
    cmd.current_dir(&effective_work_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    configure_process_group(&mut cmd);

    let mut child = match cmd.spawn() {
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
    let child_pid = child.id();
    let mut job_guard = attach_process_job(&child);

    let seq = Arc::new(AtomicI64::new(1));
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let mut stdout_task = tokio::spawn(read_stream_chunks(
        stdout_pipe,
        req.task_id.clone(),
        ShellOutputStream::Stdout,
        Arc::clone(&seq),
        chunk_tx.clone(),
    ));
    let mut stderr_task = tokio::spawn(read_stream_chunks(
        stderr_pipe,
        req.task_id.clone(),
        ShellOutputStream::Stderr,
        seq,
        chunk_tx,
    ));

    let wait_future = async {
        let status = child.wait().await?;
        let stdout = (&mut stdout_task).await.unwrap_or_default();
        let stderr = (&mut stderr_task).await.unwrap_or_default();
        Ok::<_, std::io::Error>((status, stdout, stderr))
    };

    let cancel_future = async {
        match cancel_rx {
            Some(rx) => {
                let _ = rx.await;
            }
            None => std::future::pending::<()>().await,
        }
    };

    tokio::select! {
        _ = cancel_future => {
            terminate_process_tree(&mut child, child_pid, job_guard.take()).await;
            stdout_task.abort();
            stderr_task.abort();
            ExecuteShellResult {
                task_id: req.task_id.clone(),
                exit_code: -1,
                stdout: String::new(),
                stderr: String::new(),
                error: "Command cancelled".to_string(),
                finished_at: current_unix_seconds(),
            }
        }
        outcome = timeout(limit, wait_future) => match outcome {
            Ok(Ok((status, stdout, stderr))) => ExecuteShellResult {
                task_id: req.task_id.clone(),
                exit_code: status.code().unwrap_or(-1),
                stdout,
                stderr,
                error: String::new(),
                finished_at: current_unix_seconds(),
            },
            Ok(Err(err)) => {
                terminate_process_tree(&mut child, child_pid, job_guard.take()).await;
                stdout_task.abort();
                stderr_task.abort();
                ExecuteShellResult {
                    task_id: req.task_id.clone(),
                    exit_code: -1,
                    stdout: String::new(),
                    stderr: String::new(),
                    error: format!("Failed while waiting for shell process: {err}"),
                    finished_at: current_unix_seconds(),
                }
            }
            Err(_) => {
                terminate_process_tree(&mut child, child_pid, job_guard.take()).await;
                stdout_task.abort();
                stderr_task.abort();
                ExecuteShellResult {
                    task_id: req.task_id.clone(),
                    exit_code: -1,
                    stdout: String::new(),
                    stderr: String::new(),
                    error: format!("Command timed out after {}s", limit.as_secs()),
                    finished_at: current_unix_seconds(),
                }
            }
        }
    }
}

/**
 * 持续读取子进程输出流并按行转发增量块，超出单流上限时截断保留内容并排空剩余管道。
 *
 * @param pipe 子进程标准输出或标准错误管道
 * @param task_id 任务唯一标识
 * @param stream 输出流类型
 * @param seq 全局递增块序号计数器
 * @param chunk_tx 可选增量输出发送通道
 * @return 截断上限内的完整输出文本
 */
async fn read_stream_chunks<R: AsyncRead + Unpin>(
    pipe: Option<R>,
    task_id: String,
    stream: ShellOutputStream,
    seq: Arc<AtomicI64>,
    chunk_tx: Option<mpsc::Sender<ExecuteShellOutputChunk>>,
) -> String {
    read_stream_chunks_with_limit(
        pipe,
        task_id,
        stream,
        seq,
        chunk_tx,
        MAX_STREAM_OUTPUT_BYTES,
    )
    .await
}

/**
 * 带指定字节上限的流式读取实现，便于单元测试覆盖截断边界。
 *
 * @param pipe 子进程输出管道
 * @param task_id 任务唯一标识
 * @param stream 输出流类型
 * @param seq 块序号计数器
 * @param chunk_tx 可选增量输出发送通道
 * @param max_bytes 允许保留的最大字节数
 * @return 截断上限内的完整输出文本
 */
async fn read_stream_chunks_with_limit<R: AsyncRead + Unpin>(
    pipe: Option<R>,
    task_id: String,
    stream: ShellOutputStream,
    seq: Arc<AtomicI64>,
    chunk_tx: Option<mpsc::Sender<ExecuteShellOutputChunk>>,
    max_bytes: usize,
) -> String {
    let Some(pipe) = pipe else {
        return String::new();
    };
    let mut reader = BufReader::new(pipe);
    let mut line_buf = Vec::new();
    let mut full = String::new();
    let mut truncated = false;

    loop {
        if truncated {
            // 达到上限后继续排空管道，避免子进程因写满缓冲区阻塞
            let mut discard = [0u8; 8192];
            match reader.read(&mut discard).await {
                Ok(0) | Err(_) => break,
                Ok(_) => continue,
            }
        }

        line_buf.clear();
        match (&mut reader)
            .take(MAX_LINE_READ_BYTES)
            .read_until(b'\n', &mut line_buf)
            .await
        {
            Ok(0) => break,
            Ok(_) => {
                let text = decode_shell_output(&line_buf);
                let remaining = max_bytes.saturating_sub(full.len());
                let emit_text = if text.len() <= remaining {
                    text
                } else {
                    truncated = true;
                    let prefix = truncate_utf8(&text, remaining);
                    format!("{prefix}{TRUNCATED_NOTICE}")
                };

                if !emit_text.is_empty() {
                    full.push_str(&emit_text);
                    if let Some(tx) = &chunk_tx {
                        let chunk = ExecuteShellOutputChunk {
                            task_id: task_id.clone(),
                            stream: stream as i32,
                            data: emit_text,
                            seq: seq.fetch_add(1, Ordering::Relaxed),
                        };
                        let _ = tx.send(chunk).await;
                    }
                }
            }
            Err(_) => break,
        }
    }

    full
}

/**
 * 按字节上限截取合法的 UTF-8 字符串前缀，避免在多字节字符中间截断。
 *
 * @param text 原始文本
 * @param max_bytes 最大字节数
 * @return 截断后的字符串切片
 */
fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/**
 * 为子进程配置独立进程组（Unix）以便取消或超时时清理整棵子进程树。
 *
 * @param cmd 待启动的命令构建器
 */
fn configure_process_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    #[cfg(not(unix))]
    {
        let _ = cmd;
    }
}

#[cfg(windows)]
struct ProcessJobGuard(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
// SAFETY: Job Object 句柄仅在当前任务的异步生命周期内传递并在退出时关闭，无跨线程并发可变共享。
unsafe impl Send for ProcessJobGuard {}

#[cfg(windows)]
impl Drop for ProcessJobGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: 句柄由 `CreateJobObjectW` 创建且仅在此处释放一次。
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

#[cfg(not(windows))]
struct ProcessJobGuard;

/**
 * 在 Windows 上为子进程绑定带 `KILL_ON_JOB_CLOSE` 的 Job Object，非 Windows 平台返回 `None`。
 *
 * @param child 已启动的子进程句柄
 * @return 绑定成功返回 Job 守卫，失败或非 Windows 返回 `None`
 */
fn attach_process_job(child: &tokio::process::Child) -> Option<ProcessJobGuard> {
    #[cfg(windows)]
    {
        use std::mem::size_of;
        use std::ptr;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };

        let raw_process = child.raw_handle()?;
        // SAFETY: 传入空安全属性与名称创建匿名 Job Object。
        let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if job.is_null() {
            return None;
        }

        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `info` 已零初始化并设置合法结构体大小，绑定后在 `AssignProcessToJobObject` 失败时释放句柄。
        let configured = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if configured == 0 {
            unsafe { CloseHandle(job) };
            return None;
        }
        let assigned = unsafe { AssignProcessToJobObject(job, raw_process as _) };
        if assigned == 0 {
            unsafe { CloseHandle(job) };
            return None;
        }
        Some(ProcessJobGuard(job))
    }

    #[cfg(not(windows))]
    {
        let _ = child;
        None
    }
}

/**
 * 终止任务子进程及其所有派生后台孙进程，并回收顶层进程句柄避免僵尸进程。
 *
 * @param child 顶层子进程句柄
 * @param pid 子进程 PID（Unix 下同时作为独立进程组 ID）
 * @param job Windows Job Object 守卫
 */
async fn terminate_process_tree(
    child: &mut tokio::process::Child,
    pid: Option<u32>,
    job: Option<ProcessJobGuard>,
) {
    #[cfg(windows)]
    {
        if let Some(guard) = job {
            // SAFETY: `guard.0` 为有效 Job 句柄，`TerminateJobObject` 终止组内全部进程后由 `Drop` 关闭句柄。
            unsafe {
                windows_sys::Win32::System::JobObjects::TerminateJobObject(guard.0, 1);
            }
            drop(guard);
        }
        let _ = pid;
        let _ = child.kill().await;
        let _ = child.wait().await;
    }

    #[cfg(unix)]
    {
        let _ = job;
        if let Some(pgid) = pid
            && let Ok(pgid_i32) = libc::pid_t::try_from(pgid)
            && pgid_i32 > 0
        {
            // SAFETY: 子进程已配置 `process_group(0)`，负 PID 向整组发送 `SIGKILL`。
            unsafe {
                libc::kill(-pgid_i32, libc::SIGKILL);
            }
        }
        let _ = child.kill().await;
        let _ = child.wait().await;
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = (pid, job);
        let _ = child.kill().await;
        let _ = child.wait().await;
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
        // 强制 PowerShell 控制台与管道使用 UTF-8 编码，避免中文 Windows 默认输出 GBK/CP936
        let wrapped_script = format!(
            "[Console]::InputEncoding = [System.Text.Encoding]::UTF8; [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; $OutputEncoding = [System.Text.Encoding]::UTF8\n{script}"
        );
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", &wrapped_script]);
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
 * 将子进程标准输出/错误字节流解码为 UTF-8 字符串。
 *
 * 优先按 UTF-8 解析；若在 Windows 下遇到原生命令行工具直接输出的本地代码页（如 GBK）字节流，
 * 则回退使用系统活动代码页与 OEM 代码页解码，最后再兜底有损 UTF-8 转换。
 *
 * @param bytes 原始输出字节切片
 * @return 解码后的 UTF-8 字符串
 */
fn decode_shell_output(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }

    #[cfg(windows)]
    {
        use windows_sys::Win32::Globalization::{
            CP_ACP, CP_OEMCP, MB_ERR_INVALID_CHARS, MultiByteToWideChar,
        };

        for code_page in [CP_ACP, CP_OEMCP] {
            let Ok(len) = i32::try_from(bytes.len()) else {
                break;
            };
            // SAFETY: 传入有效只读字节切片长度，先查询所需宽字符缓冲长度，再填充转换后的 UTF-16 缓冲。
            let wide_len = unsafe {
                MultiByteToWideChar(
                    code_page,
                    MB_ERR_INVALID_CHARS,
                    bytes.as_ptr(),
                    len,
                    std::ptr::null_mut(),
                    0,
                )
            };
            if wide_len > 0 {
                let mut wide = vec![0u16; wide_len as usize];
                let written = unsafe {
                    MultiByteToWideChar(
                        code_page,
                        MB_ERR_INVALID_CHARS,
                        bytes.as_ptr(),
                        len,
                        wide.as_mut_ptr(),
                        wide_len,
                    )
                };
                if written > 0 {
                    return String::from_utf16_lossy(&wide[..written as usize]);
                }
            }
        }
    }

    String::from_utf8_lossy(bytes).into_owned()
}

/**
 * 解析并校验请求指定的执行工作目录，禁止越界访问 `work_dir` 之外的路径。
 *
 * @param work_dir `talon` 主工作目录
 * @param requested 请求传入的工作目录路径（为空时默认使用 `work_dir`）
 * @return 校验通过后的有效目录路径
 */
fn resolve_working_dir(work_dir: &Path, requested: &str) -> Result<PathBuf, String> {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        return Ok(work_dir.to_path_buf());
    }

    let root_canon = std::fs::canonicalize(work_dir)
        .map_err(|err| format!("Invalid base work_dir '{}': {err}", work_dir.display()))?;
    let candidate = {
        let p = Path::new(trimmed);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            work_dir.join(p)
        }
    };
    let target_canon = std::fs::canonicalize(&candidate)
        .map_err(|err| format!("Invalid working directory '{trimmed}': {err}"))?;
    if !target_canon.is_dir() {
        return Err(format!(
            "Invalid working directory '{trimmed}': not a directory"
        ));
    }
    if !target_canon.starts_with(&root_canon) {
        return Err(format!(
            "Invalid working directory '{trimmed}': escapes talon work_dir"
        ));
    }
    Ok(target_canon)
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
            working_dir: String::new(),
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
            working_dir: String::new(),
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
            working_dir: String::new(),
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
            working_dir: String::new(),
        };

        let res = execute_shell(&req, &work_dir).await;
        assert_eq!(res.exit_code, -1);
        assert!(res.error.contains("must not be empty"));

        let _ = fs::remove_dir_all(work_dir);
    }

    #[tokio::test]
    async fn execute_shell_preserves_utf8_chinese_stdout_and_stderr() {
        let dir = temp_work_dir("utf8-zh");
        let work_dir = dir.resolve("");
        #[cfg(windows)]
        let script = "Write-Output '中文输出测试'; [Console]::Error.WriteLine('中文错误输出')";
        #[cfg(not(windows))]
        let script = "printf '中文输出测试\\n'; printf '中文错误输出\\n' >&2";

        let req = ExecuteShellRequest {
            task_id: "task-5".to_string(),
            script: script.to_string(),
            timeout_seconds: 10,
            working_dir: String::new(),
        };

        let res = execute_shell(&req, &work_dir).await;
        assert_eq!(res.exit_code, 0);
        assert!(
            res.stdout.contains("中文输出测试"),
            "stdout={:?}",
            res.stdout
        );
        assert!(
            res.stderr.contains("中文错误输出"),
            "stderr={:?}",
            res.stderr
        );

        let _ = fs::remove_dir_all(work_dir);
    }

    #[tokio::test]
    async fn execute_shell_streaming_emits_incremental_chunks() {
        use super::execute_shell_streaming;
        use tokio::sync::mpsc;

        let dir = temp_work_dir("stream");
        let work_dir = dir.resolve("");
        #[cfg(windows)]
        let script = "Write-Output 'line-1'; Write-Output 'line-2'";
        #[cfg(not(windows))]
        let script = "printf 'line-1\\nline-2\\n'";

        let req = ExecuteShellRequest {
            task_id: "task-stream".to_string(),
            script: script.to_string(),
            timeout_seconds: 10,
            working_dir: String::new(),
        };

        let (tx, mut rx) = mpsc::channel(16);
        let res = execute_shell_streaming(&req, &work_dir, Some(tx)).await;
        assert_eq!(res.exit_code, 0);

        let mut chunks = Vec::new();
        while let Some(chunk) = rx.recv().await {
            chunks.push(chunk);
        }
        let combined: String = chunks.iter().map(|c| c.data.as_str()).collect();
        assert!(combined.contains("line-1"), "combined={combined:?}");
        assert!(combined.contains("line-2"), "combined={combined:?}");
        assert!(chunks.windows(2).all(|w| w[0].seq < w[1].seq));

        let _ = fs::remove_dir_all(work_dir);
    }

    #[tokio::test]
    async fn execute_shell_cancellable_terminates_running_process() {
        use super::execute_shell_cancellable;
        use tokio::sync::oneshot;

        let dir = temp_work_dir("cancel");
        let work_dir = dir.resolve("");
        #[cfg(windows)]
        let script = "Start-Sleep -Seconds 10";
        #[cfg(not(windows))]
        let script = "sleep 10";

        let req = ExecuteShellRequest {
            task_id: "task-cancel".to_string(),
            script: script.to_string(),
            timeout_seconds: 30,
            working_dir: String::new(),
        };

        let (cancel_tx, cancel_rx) = oneshot::channel();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let _ = cancel_tx.send(());
        });

        let res = execute_shell_cancellable(&req, &work_dir, None, Some(cancel_rx)).await;
        assert_eq!(res.exit_code, -1);
        assert!(res.error.contains("cancelled"), "error={}", res.error);

        let _ = fs::remove_dir_all(work_dir);
    }

    #[tokio::test]
    async fn read_stream_chunks_with_limit_truncates_utf8_safely() {
        use super::{TRUNCATED_NOTICE, read_stream_chunks_with_limit};
        use crate::protocol::v1::ShellOutputStream;
        use std::sync::Arc;
        use std::sync::atomic::AtomicI64;
        use tokio::sync::mpsc;

        let payload = "中文A".repeat(40);
        let reader = std::io::Cursor::new(payload.as_bytes().to_vec());
        let seq = Arc::new(AtomicI64::new(1));
        let (tx, mut rx) = mpsc::channel(8);

        let output = read_stream_chunks_with_limit(
            Some(reader),
            "task-limit".to_string(),
            ShellOutputStream::Stdout,
            seq,
            Some(tx),
            32,
        )
        .await;

        assert!(output.ends_with(TRUNCATED_NOTICE), "output={output:?}");
        assert!(output.len() <= 32 + TRUNCATED_NOTICE.len());

        let mut chunks = Vec::new();
        while let Some(chunk) = rx.recv().await {
            chunks.push(chunk.data);
        }
        assert_eq!(chunks.concat(), output);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn execute_shell_cancellable_terminates_grandchild_process_tree() {
        use super::execute_shell_cancellable;
        use tokio::sync::oneshot;

        let dir = temp_work_dir("cancel-tree");
        let work_dir = dir.resolve("");
        let pid_file = work_dir.join("grandchild.pid");
        let script = format!("sleep 30 & echo $! > \"{}\"; wait", pid_file.display());

        let req = ExecuteShellRequest {
            task_id: "task-cancel-tree".to_string(),
            script,
            timeout_seconds: 30,
            working_dir: String::new(),
        };

        let (cancel_tx, cancel_rx) = oneshot::channel();
        let pid_file_wait = pid_file.clone();
        tokio::spawn(async move {
            for _ in 0..40 {
                if pid_file_wait.exists() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            let _ = cancel_tx.send(());
        });

        let res = execute_shell_cancellable(&req, &work_dir, None, Some(cancel_rx)).await;
        assert_eq!(res.exit_code, -1);
        assert!(res.error.contains("cancelled"));

        let grandchild_pid: i32 = fs::read_to_string(&pid_file)
            .expect("pid file should exist")
            .trim()
            .parse()
            .expect("valid pid");
        // 给内核短暂时间完成信号递送与进程回收
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let alive = unsafe { libc::kill(grandchild_pid, 0) } == 0;
        assert!(
            !alive,
            "grandchild pid {grandchild_pid} should be terminated"
        );

        let _ = fs::remove_dir_all(work_dir);
    }

    #[tokio::test]
    async fn execute_shell_uses_custom_working_dir_inside_work_dir() {
        let dir = temp_work_dir("custom-wd");
        let work_dir = dir.resolve("");
        let sub_ws =
            crate::workspace::prepare_workspace(&work_dir, "pipe-wd-1").expect("prepare workspace");
        #[cfg(windows)]
        let script = "(Get-Location).Path";
        #[cfg(not(windows))]
        let script = "pwd";

        let req = ExecuteShellRequest {
            task_id: "task-custom-wd".to_string(),
            script: script.to_string(),
            timeout_seconds: 10,
            working_dir: sub_ws.to_string_lossy().into_owned(),
        };

        let res = execute_shell(&req, &work_dir).await;
        assert_eq!(res.exit_code, 0, "error={}", res.error);
        assert!(res.stdout.contains("pipe-wd-1"), "stdout={:?}", res.stdout);

        let _ = fs::remove_dir_all(work_dir);
    }

    #[tokio::test]
    async fn execute_shell_rejects_working_dir_outside_work_dir() {
        let dir = temp_work_dir("escape-wd");
        let work_dir = dir.resolve("");
        let req = ExecuteShellRequest {
            task_id: "task-escape-wd".to_string(),
            script: "echo nope".to_string(),
            timeout_seconds: 10,
            working_dir: "..".to_string(),
        };

        let res = execute_shell(&req, &work_dir).await;
        assert_eq!(res.exit_code, -1);
        assert!(
            res.error.contains("Invalid working directory"),
            "error={}",
            res.error
        );

        let _ = fs::remove_dir_all(work_dir);
    }
}
