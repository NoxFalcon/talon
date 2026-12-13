use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519StaticSecret};

use crate::context::TalonHome;

const SECRETS_DIR: &str = "secrets";
#[cfg(windows)]
const KEYPAIR_FILE: &str = "device-keys.dpapi";
#[cfg(not(windows))]
const KEYPAIR_FILE: &str = "device-keys.json";
const SECRET_KEY_LEN: usize = 32;

/**
 * 设备双密钥对加载、生成与持久化错误。
 */
#[derive(Debug, Error)]
pub enum IdentityError {
    #[error("Failed to prepare secrets directory {path}: {source}")]
    CreateSecretsDir { path: PathBuf, source: io::Error },

    #[error("Failed to read device keypair file {path}: {source}")]
    ReadKeypair { path: PathBuf, source: io::Error },

    #[error("Failed to write device keypair file {path}: {source}")]
    WriteKeypair { path: PathBuf, source: io::Error },

    #[error("Failed to protect device keypair for {path}: {source}")]
    ProtectKeypair { path: PathBuf, source: io::Error },

    #[error("Failed to unprotect device keypair from {path}: {source}")]
    UnprotectKeypair { path: PathBuf, source: io::Error },

    #[error("Failed to parse device keypair file {path}: {source}")]
    ParseKeypair {
        path: PathBuf,
        source: serde_json::Error,
    },

    #[error("Failed to serialize device keypair: {source}")]
    SerializeKeypair { source: serde_json::Error },

    #[error("Invalid {key_name} key encoding in {path}: {reason}")]
    InvalidKeyMaterial {
        key_name: &'static str,
        path: PathBuf,
        reason: String,
    },
}

/**
 * 持久化在主目录中的双私钥载荷。
 */
#[derive(Debug, Serialize, Deserialize)]
struct StoredKeypair {
    ed25519_secret: String,
    x25519_secret: String,
}

/**
 * 设备双密钥对身份（Ed25519 签名密钥 + X25519 加密密钥）。
 */
pub struct DeviceIdentity {
    signing_key: SigningKey,
    verifying_key: VerifyingKey,
    enc_secret: X25519StaticSecret,
    enc_public: X25519PublicKey,
}

impl DeviceIdentity {
    /**
     * 从主目录加载已存在的双密钥对；若尚未生成则创建并持久化新的随机双密钥对。
     *
     * @param home 已初始化的 talon 主目录
     * @return 加载或新生成的设备身份，失败时返回 `IdentityError`
     */
    pub fn load_or_generate(home: &TalonHome) -> Result<Self, IdentityError> {
        let secrets_dir = home.resolve(SECRETS_DIR);
        let key_path = secrets_dir.join(KEYPAIR_FILE);

        if key_path.exists() {
            return Self::load_from_file(&key_path);
        }

        fs::create_dir_all(&secrets_dir).map_err(|source| IdentityError::CreateSecretsDir {
            path: secrets_dir,
            source,
        })?;

        let identity = Self::generate();
        identity.save_to_file(&key_path)?;
        Ok(identity)
    }

