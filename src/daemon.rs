use anyhow::Result;
use tracing::{info, warn};

use crate::config::TalonConfig;
use crate::context::TalonHome;
use crate::identity::DeviceIdentity;
use crate::ipc::{IpcRequest, IpcResponse, IpcServer};

/**
 * daemon 运行期对本地 IPC 暴露的只读状态快照。
 */
#[derive(Debug, Clone, PartialEq, Eq)]
struct DaemonState {
    home: String,
    work_dir: String,
    public_key: String,
    enc_public_key: String,
}

/**
 * 启动并运行 talon 前台守护进程，监听本地 IPC 并在收到退出信号时优雅关闭。
 *
 * @param home 已初始化的 talon 主目录
 * @param config 已校验的运行时配置
 * @param identity 设备双密钥对身份
 * @return 正常退出返回 `Ok(())`，绑定或信号监听失败返回 `anyhow::Error`
 */
pub async fn run(home: &TalonHome, config: &TalonConfig, identity: &DeviceIdentity) -> Result<()> {
    let state = DaemonState {
        home: home.to_string(),
        work_dir: config.work_dir().display().to_string(),
        public_key: identity.public_key_base64url(),
        enc_public_key: identity.enc_public_key_base64url(),
    };

    let mut server = IpcServer::bind()?;
    info!(
        endpoint = %server.endpoint(),
        home = %state.home,
        work_dir = %state.work_dir,
        public_key = %state.public_key,
        enc_public_key = %state.enc_public_key,
        "Talon daemon started"
    );

    serve_until_shutdown(&mut server, &state).await?;
    info!("Talon daemon stopped");
    Ok(())
}

/**
 * 在本地 IPC 服务端上循环处理请求，直到接收到系统终止信号。
 *
 * @param server 已绑定的本地 IPC 服务端
 * @param state daemon 运行期状态快照
 * @return 信号监听异常时返回错误，正常关闭返回 `Ok(())`
 */
async fn serve_until_shutdown(server: &mut IpcServer, state: &DaemonState) -> Result<()> {
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);

    loop {
        tokio::select! {
            biased;
            res = &mut shutdown => {
                res?;
                break;
            }
            accepted = server.accept_once(|req| handle_request(state, req)) => {
                if let Err(err) = accepted {
                    warn!(error = %err, "Failed to handle IPC client request");
                }
            }
        }
    }

    Ok(())
}

/**
 * 处理单条本地 IPC 请求并生成响应。
 *
 * @param state daemon 运行期状态快照
 * @param req 收到的 IPC 请求
 * @return 对应的 IPC 响应
 */
fn handle_request(state: &DaemonState, req: IpcRequest) -> IpcResponse {
    match req {
        IpcRequest::Ping => IpcResponse::Pong,
        IpcRequest::Status => IpcResponse::Status {
            home: state.home.clone(),
            work_dir: state.work_dir.clone(),
            public_key: state.public_key.clone(),
            enc_public_key: state.enc_public_key.clone(),
        },
    }
}

/**
 * 等待进程退出信号（Ctrl+C 或 Unix SIGTERM）。
 *
 * @return 收到任一退出信号返回 `Ok(())`
 */
async fn shutdown_signal() -> Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate())?;
        tokio::select! {
            res = tokio::signal::ctrl_c() => res?,
            _ = sigterm.recv() => {},
        }
    }

    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{DaemonState, handle_request};
    use crate::ipc::{IpcRequest, IpcResponse};

    fn sample_state() -> DaemonState {
        DaemonState {
            home: "/tmp/talon-home".to_string(),
            work_dir: "/tmp/talon-work".to_string(),
            public_key: "ed25519-pub".to_string(),
            enc_public_key: "x25519-pub".to_string(),
        }
    }

    #[test]
    fn handle_request_responds_pong_to_ping() {
        let state = sample_state();
        assert_eq!(handle_request(&state, IpcRequest::Ping), IpcResponse::Pong);
    }

    #[test]
    fn handle_request_returns_daemon_status() {
        let state = sample_state();
        assert_eq!(
            handle_request(&state, IpcRequest::Status),
            IpcResponse::Status {
                home: state.home,
                work_dir: state.work_dir,
                public_key: state.public_key,
                enc_public_key: state.enc_public_key,
            }
        );
    }
}
