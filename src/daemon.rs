use std::sync::Arc;

use anyhow::Result;
use tokio::sync::watch;
use tracing::{info, warn};

use crate::config::TalonConfig;
use crate::context::TalonHome;
use crate::engine_client::EngineClient;
use crate::identity::DeviceIdentity;
use crate::ipc::{IpcRequest, IpcResponse, IpcServer};
use crate::registration::RegistrationState;
use crate::ws;

/**
 * daemon 运行期上下文与可变状态。
 */
struct DaemonState {
    home: TalonHome,
    work_dir: String,
    identity: Arc<DeviceIdentity>,
    registration: Option<RegistrationState>,
    server_url_tx: watch::Sender<Option<String>>,
}

/**
 * 启动并运行 talon 前台守护进程，监听本地 IPC 并在收到退出信号时优雅关闭。
 *
 * @param home 已初始化的 talon 主目录
 * @param config 已校验的运行时配置
 * @param identity 设备双密钥对身份
 * @return 正常退出返回 `Ok(())`，绑定或信号监听失败返回 `anyhow::Error`
 */
pub async fn run(home: TalonHome, config: &TalonConfig, identity: DeviceIdentity) -> Result<()> {
    let registration = RegistrationState::load(&home)?;
    let initial_server_url = config
        .server_url()
        .map(str::to_string)
        .or_else(|| registration.as_ref().map(|r| r.server_url.clone()));

    let identity = Arc::new(identity);
    let (server_url_tx, server_url_rx) = watch::channel(initial_server_url);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let mut state = DaemonState {
        home,
        work_dir: config.work_dir().display().to_string(),
        identity: Arc::clone(&identity),
        registration,
        server_url_tx,
    };

    let mut server = IpcServer::bind()?;
    info!(
        endpoint = %server.endpoint(),
        home = %state.home,
        work_dir = %state.work_dir,
        public_key = %state.identity.public_key_base64url(),
        enc_public_key = %state.identity.enc_public_key_base64url(),
        registered = state.registration.is_some(),
        "Talon daemon started"
    );

    let ws_task = tokio::spawn(ws::run_loop(
        identity,
        config.work_dir().to_path_buf(),
        server_url_rx,
        shutdown_rx,
    ));
    let serve_res = serve_until_shutdown(&mut server, &mut state).await;
    let _ = shutdown_tx.send(true);
    let _ = ws_task.await;
    serve_res?;

    info!("Talon daemon stopped");
    Ok(())
}

/**
 * 在本地 IPC 服务端上循环处理请求，直到接收到系统终止信号。
 *
 * @param server 已绑定的本地 IPC 服务端
 * @param state daemon 运行期状态
 * @return 信号监听异常时返回错误，正常关闭返回 `Ok(())`
 */