    /**
     * 获取无填充 Base64URL 编码的 32 字节 Ed25519 公钥（设备唯一标识与请求验签）。
     *
     * @return Base64URL（无填充）编码的 Ed25519 公钥
     */
    pub fn public_key_base64url(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.verifying_key.as_bytes())
    }

    /**
     * 获取无填充 Base64URL 编码的 32 字节 X25519 公钥（用于服务端向设备单向加密）。
     *
     * @return Base64URL（无填充）编码的 X25519 公钥
     */
    pub fn enc_public_key_base64url(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.enc_public.as_bytes())
    }

    /**
     * 使用设备 Ed25519 私钥对载荷签名，返回无填充 Base64URL 编码签名。
     *
     * @param payload 待签名字节切片
     * @return Base64URL（无填充）编码的 64 字节签名
     */
    #[cfg_attr(not(test), expect(dead_code))]
    pub fn sign_base64url(&self, payload: &[u8]) -> String {
        let signature = self.signing_key.sign(payload);
        URL_SAFE_NO_PAD.encode(signature.to_bytes())
    }

    /**
     * 使用操作系统密码学安全随机数生成器创建新的 Ed25519 + X25519 双密钥对。
     *
     * @return 新生成的 `DeviceIdentity`
     */
    fn generate() -> Self {
        let signing_key = SigningKey::generate(&mut OsRng);
        let verifying_key = signing_key.verifying_key();
        let enc_secret = X25519StaticSecret::random_from_rng(OsRng);
        let enc_public = X25519PublicKey::from(&enc_secret);

        Self {
            signing_key,
            verifying_key,
            enc_secret,
            enc_public,
        }
    }

    /**
     * 从指定文件读取并在当前平台上解密后解析双私钥。
     *
     * @param path 密钥文件路径
     * @return 还原后的 `DeviceIdentity`
     */
    fn load_from_file(path: &Path) -> Result<Self, IdentityError> {
        let raw_bytes = fs::read(path).map_err(|source| IdentityError::ReadKeypair {
            path: path.to_path_buf(),
            source,
        })?;
        let plain_bytes = unprotect_bytes(&raw_bytes, path)?;
        Self::from_json_bytes(&plain_bytes, path)
    }

    /**
     * 从明文 JSON 字节解析并校验双私钥。
     *
     * @param plain_bytes 明文 JSON 字节切片
     * @param path 密钥文件路径（用于错误定位）
     * @return 还原后的 `DeviceIdentity`
     */
    fn from_json_bytes(plain_bytes: &[u8], path: &Path) -> Result<Self, IdentityError> {
        let stored: StoredKeypair =
            serde_json::from_slice(plain_bytes).map_err(|source| IdentityError::ParseKeypair {
                path: path.to_path_buf(),
                source,
            })?;

        let ed_bytes = decode_secret_32("ed25519_secret", &stored.ed25519_secret, path)?;
        let x_bytes = decode_secret_32("x25519_secret", &stored.x25519_secret, path)?;

        let signing_key = SigningKey::from_bytes(&ed_bytes);
        let verifying_key = signing_key.verifying_key();
        let enc_secret = X25519StaticSecret::from(x_bytes);
        let enc_public = X25519PublicKey::from(&enc_secret);

        Ok(Self {
            signing_key,
            verifying_key,
            enc_secret,
            enc_public,
        })
    }

    /**
     * 将双私钥序列化并按当前平台安全策略保护后写入文件。
     *
     * @param path 目标密钥文件路径
     * @return 写入成功返回 `Ok(())`
     */
    fn save_to_file(&self, path: &Path) -> Result<(), IdentityError> {
        let stored = StoredKeypair {
            ed25519_secret: URL_SAFE_NO_PAD.encode(self.signing_key.to_bytes()),
            x25519_secret: URL_SAFE_NO_PAD.encode(self.enc_secret.to_bytes()),
        };
        let plain_bytes = serde_json::to_vec_pretty(&stored)
            .map_err(|source| IdentityError::SerializeKeypair { source })?;
        let protected = protect_bytes(&plain_bytes, path)?;

        fs::write(path, protected).map_err(|source| IdentityError::WriteKeypair {
            path: path.to_path_buf(),
            source,
        })?;

        restrict_permissions(path)?;
        Ok(())
    }
}

/**
 * 解码无填充 Base64URL 编码的 32 字节私钥。
 *
 * @param key_name 字段名（用于错误定位）
 * @param encoded 编码后的私钥字符串
 * @param path 密钥文件路径
 * @return 32 字节原始私钥
 */
fn decode_secret_32(
    key_name: &'static str,
    encoded: &str,
    path: &Path,
) -> Result<[u8; SECRET_KEY_LEN], IdentityError> {
    let bytes = URL_SAFE_NO_PAD.decode(encoded.trim()).map_err(|err| {
        IdentityError::InvalidKeyMaterial {
            key_name,
            path: path.to_path_buf(),
            reason: err.to_string(),
        }
    })?;

    bytes
        .try_into()
        .map_err(|v: Vec<u8>| IdentityError::InvalidKeyMaterial {
            key_name,
            path: path.to_path_buf(),
            reason: format!("expected {SECRET_KEY_LEN} bytes, got {}", v.len()),
        })
}

