#[cfg(windows)]
use std::io;
use std::path::Path;

use crate::identity::IdentityError;

/**
 * Windows 平台使用 DPAPI（`CryptProtectData`）加密密钥字节，绑定当前系统账户。
 *
 * @param plain 待加密明文字节
 * @param path 目标密钥路径（用于错误上下文）
 * @return DPAPI 加密后的密文字节
 */
#[cfg(windows)]
pub(super) fn protect_bytes(plain: &[u8], path: &Path) -> Result<Vec<u8>, IdentityError> {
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
pub(super) fn unprotect_bytes(cipher: &[u8], path: &Path) -> Result<Vec<u8>, IdentityError> {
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
pub(super) fn protect_bytes(plain: &[u8], _path: &Path) -> Result<Vec<u8>, IdentityError> {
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
pub(super) fn unprotect_bytes(raw: &[u8], _path: &Path) -> Result<Vec<u8>, IdentityError> {
    Ok(raw.to_vec())
}

/**
 * 在 Unix 系统上将密钥文件权限收紧为仅属主可读写（`0600`）。
 *
 * @param path 密钥文件路径
 * @return 成功返回 `Ok(())`
 */
#[cfg(unix)]
pub(super) fn restrict_permissions(path: &Path) -> Result<(), IdentityError> {
    use std::fs;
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
pub(super) fn restrict_permissions(_path: &Path) -> Result<(), IdentityError> {
    Ok(())
}
