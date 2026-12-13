use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::identity::DeviceIdentity;

const HEADER_TIMESTAMP: &str = "X-Talon-Timestamp";
const REGISTER_PATH: &str = "/api/v1/devices/register";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/**
 * `engine` HTTP 客户端通信与响应解析错误。
 */
#[derive(Debug, Error)]
pub enum EngineClientError {
    #[error("Invalid engine base URL '{url}': {reason}")]
    InvalidBaseUrl { url: String, reason: String },

    #[error("Failed to build HTTP client: {source}")]
    BuildClient { source: reqwest::Error },

    #[error("HTTP request to engine failed: {source}")]
    RequestFailed { source: reqwest::Error },

    #[error("Engine returned HTTP {status} ({code}): {message}")]
    ApiError {
        status: u16,
        code: String,
        message: String,
    },

    #[error("Failed to parse engine response JSON (HTTP {status}): {source}")]
    InvalidResponse {
        status: u16,
        source: serde_json::Error,
    },

    #[error("Engine response missing data payload (HTTP {status})")]
    MissingData { status: u16 },
}

/**
 * `engine` 统一 API 响应包装结构。
 */
#[derive(Debug, Deserialize)]
struct ApiResponse<T> {
    code: String,
    message: String,
    data: Option<T>,
}

/**
 * 设备注册请求载荷（对齐 `engine` 的 `RegisterDeviceRequest`）。
 */
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RegisterDeviceRequest<'a> {
    enrollment_token: &'a str,
    name: &'a str,
    public_key: &'a str,
    enc_public_key: &'a str,
}

/**
 * 设备注册成功响应载荷（对齐 `engine` 的 `RegisterDeviceResponse`）。
 */
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(not(test), expect(dead_code))]
pub struct RegisterDeviceResponse {
    pub public_key: String,
    pub enc_public_key: String,
    pub name: String,
    pub registered_at: i64,
}

/**
 * 面向 `NoxFalcon Engine` 的异步 HTTP 客户端。
 */
#[cfg_attr(not(test), expect(dead_code))]
pub struct EngineClient {
    base_url: String,
    http: Client,
}

impl EngineClient {
    /**
     * 校验服务端基础 URL 并构建 HTTP 客户端。
     *
     * @param raw_base_url `engine` 服务端基础 URL（如 `http://127.0.0.1:8080`）
     * @return 构建成功的 `EngineClient`
     */
    #[cfg_attr(not(test), expect(dead_code))]
    pub fn new(raw_base_url: &str) -> Result<Self, EngineClientError> {
        let trimmed = raw_base_url.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return Err(EngineClientError::InvalidBaseUrl {
                url: raw_base_url.to_string(),
                reason: "base URL must not be empty".to_string(),
            });
        }
        if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
            return Err(EngineClientError::InvalidBaseUrl {
                url: raw_base_url.to_string(),
                reason: "must start with http:// or https://".to_string(),
            });
        }

        let http = Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|source| EngineClientError::BuildClient { source })?;

        Ok(Self {
            base_url: trimmed.to_string(),
            http,
        })
    }

    /**
     * 向 `engine` 提交一次性注册码与双公钥完成设备注册。
     *
     * @param identity 当前设备的双密钥对身份
     * @param enrollment_token 管理员签发的一次性注册码
     * @param name 设备显示名称
     * @return 注册成功返回 `RegisterDeviceResponse`
     */
    #[cfg_attr(not(test), expect(dead_code))]
    pub async fn register_device(
        &self,
        identity: &DeviceIdentity,
        enrollment_token: &str,
        name: &str,
    ) -> Result<RegisterDeviceResponse, EngineClientError> {
        let public_key = identity.public_key_base64url();
        let enc_public_key = identity.enc_public_key_base64url();
        let body = RegisterDeviceRequest {
            enrollment_token,
            name,
            public_key: &public_key,
            enc_public_key: &enc_public_key,
        };

        let url = format!("{}{}", self.base_url, REGISTER_PATH);
        let timestamp = current_unix_seconds();

        let resp = self
            .http
            .post(&url)
            .header(HEADER_TIMESTAMP, timestamp.to_string())
            .json(&body)
            .send()
            .await
            .map_err(|source| EngineClientError::RequestFailed { source })?;

        let status = resp.status().as_u16();
        let raw_bytes = resp
            .bytes()
            .await
            .map_err(|source| EngineClientError::RequestFailed { source })?;

        let parsed: ApiResponse<RegisterDeviceResponse> = serde_json::from_slice(&raw_bytes)
            .map_err(|source| EngineClientError::InvalidResponse { status, source })?;

        if !(200..300).contains(&status) || parsed.code != "OK" {
            return Err(EngineClientError::ApiError {
                status,
                code: parsed.code,
                message: parsed.message,
            });
        }

        parsed.data.ok_or(EngineClientError::MissingData { status })
    }
}