/**
 * Windows 平台使用 DPAPI（`CryptProtectData`）加密密钥字节，绑定当前系统账户。
 *
 * @param plain 待加密明文字节
 * @param path 目标密钥路径（用于错误上下文）
 * @return DPAPI 加密后的密文字节
 */
#[cfg(windows)]
fn protect_bytes(plain: &[u8], path: &Path) -> Result<Vec<u8>, IdentityError> {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };

    let len = u32::try_from(plain.len()).map_err(|_| IdentityError::ProtectKeypair {
        path: path.to_path_buf(),
        source: io::Error::new(io::ErrorKind::InvalidInput, "keypair payload too large"),
    })?;

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };

    // SAFETY: `in_blob` 指向有效的 `plain` 切片，输出缓冲区由 Win32 分配并在下方通过 `LocalFree` 释放
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            ptr::null(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(IdentityError::ProtectKeypair {
            path: path.to_path_buf(),
            source: io::Error::last_os_error(),
        });
    }

    // SAFETY: `CryptProtectData` 成功时 `out_blob.pbData` 指向长度 `cbData` 的有效内存
    let result = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let copied = slice.to_vec();
        LocalFree(out_blob.pbData.cast());
        copied
    };
    Ok(result)
}

/**
 * Windows 平台使用 DPAPI（`CryptUnprotectData`）解密密钥字节。
 *
 * @param cipher DPAPI 密文字节
 * @param path 来源密钥路径（用于错误上下文）
 * @return 解密后的明文字节
 */
#[cfg(windows)]
fn unprotect_bytes(cipher: &[u8], path: &Path) -> Result<Vec<u8>, IdentityError> {
    use std::ptr;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };

    let len = u32::try_from(cipher.len()).map_err(|_| IdentityError::UnprotectKeypair {
        path: path.to_path_buf(),
        source: io::Error::new(io::ErrorKind::InvalidInput, "encrypted keypair too large"),
    })?;

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: len,
        pbData: cipher.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };

    // SAFETY: `in_blob` 指向有效的 `cipher` 切片，输出缓冲区由 Win32 分配并在下方通过 `LocalFree` 释放
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            ptr::null_mut(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 {
        return Err(IdentityError::UnprotectKeypair {
            path: path.to_path_buf(),
            source: io::Error::last_os_error(),
        });
    }

    // SAFETY: `CryptUnprotectData` 成功时 `out_blob.pbData` 指向长度 `cbData` 的有效内存
    let result = unsafe {
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let copied = slice.to_vec();
        LocalFree(out_blob.pbData.cast());
        copied
    };
    Ok(result)
}

/**
 * 非 Windows 平台直接透传密钥字节（依赖文件权限控制访问）。
 *
 * @param plain 原始字节
 * @param _path 密钥文件路径
 * @return 拷贝后的字节向量
 */
#[cfg(not(windows))]
fn protect_bytes(plain: &[u8], _path: &Path) -> Result<Vec<u8>, IdentityError> {
    Ok(plain.to_vec())
}

/**
 * 非 Windows 平台直接透传密钥字节。
 *
 * @param raw 读取到的文件字节
 * @param _path 密钥文件路径
 * @return 拷贝后的字节向量
 */
#[cfg(not(windows))]
fn unprotect_bytes(raw: &[u8], _path: &Path) -> Result<Vec<u8>, IdentityError> {
    Ok(raw.to_vec())
}

/**
 * 在 Unix 系统上将密钥文件权限收紧为仅属主可读写（`0600`）。
 *
 * @param path 密钥文件路径
 * @return 成功返回 `Ok(())`
 */
