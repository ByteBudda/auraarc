//! Хранилище паролей архивов: Windows Credential Manager (CredWrite/CredRead).
//! Пароли не лежат в открытом виде — шифруются DPAPI под текущего
//! пользователя, доступны только этому пользователю.

use std::path::Path;
use windows::core::PWSTR;
use windows::Win32::Foundation::FILETIME;
use windows::Win32::Security::Credentials::{
    CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
    CRED_TYPE_GENERIC,
};
use windows::core::PCWSTR;
use zeroize::{Zeroize, Zeroizing};

/// Имя записи в хранилище: «AuraArc:полный_путь_архива».
fn target_for(path: &Path) -> String {
    let canon = std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| path.to_string_lossy().to_string());
    format!("AuraArc:{canon}")
}

fn pw(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

/// Сохранить пароль архива в защищённое хранилище.
pub fn save_password(path: &Path, password: &str) -> Result<(), String> {
    let mut target = pw(&target_for(path));
    // blob — UTF-16 без нулевого терминатора; буферы с паролем затираем
    let mut blob: Vec<u16> = password.encode_utf16().collect();
    let mut blob_bytes = Zeroizing::new(Vec::with_capacity(blob.len() * 2));
    for c in &blob {
        blob_bytes.extend_from_slice(&c.to_le_bytes());
    }
    let cred = CREDENTIALW {
        Flags: Default::default(),
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR::from_raw(target.as_mut_ptr()),
        Comment: PWSTR::null(),
        LastWritten: FILETIME::default(),
        CredentialBlobSize: blob_bytes.len() as u32,
        CredentialBlob: blob_bytes.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        AttributeCount: 0,
        Attributes: std::ptr::null_mut(),
        TargetAlias: PWSTR::null(),
        UserName: PWSTR::null(),
    };
    let res = unsafe { CredWriteW(&cred, 0).map_err(|e| e.to_string()) };
    blob.zeroize();
    res
}

/// Прочитать сохранённый пароль (None — нет записи).
pub fn load_password(path: &Path) -> Option<Zeroizing<String>> {
    let target = pw(&target_for(path));
    let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
    let res = unsafe {
        CredReadW(PCWSTR::from_raw(target.as_ptr()), CRED_TYPE_GENERIC, 0, &mut cred)
    };
    if res.is_err() {
        return None;
    }
    let out = unsafe {
        let c = &*cred;
        let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
        // UTF-16LE → String; промежуточный буфер юнитов затираем
        let mut units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        CredFree(cred as *const _);
        let s = String::from_utf16_lossy(&units);
        units.zeroize();
        Zeroizing::new(s)
    };
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Удалить сохранённый пароль.
pub fn delete_password(path: &Path) {
    let target = pw(&target_for(path));
    unsafe {
        let _ = CredDeleteW(PCWSTR::from_raw(target.as_ptr()), CRED_TYPE_GENERIC, 0);
    }
}