/**
 * 构造符合 `engine` `TalonRequestVerifier` 规范的待签名载荷：
 * `<METHOD>\n<PATH>\n<TIMESTAMP>\n<BODY_SHA256_HEX>`。
 *
 * @param method HTTP 方法（将自动转为大写）
 * @param path 请求路径（如 `/api/v1/devices/heartbeat`）
 * @param timestamp Unix 秒级时间戳
 * @param body 原始请求体字节切片
 * @return UTF-8 编码的待签名载荷
 */
#[cfg_attr(not(test), expect(dead_code))]
pub fn build_signing_payload(method: &str, path: &str, timestamp: i64, body: &[u8]) -> Vec<u8> {
    let digest = Sha256::digest(body);
    let body_hex = format!("{digest:x}");
    format!(
        "{}\n{}\n{}\n{}",
        method.to_ascii_uppercase(),
        path,
        timestamp,
        body_hex
    )
    .into_bytes()
}

/**
 * 获取当前 Unix 秒级时间戳。
 *
 * @return Unix 秒级时间戳
 */
#[cfg_attr(not(test), expect(dead_code))]
fn current_unix_seconds() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    i64::try_from(secs).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::{EngineClient, EngineClientError, RegisterDeviceResponse, build_signing_payload};
    use crate::context::TalonHome;
    use crate::identity::DeviceIdentity;
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn temp_home(label: &str) -> TalonHome {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("noxfalcon-talon-http-test-{label}-{nanos}"));
        TalonHome::init(&dir).expect("should create temp home")
    }

    #[test]
    fn new_rejects_empty_or_non_http_url() {
        assert!(matches!(
            EngineClient::new("   "),
            Err(EngineClientError::InvalidBaseUrl { .. })
        ));
        assert!(matches!(
            EngineClient::new("ftp://127.0.0.1:8080"),
            Err(EngineClientError::InvalidBaseUrl { .. })
        ));
        assert!(EngineClient::new("http://127.0.0.1:8080/").is_ok());
    }

    #[test]
    fn build_signing_payload_and_ed25519_signature_match_engine_format() {
        let home = temp_home("sign");
        let identity = DeviceIdentity::load_or_generate(&home).expect("should generate identity");

        let payload =
            build_signing_payload("post", "/api/v1/devices/heartbeat", 1_797_166_558, b"");
        let expected_empty_sha256 =
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        assert_eq!(
            String::from_utf8(payload.clone()).unwrap(),
            format!("POST\n/api/v1/devices/heartbeat\n1797166558\n{expected_empty_sha256}")
        );

        let sig_b64 = identity.sign_base64url(&payload);
        let sig_bytes: [u8; 64] = URL_SAFE_NO_PAD.decode(sig_b64).unwrap().try_into().unwrap();
        let pub_bytes: [u8; 32] = URL_SAFE_NO_PAD
            .decode(identity.public_key_base64url())
            .unwrap()
            .try_into()
            .unwrap();
        let verifying_key = VerifyingKey::from_bytes(&pub_bytes).unwrap();
        verifying_key
            .verify(&payload, &Signature::from_bytes(&sig_bytes))
            .expect("signature should verify with device public key");

        let _ = fs::remove_dir_all(home.resolve(""));
    }

    #[tokio::test]
    async fn register_device_sends_expected_http_request_and_parses_response() {
        let home = temp_home("register");
        let identity = DeviceIdentity::load_or_generate(&home).expect("should generate identity");

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("should bind local test server");
        let addr = listener.local_addr().unwrap();

        let expected_pub = identity.public_key_base64url();
        let expected_enc = identity.enc_public_key_base64url();
        let resp_pub = expected_pub.clone();
        let resp_enc = expected_enc.clone();

        let server_task = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            let req_text = String::from_utf8_lossy(&buf[..n]).to_string();

            assert!(req_text.starts_with("POST /api/v1/devices/register HTTP/1.1"));
            assert!(req_text.to_ascii_lowercase().contains("x-talon-timestamp:"));
            assert!(req_text.contains("\"enrollmentToken\":\"tok-123\""));
            assert!(req_text.contains("\"name\":\"workstation-01\""));

            let body = format!(
                r#"{{"code":"OK","message":"Created","data":{{"publicKey":"{resp_pub}","encPublicKey":"{resp_enc}","name":"workstation-01","registeredAt":1797166558}}}}"#
            );
            let http_resp = format!(
                "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(http_resp.as_bytes()).await.unwrap();
        });

        let client = EngineClient::new(&format!("http://{addr}")).unwrap();
        let res = client
            .register_device(&identity, "tok-123", "workstation-01")
            .await
            .expect("should register device");

        assert_eq!(
            res,
            RegisterDeviceResponse {
                public_key: expected_pub,
                enc_public_key: expected_enc,
                name: "workstation-01".to_string(),
                registered_at: 1_797_166_558,
            }
        );

        server_task.await.unwrap();
        let _ = fs::remove_dir_all(home.resolve(""));
    }
}