#[cfg(unix)]
fn restrict_permissions(path: &Path) -> Result<(), IdentityError> {
    use std::os::unix::fs::PermissionsExt;

    let perms = fs::Permissions::from_mode(0o600);
    fs::set_permissions(path, perms).map_err(|source| IdentityError::WriteKeypair {
        path: path.to_path_buf(),
        source,
    })
}

/**
 * 非 Unix 平台无需调整 POSIX 模式位（Windows 已通过 DPAPI 加密保护）。
 *
 * @param _path 密钥文件路径
 * @return 固定返回 `Ok(())`
 */
#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) -> Result<(), IdentityError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{DeviceIdentity, IdentityError, KEYPAIR_FILE, SECRETS_DIR};
    use crate::context::TalonHome;
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use std::fs;
    use std::path::Path;
    use std::time::{SystemTime, UNIX_EPOCH};

    /**
     * 生成唯一临时主目录，避免并行测试互相干扰。
     *
     * @param label 测试用例标识
     * @return 已初始化的临时 `TalonHome`
     */
    fn temp_home(label: &str) -> TalonHome {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("noxfalcon-talon-id-test-{label}-{nanos}"));
        TalonHome::init(&dir).expect("should create temp home")
    }

    #[test]
    fn load_or_generate_persists_and_reloads_same_public_keys() {
        let home = temp_home("persist");

        let first = DeviceIdentity::load_or_generate(&home).expect("should generate identity");
        let pub1 = first.public_key_base64url();
        let enc1 = first.enc_public_key_base64url();

        // 32 字节无填充 Base64URL 公钥固定为 43 个字符且不含 '=' 填充
        assert_eq!(pub1.len(), 43);
        assert_eq!(enc1.len(), 43);
        assert!(!pub1.contains('='));
        assert!(!enc1.contains('='));
        assert_eq!(URL_SAFE_NO_PAD.decode(&pub1).unwrap().len(), 32);
        assert_eq!(URL_SAFE_NO_PAD.decode(&enc1).unwrap().len(), 32);

        // 验证磁盘文件在 Windows 下已加密（非明文 JSON）
        #[cfg(windows)]
        {
            let raw = fs::read(home.resolve(SECRETS_DIR).join(KEYPAIR_FILE))
                .expect("should read dpapi file");
            assert!(serde_json::from_slice::<serde_json::Value>(&raw).is_err());
        }

        let second = DeviceIdentity::load_or_generate(&home).expect("should reload identity");
        assert_eq!(second.public_key_base64url(), pub1);
        assert_eq!(second.enc_public_key_base64url(), enc1);

        let _ = fs::remove_dir_all(home.resolve(""));
    }

    #[test]
    fn from_json_bytes_rejects_invalid_key_length() {
        let invalid_json = format!(
            r#"{{"ed25519_secret":"{}","x25519_secret":"{}"}}"#,
            URL_SAFE_NO_PAD.encode([1u8; 16]),
            URL_SAFE_NO_PAD.encode([2u8; 32]),
        );

        let err = DeviceIdentity::from_json_bytes(invalid_json.as_bytes(), Path::new(KEYPAIR_FILE))
            .err()
            .expect("should reject 16-byte secret");
        assert!(matches!(
            err,
            IdentityError::InvalidKeyMaterial {
                key_name: "ed25519_secret",
                ..
            }
        ));
    }

    #[cfg(windows)]
    #[test]
    fn load_rejects_corrupted_dpapi_payload() {
        let home = temp_home("corrupt-dpapi");
        let secrets = home.resolve(SECRETS_DIR);
        fs::create_dir_all(&secrets).expect("should create secrets dir");
        fs::write(secrets.join(KEYPAIR_FILE), b"corrupted-dpapi-bytes")
            .expect("should write corrupted file");

        let err = DeviceIdentity::load_or_generate(&home)
            .err()
            .expect("should reject corrupted dpapi payload");
        assert!(matches!(err, IdentityError::UnprotectKeypair { .. }));

        let _ = fs::remove_dir_all(home.resolve(""));
    }
}
