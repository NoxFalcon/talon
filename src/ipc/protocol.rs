use serde::{Deserialize, Serialize};

/**
 * CLI 发送给运行中 daemon 的本地 IPC 请求。
 */
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    Status,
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
        public_key: String,
        enc_public_key: String,
    },
    Error {
        message: String,
    },
}
