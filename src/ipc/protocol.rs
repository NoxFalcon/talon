use serde::{Deserialize, Serialize};

/**
 * CLI 发送给运行中 daemon 的本地 IPC 请求。
 */
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    Status,
    Register {
        server_url: String,
        enrollment_token: String,
        name: String,
    },
}

/**
 * daemon 返回给 CLI 的本地 IPC 响应。
 */
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcResponse {
    Pong,
    Status {
        home: String,
        work_dir: String,
        registered: bool,
    },
    Registered {
        server_url: String,
        name: String,
        registered_at: i64,
    },
    Error {
        message: String,
    },
}