async fn serve_until_shutdown(server: &mut IpcServer, state: &mut DaemonState) -> Result<()> {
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
 * 异步处理单条本地 IPC 请求并生成响应。
 *
 * @param state daemon 运行期状态
 * @param req 收到的 IPC 请求
 * @return 对应的 IPC 响应
 */
async fn handle_request(state: &mut DaemonState, req: IpcRequest) -> IpcResponse {
    match req {
        IpcRequest::Ping => IpcResponse::Pong,
        IpcRequest::Status => IpcResponse::Status {
            home: state.home.to_string(),
            work_dir: state.work_dir.clone(),
            registered: state.registration.is_some(),
        },
        IpcRequest::Register {
            server_url,
            enrollment_token,
            name,
        } => handle_register(state, &server_url, &enrollment_token, &name).await,
    }
}

/**
 * 执行向 `engine` 注册设备的异步流程，并在成功后持久化注册状态。
 *
 * @param state daemon 运行期状态
 * @param server_url `engine` 基础 URL
 * @param enrollment_token 一次性设备注册码
 * @param name 设备名称
 * @return 注册结果对应的 `IpcResponse`
 */
async fn handle_register(
    state: &mut DaemonState,
    server_url: &str,
    enrollment_token: &str,
    name: &str,
) -> IpcResponse {
    let client = match EngineClient::new(server_url) {
        Ok(c) => c,
        Err(err) => {
            warn!(error = %err, "Rejected invalid engine URL during registration");
            return IpcResponse::Error {
                message: err.to_string(),
            };
        }
    };

    let registered = match client
        .register_device(&state.identity, enrollment_token, name)
        .await
    {
        Ok(res) => res,
        Err(err) => {
            warn!(error = %err, "Device registration with engine failed");
            return IpcResponse::Error {
                message: err.to_string(),
            };
        }
    };

    let next_state = RegistrationState {
        server_url: server_url.trim().trim_end_matches('/').to_string(),
        name: registered.name.clone(),
        public_key: registered.public_key.clone(),
        enc_public_key: registered.enc_public_key,
        registered_at: registered.registered_at,
    };

    if let Err(err) = next_state.save(&state.home) {
        warn!(error = %err, "Failed to persist registration state");
        return IpcResponse::Error {
            message: err.to_string(),
        };
    }

    if let Err(err) = TalonConfig::save_server_url(&state.home, &next_state.server_url) {
        warn!(error = %err, "Failed to persist server URL to config");
        return IpcResponse::Error {
            message: err.to_string(),
        };
    }

    info!(
        server_url = %next_state.server_url,
        name = %next_state.name,
        public_key = %next_state.public_key,
        "Device registered with engine"
    );
    let _ = state
        .server_url_tx
        .send(Some(next_state.server_url.clone()));
    state.registration = Some(next_state.clone());

    IpcResponse::Registered {
        server_url: next_state.server_url,
        name: next_state.name,
        registered_at: next_state.registered_at,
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
    use crate::context::TalonHome;
    use crate::identity::DeviceIdentity;
    use crate::ipc::{IpcRequest, IpcResponse};
    use crate::registration::RegistrationState;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn temp_home(label: &str) -> TalonHome {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("noxfalcon-talon-daemon-test-{label}-{nanos}"));
        TalonHome::init(&dir).expect("should create temp home")
    }

    fn sample_state(label: &str) -> DaemonState {
        let home = temp_home(label);
        let identity = std::sync::Arc::new(
            DeviceIdentity::load_or_generate(&home).expect("should generate identity"),
        );
        let (server_url_tx, _rx) = tokio::sync::watch::channel(None);
        DaemonState {
            work_dir: home.resolve("work").display().to_string(),
            home,
            identity,
            registration: None,
            server_url_tx,
        }
    }

    #[tokio::test]
    async fn handle_request_responds_pong_to_ping() {
        let mut state = sample_state("ping");
        assert_eq!(
            handle_request(&mut state, IpcRequest::Ping).await,
            IpcResponse::Pong
        );
        let _ = fs::remove_dir_all(state.home.resolve(""));
    }

    #[tokio::test]
    async fn handle_request_returns_daemon_status() {
        let mut state = sample_state("status");

        assert_eq!(
            handle_request(&mut state, IpcRequest::Status).await,
            IpcResponse::Status {
                home: state.home.to_string(),
                work_dir: state.work_dir.clone(),
                registered: false,
            }
        );
        let _ = fs::remove_dir_all(state.home.resolve(""));
    }

    #[tokio::test]
    async fn handle_request_registers_device_and_persists_state() {
        let mut state = sample_state("register");
        let expected_pub = state.identity.public_key_base64url();
        let expected_enc = state.identity.enc_public_key_base64url();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let resp_pub = expected_pub.clone();
        let resp_enc = expected_enc.clone();

        let server_task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = socket.read(&mut buf).await.unwrap();

            let body = format!(
                r#"{{"code":"OK","message":"Created","data":{{"publicKey":"{resp_pub}","encPublicKey":"{resp_enc}","name":"node-01","registeredAt":1797166558}}}}"#
            );
            let http_resp = format!(
                "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(http_resp.as_bytes()).await.unwrap();
        });

        let server_url = format!("http://{addr}/");
        let resp = handle_request(
            &mut state,
            IpcRequest::Register {
                server_url,
                enrollment_token: "tok-abc".to_string(),
                name: "node-01".to_string(),
            },
        )
        .await;

        assert_eq!(
            resp,
            IpcResponse::Registered {
                server_url: format!("http://{addr}"),
                name: "node-01".to_string(),
                registered_at: 1_797_166_558,
            }
        );
        assert!(state.registration.is_some());
        assert_eq!(
            RegistrationState::load(&state.home).unwrap(),
            state.registration
        );
        let cfg = crate::config::TalonConfig::load_or_init_with_default(
            &state.home,
            &state.home.resolve("work"),
        )
        .unwrap();
        assert_eq!(cfg.server_url(), Some(format!("http://{addr}").as_str()));

        server_task.await.unwrap();
        let _ = fs::remove_dir_all(state.home.resolve(""));
    }
}
