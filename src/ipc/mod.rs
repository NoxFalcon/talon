mod endpoint;
mod protocol;

use std::future::Future;
use std::io;
#[cfg(unix)]
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

pub use endpoint::default_endpoint;
pub use protocol::{IpcRequest, IpcResponse};

/**
 * 本地 IPC 通信错误。
 */
#[derive(Debug, Error)]
pub enum IpcError {
    #[error("Talon daemon is not running (endpoint: {endpoint})")]
    DaemonNotRunning { endpoint: String },

    #[error("Failed to bind IPC endpoint {endpoint}: {source}")]
    BindFailed { endpoint: String, source: io::Error },

    #[error("IPC I/O failed on {endpoint}: {source}")]
    IoFailed { endpoint: String, source: io::Error },

    #[error("Failed to serialize IPC message: {source}")]
    SerializeFailed { source: serde_json::Error },

    #[error("Failed to parse IPC message: {source}")]
    ParseFailed { source: serde_json::Error },

    #[error("IPC connection closed before response")]
    UnexpectedEof,
}

/**
 * 绑定在平台标准本地 IPC 端点上的服务端。
 */
pub struct IpcServer {
    endpoint: String,
    #[cfg(windows)]
    next_server: tokio::net::windows::named_pipe::NamedPipeServer,
    #[cfg(unix)]
    listener: tokio::net::UnixListener,
    #[cfg(unix)]
    socket_path: PathBuf,
}

impl IpcServer {
    /**
     * 在当前平台标准 IPC 端点上创建并监听服务端（不依赖 `--home`）。
     *
     * @return 绑定成功后的 `IpcServer`
     */
    pub fn bind() -> Result<Self, IpcError> {
        Self::bind_at(default_endpoint())
    }

    /**
     * 在指定 IPC 端点上创建并监听服务端。
     *
     * @param endpoint 目标命名管道或 Unix Socket 路径
     * @return 绑定成功后的 `IpcServer`
     */
    pub fn bind_at(endpoint: impl Into<String>) -> Result<Self, IpcError> {
        let endpoint = endpoint.into();

        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;

            // first_pipe_instance 确保同一主机同时只有一个 daemon 占用标准命名管道
            let next_server = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&endpoint)
                .map_err(|source| IpcError::BindFailed {
                    endpoint: endpoint.clone(),
                    source,
                })?;

            Ok(Self {
                endpoint,
                next_server,
            })
        }

        #[cfg(unix)]
        {
            let socket_path = PathBuf::from(&endpoint);
            if let Some(parent) = socket_path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent).map_err(|source| IpcError::BindFailed {
                    endpoint: endpoint.clone(),
                    source,
                })?;
            }
            if socket_path.exists() {
                let _ = std::fs::remove_file(&socket_path);
            }
            let listener = tokio::net::UnixListener::bind(&socket_path).map_err(|source| {
                IpcError::BindFailed {
                    endpoint: endpoint.clone(),
                    source,
                }
            })?;

            Ok(Self {
                endpoint,
                listener,
                socket_path,
            })
        }
    }

    /**
     * 获取当前监听的 IPC 端点描述文本。
     *
     * @return 端点字符串切片
     */
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /**
     * 接受单个客户端连接并交由异步处理闭包生成响应后写回。
     *
     * @param handler 异步请求处理闭包
     * @return 处理完成返回 `Ok(())`
     */
    pub async fn accept_once<F, Fut>(&mut self, handler: F) -> Result<(), IpcError>
    where
        F: FnOnce(IpcRequest) -> Fut,
        Fut: Future<Output = IpcResponse>,
    {
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ServerOptions;

            self.next_server
                .connect()
                .await
                .map_err(|source| IpcError::IoFailed {
                    endpoint: self.endpoint.clone(),
                    source,
                })?;

            let replacement = ServerOptions::new()
                .create(&self.endpoint)
                .map_err(|source| IpcError::BindFailed {
                    endpoint: self.endpoint.clone(),
                    source,
                })?;
            let connected = std::mem::replace(&mut self.next_server, replacement);
            handle_stream(connected, &self.endpoint, handler).await
        }

        #[cfg(unix)]
        {
            let (stream, _) =
                self.listener
                    .accept()
                    .await
                    .map_err(|source| IpcError::IoFailed {
                        endpoint: self.endpoint.clone(),
                        source,
                    })?;
            handle_stream(stream, &self.endpoint, handler).await
        }
    }
}

