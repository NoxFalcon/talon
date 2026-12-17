use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use prost::Message as _;
use thiserror::Error;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, Request};
use tracing::{debug, info, warn};

use crate::engine_client::build_signing_payload;
use crate::identity::DeviceIdentity;
use crate::protocol::v1::{Heartbeat, PrepareWorkspaceResult, TalonFrame, talon_frame::Payload};
use crate::shell;
use crate::workspace;

const WS_PATH: &str = "/api/v1/talon/ws";
const HEADER_TIMESTAMP: &str = "X-Talon-Timestamp";
const HEADER_PUBLIC_KEY: &str = "X-Talon-Public-Key";
const HEADER_SIGNATURE: &str = "X-Talon-Signature";
const PROTOCOL_VERSION: u32 = 1;
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(30);
const HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(75);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const INITIAL_BACKOFF: Duration = Duration::from_secs(2);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/**
 * `talon` WebSocket 长连接与心跳错误。
 */
#[derive(Debug, Error)]
pub enum WsError {
    #[error("Invalid engine base URL '{url}': {reason}")]
    InvalidUrl { url: String, reason: String },

    #[error("Failed to build WebSocket handshake request: {0}")]
    BuildRequest(#[from] tokio_tungstenite::tungstenite::Error),

    #[error("Invalid handshake header value: {0}")]
    InvalidHeader(#[from] tokio_tungstenite::tungstenite::http::header::InvalidHeaderValue),
}

/**
 * 后台 WebSocket 保活循环：当 `server_url` 就绪时自动建立带签名长连接并定时发送 Protobuf 心跳。
 *
 * @param identity 设备双密钥对身份
 * @param server_url_rx 服务端基础 URL 变更通知通道
 * @param shutdown_rx 进程退出信号通知通道
 */
pub async fn run_loop(
    identity: Arc<DeviceIdentity>,
    work_dir: PathBuf,
    mut server_url_rx: watch::Receiver<Option<String>>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut backoff = INITIAL_BACKOFF;

    loop {
        if *shutdown_rx.borrow() {
            break;
        }

        let current_url = server_url_rx.borrow().clone();
        let Some(base_url) = current_url else {
            tokio::select! {
                _ = shutdown_rx.changed() => break,
                res = server_url_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                }
            }
            continue;
        };

        let session_started = tokio::time::Instant::now();
        let result = connect_and_serve(
            &base_url,
            &identity,
            &work_dir,
            &mut server_url_rx,
            &mut shutdown_rx,
        )
        .await;
        if *shutdown_rx.borrow() {
            break;
        }

        if session_started.elapsed() >= HEARTBEAT_INTERVAL {
            backoff = INITIAL_BACKOFF;
        }

        match result {
            Ok(SessionExit::UrlChanged) => {
                backoff = INITIAL_BACKOFF;
                continue;
            }
            Ok(SessionExit::Closed) => {
                warn!(
                    retry_secs = backoff.as_secs(),
                    "Engine WebSocket closed; reconnecting"
                );
            }
            Err(err) => {
                warn!(error = %err, retry_secs = backoff.as_secs(), "Engine WebSocket error; reconnecting");
            }
        }

        tokio::select! {
            _ = shutdown_rx.changed() => break,
            _ = server_url_rx.changed() => {
                backoff = INITIAL_BACKOFF;
            }
            _ = tokio::time::sleep(backoff) => {
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        }
    }
}

enum SessionExit {
    Closed,
    UrlChanged,
}

/**
 * 建立单次 WebSocket 会话并维持心跳收发，直到连接断开、URL 变更或收到退出信号。
 *
 * @param base_url `engine` 基础 URL
 * @param identity 设备身份
 * @param server_url_rx URL 变更监听
 * @param shutdown_rx 退出监听
 * @return 会话结束原因
 */
async fn connect_and_serve(
    base_url: &str,
    identity: &DeviceIdentity,
    work_dir: &Path,
    server_url_rx: &mut watch::Receiver<Option<String>>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> anyhow::Result<SessionExit> {
    let ws_url = build_ws_url(base_url)?;
    let request = build_ws_request(&ws_url, identity, current_unix_seconds())?;

    let mut ws_stream = tokio::select! {
        _ = shutdown_rx.changed() => return Ok(SessionExit::Closed),
        res = server_url_rx.changed() => {
            if res.is_ok() {
                return Ok(SessionExit::UrlChanged);
            }
            return Ok(SessionExit::Closed);
        }
        res = tokio::time::timeout(CONNECT_TIMEOUT, connect_async(request)) => {
            match res {
                Ok(inner) => inner?.0,
                Err(_) => anyhow::bail!("WebSocket handshake timed out after {}s", CONNECT_TIMEOUT.as_secs()),
            }
        }
    };
    info!(url = %ws_url, "Connected to engine WebSocket");

    let (outbound_tx, mut outbound_rx) = mpsc::channel::<TalonFrame>(32);
    let active_tasks: Arc<Mutex<HashMap<String, oneshot::Sender<()>>>> =
        Arc::new(Mutex::new(HashMap::new()));

    let mut seq: u64 = 1;
    let first_hb = build_heartbeat_frame(seq, current_unix_seconds());
    tokio::time::timeout(
        IO_TIMEOUT,
        ws_stream.send(Message::Binary(first_hb.encode_to_vec().into())),
    )
    .await
    .map_err(|_| anyhow::anyhow!("Timed out sending initial heartbeat"))??;

    let mut last_activity = tokio::time::Instant::now();
    let mut ticker = tokio::time::interval(HEARTBEAT_INTERVAL);
    ticker.tick().await;

    loop {
        let liveness_deadline = last_activity + HEARTBEAT_TIMEOUT;
        tokio::select! {
            _ = shutdown_rx.changed() => {
                let _ = tokio::time::timeout(Duration::from_secs(2), ws_stream.close(None)).await;
                return Ok(SessionExit::Closed);
            }
            res = server_url_rx.changed() => {
                let _ = tokio::time::timeout(Duration::from_secs(2), ws_stream.close(None)).await;
                if res.is_ok() {
                    return Ok(SessionExit::UrlChanged);
                }
                return Ok(SessionExit::Closed);
            }
            _ = tokio::time::sleep_until(liveness_deadline) => {
                warn!(
                    timeout_secs = HEARTBEAT_TIMEOUT.as_secs(),
                    "Engine WebSocket heartbeat timed out; reconnecting"
                );
                let _ = tokio::time::timeout(Duration::from_secs(2), ws_stream.close(None)).await;
                return Ok(SessionExit::Closed);
            }
            _ = ticker.tick() => {
                seq = seq.wrapping_add(1);
                let frame = build_heartbeat_frame(seq, current_unix_seconds());
                tokio::time::timeout(
                    IO_TIMEOUT,
                    ws_stream.send(Message::Binary(frame.encode_to_vec().into())),
                )
                .await
                .map_err(|_| anyhow::anyhow!("Timed out sending heartbeat"))??;
            }
            Some(outbound) = outbound_rx.recv() => {
                tokio::time::timeout(
                    IO_TIMEOUT,
                    ws_stream.send(Message::Binary(outbound.encode_to_vec().into())),
                )
                .await
                .map_err(|_| anyhow::anyhow!("Timed out sending outbound frame"))??;
            }
            msg = ws_stream.next() => {
                match msg {
                    Some(Ok(Message::Binary(bytes))) => {
                        last_activity = tokio::time::Instant::now();
                        handle_incoming_frame(&bytes, work_dir, &outbound_tx, &active_tasks);
                    }
                    Some(Ok(Message::Ping(data))) => {
                        last_activity = tokio::time::Instant::now();
                        tokio::time::timeout(IO_TIMEOUT, ws_stream.send(Message::Pong(data)))
                            .await
                            .map_err(|_| anyhow::anyhow!("Timed out sending pong"))??;
                    }
                    Some(Ok(Message::Pong(_))) => {
                        last_activity = tokio::time::Instant::now();
                    }
                    Some(Ok(Message::Close(_))) | None => return Ok(SessionExit::Closed),
                    Some(Ok(_)) => {
                        last_activity = tokio::time::Instant::now();
                    }
                    Some(Err(err)) => return Err(err.into()),
                }
            }
        }
    }
}

/**
 * 解析服务端下发的 Protobuf 二进制帧并分发处理。
 *
 * @param bytes 原始二进制帧载荷
 * @param work_dir 任务执行工作目录
 * @param outbound_tx 异步回执发送通道
 */
fn handle_incoming_frame(
    bytes: &[u8],
    work_dir: &Path,
    outbound_tx: &mpsc::Sender<TalonFrame>,
    active_tasks: &Arc<Mutex<HashMap<String, oneshot::Sender<()>>>>,
) {
    let frame = match TalonFrame::decode(bytes) {
        Ok(f) => f,
        Err(err) => {
            warn!(error = %err, "Failed to decode protobuf frame from engine");
            return;
        }
    };

    match frame.payload {
        Some(Payload::HeartbeatAck(ack)) => {
            debug!(id = %frame.id, server_time = ack.server_time, "Received heartbeat ack");
        }
        Some(Payload::ExecuteShellRequest(req)) => {
            let work_dir = work_dir.to_path_buf();
            let outbound_tx = outbound_tx.clone();
            let active_tasks = Arc::clone(active_tasks);
            let frame_id = frame.id;
            let task_id = req.task_id.clone();
            let (cancel_tx, cancel_rx) = oneshot::channel();
            if let Ok(mut map) = active_tasks.lock() {
                map.insert(task_id.clone(), cancel_tx);
            }
            info!(task_id = %req.task_id, "Executing shell request from engine");
            tokio::spawn(async move {
                let (chunk_tx, mut chunk_rx) =
                    mpsc::channel::<crate::protocol::v1::ExecuteShellOutputChunk>(32);
                let chunk_outbound_tx = outbound_tx.clone();
                let forward_task = tokio::spawn(async move {
                    while let Some(chunk) = chunk_rx.recv().await {
                        let chunk_frame = TalonFrame {
                            protocol_version: PROTOCOL_VERSION,
                            id: format!("{}-chunk-{}", chunk.task_id, chunk.seq),
                            timestamp: current_unix_seconds(),
                            payload: Some(Payload::ExecuteShellOutputChunk(chunk)),
                        };
                        if chunk_outbound_tx.send(chunk_frame).await.is_err() {
                            break;
                        }
                    }
                });

                let result = shell::execute_shell_cancellable(
                    &req,
                    &work_dir,
                    Some(chunk_tx),
                    Some(cancel_rx),
                )
                .await;
                if let Ok(mut map) = active_tasks.lock() {
                    map.remove(&task_id);
                }
                let _ = forward_task.await;

                let reply = TalonFrame {
                    protocol_version: PROTOCOL_VERSION,
                    id: frame_id,
                    timestamp: result.finished_at,
                    payload: Some(Payload::ExecuteShellResult(result)),
                };
                if outbound_tx.send(reply).await.is_err() {
                    debug!("Dropped shell execution result because WebSocket session closed");
                }
            });
        }
        Some(Payload::CancelTaskRequest(req)) => {
            info!(task_id = %req.task_id, "Cancelling shell task per engine request");
            if let Ok(mut map) = active_tasks.lock()
                && let Some(cancel_tx) = map.remove(&req.task_id)
            {
                let _ = cancel_tx.send(());
            }
        }
        Some(Payload::PrepareWorkspaceRequest(req)) => {
            let work_dir = work_dir.to_path_buf();
            let outbound_tx = outbound_tx.clone();
            let frame_id = frame.id;
            info!(
                request_id = %req.request_id,
                pipeline_id = %req.pipeline_id,
                "Preparing pipeline workspace per engine request"
            );
            tokio::spawn(async move {
                let request_id = req.request_id.clone();
                let pipeline_id = req.pipeline_id.clone();
                let prepare_res = tokio::task::spawn_blocking(move || {
                    workspace::prepare_workspace(&work_dir, &pipeline_id)
                })
                .await;

                let result = match prepare_res {
                    Ok(Ok(path)) => PrepareWorkspaceResult {
                        request_id,
                        workspace_path: path.to_string_lossy().into_owned(),
                        error: String::new(),
                    },
                    Ok(Err(err)) => PrepareWorkspaceResult {
                        request_id,
                        workspace_path: String::new(),
                        error: err,
                    },
                    Err(err) => PrepareWorkspaceResult {
                        request_id,
                        workspace_path: String::new(),
                        error: format!("workspace preparation task failed: {err}"),
                    },
                };

                let reply = TalonFrame {
                    protocol_version: PROTOCOL_VERSION,
                    id: frame_id,
                    timestamp: current_unix_seconds(),
                    payload: Some(Payload::PrepareWorkspaceResult(result)),
                };
                if outbound_tx.send(reply).await.is_err() {
                    debug!("Dropped prepare workspace result because WebSocket session closed");
                }
            });
        }
        _ => {}
    }
}

/**
 * 将 `engine` HTTP(S) 基础 URL 转换为对应的 WebSocket 端点地址。
 *
 * @param base_url `engine` 基础 URL
 * @return `ws://` 或 `wss://` 开头的完整端点 URL
 */
pub fn build_ws_url(base_url: &str) -> Result<String, WsError> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if let Some(rest) = trimmed.strip_prefix("http://") {
        return Ok(format!("ws://{rest}{WS_PATH}"));
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        return Ok(format!("wss://{rest}{WS_PATH}"));
    }
    Err(WsError::InvalidUrl {
        url: base_url.to_string(),
        reason: "must start with http:// or https://".to_string(),
    })
}

/**
 * 构造携带 `X-Talon-Timestamp`、`X-Talon-Public-Key` 与 `X-Talon-Signature` 的 WebSocket 握手请求。
 *
 * @param ws_url 完整 WebSocket URL
 * @param identity 设备双密钥对身份
 * @param timestamp Unix 秒级时间戳
 * @return 带签名的 HTTP 升级请求
 */
pub fn build_ws_request(
    ws_url: &str,
    identity: &DeviceIdentity,
    timestamp: i64,
) -> Result<Request<()>, WsError> {
    let mut request = ws_url.into_client_request()?;
    let payload = build_signing_payload("GET", WS_PATH, timestamp, b"");
    let signature = identity.sign_base64url(&payload);
    let public_key = identity.public_key_base64url();

    let headers = request.headers_mut();
    headers.insert(
        HEADER_TIMESTAMP,
        HeaderValue::from_str(&timestamp.to_string())?,
    );
    headers.insert(HEADER_PUBLIC_KEY, HeaderValue::from_str(&public_key)?);
    headers.insert(HEADER_SIGNATURE, HeaderValue::from_str(&signature)?);
    Ok(request)
}

/**
 * 构造 `TalonFrame` 心跳报文。
 *
 * @param seq 递增序号
 * @param timestamp Unix 秒级时间戳
 * @return 填充系统环境信息的 `TalonFrame`
 */
pub fn build_heartbeat_frame(seq: u64, timestamp: i64) -> TalonFrame {
    TalonFrame {
        protocol_version: PROTOCOL_VERSION,
        id: format!("hb-{seq}"),
        timestamp,
        payload: Some(Payload::Heartbeat(Heartbeat {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            agent_version: env!("CARGO_PKG_VERSION").to_string(),
        })),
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
    use super::{
        HEADER_PUBLIC_KEY, HEADER_SIGNATURE, HEADER_TIMESTAMP, WS_PATH, WsError,
        build_heartbeat_frame, build_ws_request, build_ws_url, connect_and_serve,
    };
    use crate::context::TalonHome;
    use crate::engine_client::build_signing_payload;
    use crate::identity::DeviceIdentity;
    use crate::protocol::v1::{HeartbeatAck, TalonFrame, talon_frame::Payload};
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    use futures_util::{SinkExt, StreamExt};
    use prost::Message as _;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};
    use tokio::net::TcpListener;
    use tokio::sync::watch;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    fn temp_home(label: &str) -> TalonHome {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("noxfalcon-talon-ws-test-{label}-{nanos}"));
        TalonHome::init(&dir).expect("should create temp home")
    }

    #[test]
    fn build_ws_url_converts_http_and_https() {
        assert_eq!(
            build_ws_url("http://127.0.0.1:8080/").unwrap(),
            "ws://127.0.0.1:8080/api/v1/talon/ws"
        );
        assert_eq!(
            build_ws_url("https://engine.example.com").unwrap(),
            "wss://engine.example.com/api/v1/talon/ws"
        );
        assert!(matches!(
            build_ws_url("ftp://example.com"),
            Err(WsError::InvalidUrl { .. })
        ));
    }

    #[test]
    fn build_ws_request_attaches_valid_signed_headers() {
        let home = temp_home("headers");
        let identity = DeviceIdentity::load_or_generate(&home).unwrap();
        let req = build_ws_request(
            "ws://127.0.0.1:8080/api/v1/talon/ws",
            &identity,
            1_797_166_558,
        )
        .unwrap();

        let headers = req.headers();
        assert_eq!(
            headers.get(HEADER_TIMESTAMP).unwrap().to_str().unwrap(),
            "1797166558"
        );
        assert_eq!(
            headers.get(HEADER_PUBLIC_KEY).unwrap().to_str().unwrap(),
            identity.public_key_base64url()
        );

        let sig_b64 = headers.get(HEADER_SIGNATURE).unwrap().to_str().unwrap();
        let sig_bytes: [u8; 64] = URL_SAFE_NO_PAD.decode(sig_b64).unwrap().try_into().unwrap();
        let pub_bytes: [u8; 32] = URL_SAFE_NO_PAD
            .decode(identity.public_key_base64url())
            .unwrap()
            .try_into()
            .unwrap();
        let verifying_key = VerifyingKey::from_bytes(&pub_bytes).unwrap();
        let payload = build_signing_payload("GET", WS_PATH, 1_797_166_558, b"");
        verifying_key
            .verify(&payload, &Signature::from_bytes(&sig_bytes))
            .expect("WS handshake signature should verify");

        let _ = fs::remove_dir_all(home.resolve(""));
    }

    #[test]
    fn build_heartbeat_frame_populates_runtime_info() {
        let frame = build_heartbeat_frame(7, 1_797_166_558);
        assert_eq!(frame.protocol_version, 1);
        assert_eq!(frame.id, "hb-7");
        match frame.payload {
            Some(Payload::Heartbeat(hb)) => {
                assert_eq!(hb.os, std::env::consts::OS);
                assert_eq!(hb.arch, std::env::consts::ARCH);
                assert_eq!(hb.agent_version, env!("CARGO_PKG_VERSION"));
            }
            other => panic!("unexpected payload: {other:?}"),
        }
    }

    #[tokio::test]
    async fn ws_session_sends_heartbeat_and_receives_ack() {
        let home = temp_home("session");
        let identity = std::sync::Arc::new(DeviceIdentity::load_or_generate(&home).unwrap());
        let expected_pub = identity.public_key_base64url();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = accept_hdr_async(stream, move |req: &Request, resp: Response| {
                assert_eq!(req.uri().path(), WS_PATH);
                assert_eq!(
                    req.headers()
                        .get(HEADER_PUBLIC_KEY)
                        .unwrap()
                        .to_str()
                        .unwrap(),
                    expected_pub
                );
                assert!(req.headers().contains_key(HEADER_TIMESTAMP));
                assert!(req.headers().contains_key(HEADER_SIGNATURE));
                Ok(resp)
            })
            .await
            .unwrap();

            let msg = ws.next().await.unwrap().unwrap();
            let Message::Binary(bytes) = msg else {
                panic!("expected binary heartbeat frame");
            };
            let decoded = TalonFrame::decode(bytes.as_ref()).unwrap();
            assert!(matches!(decoded.payload, Some(Payload::Heartbeat(_))));

            let ack = TalonFrame {
                protocol_version: 1,
                id: decoded.id,
                timestamp: 1_797_166_559,
                payload: Some(Payload::HeartbeatAck(HeartbeatAck {
                    server_time: 1_797_166_559,
                })),
            };
            ws.send(Message::Binary(ack.encode_to_vec().into()))
                .await
                .unwrap();
            let _ = ws.close(None).await;
        });

        let (_url_tx, mut url_rx) = watch::channel(Some(format!("http://{addr}")));
        let (_shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let _ = connect_and_serve(
            &format!("http://{addr}"),
            &identity,
            &home.resolve(""),
            &mut url_rx,
            &mut shutdown_rx,
        )
        .await
        .expect("ws session should complete cleanly");

        server_task.await.unwrap();
        let _ = fs::remove_dir_all(home.resolve(""));
    }
}