#[cfg(unix)]
impl Drop for IpcServer {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

/**
 * 通过平台标准本地 IPC 端点向运行中的 daemon 发送单次请求并读取响应。
 *
 * @param request 待发送的 IPC 请求
 * @return daemon 返回的 `IpcResponse`
 */
pub async fn send_request(request: &IpcRequest) -> Result<IpcResponse, IpcError> {
    let endpoint = default_endpoint();
    send_request_to(&endpoint, request).await
}

/**
 * 向指定本地 IPC 端点发送单次请求并读取响应。
 *
 * @param endpoint 目标命名管道或 Unix Socket 路径
 * @param request 待发送的 IPC 请求
 * @return daemon 返回的 `IpcResponse`
 */
pub async fn send_request_to(
    endpoint: &str,
    request: &IpcRequest,
) -> Result<IpcResponse, IpcError> {
    #[cfg(windows)]
    let stream = {
        use tokio::net::windows::named_pipe::ClientOptions;

        ClientOptions::new()
            .open(endpoint)
            .map_err(|source| map_connect_error(endpoint, source))?
    };

    #[cfg(unix)]
    let stream = tokio::net::UnixStream::connect(endpoint)
        .await
        .map_err(|source| map_connect_error(endpoint, source))?;

    let (reader, mut writer) = tokio::io::split(stream);
    write_json_line(&mut writer, request, endpoint).await?;
    read_json_line(reader, endpoint).await
}

/**
 * 在已建立的双工流上读取一行请求、调用处理器并写回一行响应。
 *
 * @param stream 本地 IPC 字节流
 * @param endpoint 端点描述（用于错误上下文）
 * @param handler 请求处理闭包
 * @return 处理结果
 */
async fn handle_stream<S, F, Fut>(stream: S, endpoint: &str, handler: F) -> Result<(), IpcError>
where
    S: AsyncRead + AsyncWrite + Unpin,
    F: FnOnce(IpcRequest) -> Fut,
    Fut: Future<Output = IpcResponse>,
{
    let (reader, mut writer) = tokio::io::split(stream);
    let req: IpcRequest = read_json_line(reader, endpoint).await?;
    let resp = handler(req).await;
    write_json_line(&mut writer, &resp, endpoint).await
}

/**
 * 将对象序列化为单行 JSON（以 `\n` 结尾）并写入异步流。
 *
 * @param writer 异步写入端
 * @param value 待序列化对象
 * @param endpoint 端点描述
 * @return 写入结果
 */
async fn write_json_line<W, T>(writer: &mut W, value: &T, endpoint: &str) -> Result<(), IpcError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let mut line =
        serde_json::to_string(value).map_err(|source| IpcError::SerializeFailed { source })?;
    line.push('\n');

    writer
        .write_all(line.as_bytes())
        .await
        .map_err(|source| IpcError::IoFailed {
            endpoint: endpoint.to_string(),
            source,
        })?;
    writer.flush().await.map_err(|source| IpcError::IoFailed {
        endpoint: endpoint.to_string(),
        source,
    })?;
    Ok(())
}

/**
 * 从异步流读取单行 JSON 并反序列化。
 *
 * @param reader 异步读取端
 * @param endpoint 端点描述
 * @return 反序列化后的目标对象
 */
async fn read_json_line<R, T>(reader: R, endpoint: &str) -> Result<T, IpcError>
where
    R: AsyncRead + Unpin,
    T: for<'de> Deserialize<'de>,
{
    let mut buf_reader = BufReader::new(reader);
    let mut line = String::new();
    let n = buf_reader
        .read_line(&mut line)
        .await
        .map_err(|source| IpcError::IoFailed {
            endpoint: endpoint.to_string(),
            source,
        })?;
    if n == 0 {
        return Err(IpcError::UnexpectedEof);
    }

    serde_json::from_str(&line).map_err(|source| IpcError::ParseFailed { source })
}

/**
 * 将连接未就绪类 I/O 错误映射为统一的 `DaemonNotRunning`。
 *
 * @param endpoint 端点描述
 * @param source 原始系统 I/O 错误
 * @return 映射后的 `IpcError`
 */
fn map_connect_error(endpoint: &str, source: io::Error) -> IpcError {
    match source.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => IpcError::DaemonNotRunning {
            endpoint: endpoint.to_string(),
        },
        _ => IpcError::IoFailed {
            endpoint: endpoint.to_string(),
            source,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{IpcError, IpcRequest, IpcResponse, IpcServer, send_request_to};
    use std::time::{SystemTime, UNIX_EPOCH};

    /**
     * 生成唯一测试用本地 IPC 端点，避免并行测试互相干扰。
     *
     * @param label 测试用例标识
     * @return 测试专用端点字符串
     */
    fn test_endpoint(label: &str) -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();

        #[cfg(windows)]
        {
            format!(r"\\.\pipe\noxfalcon-talon-test-{label}-{nanos}")
        }

        #[cfg(unix)]
        {
            std::env::temp_dir()
                .join(format!("noxfalcon-talon-test-{label}-{nanos}.sock"))
                .to_string_lossy()
                .into_owned()
        }
    }

    #[tokio::test]
    async fn ping_pong_roundtrip() {
        let endpoint = test_endpoint("ping");
        let mut server = IpcServer::bind_at(&endpoint).expect("should bind IPC endpoint");
        assert_eq!(server.endpoint(), endpoint);

        let server_task = tokio::spawn(async move {
            server
                .accept_once(|req| async move {
                    match req {
                        IpcRequest::Ping => IpcResponse::Pong,
                        _ => IpcResponse::Error {
                            message: "unexpected request".to_string(),
                        },
                    }
                })
                .await
        });

        let resp = send_request_to(&endpoint, &IpcRequest::Ping)
            .await
            .expect("should receive pong");
        assert_eq!(resp, IpcResponse::Pong);

        server_task
            .await
            .expect("server task should join")
            .expect("server should handle single request");
    }

    #[tokio::test]
    async fn send_request_fails_when_daemon_not_running() {
        let endpoint = test_endpoint("not-running");

        let err = send_request_to(&endpoint, &IpcRequest::Ping)
            .await
            .expect_err("should fail when daemon is not running");
        assert!(matches!(err, IpcError::DaemonNotRunning { .. }));
    }
}
