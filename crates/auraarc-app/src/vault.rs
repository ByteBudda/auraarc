//! Очистка старых сохранённых паролей AuraArc из Windows Credential Manager.
//!
//! Раньше приложение сохраняло пароль архива, чтобы повторно открывать его без
//! запроса. Это поведение отключено: после обновления удаляем старые записи,
//! а новые пароли остаются только в памяти на время открытого архива/операции.

#[cfg(windows)]
use std::ptr::null_mut;
#[cfg(windows)]
use std::slice;

#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Security::Credentials::{
    CredDeleteW, CredEnumerateW, CredFree, CREDENTIALW, CRED_ENUMERATE_FLAGS,
};

/// Удалить только credentials, созданные прежней версией AuraArc.
/// Остальные записи Windows Credential Manager не затрагиваются.
#[cfg(windows)]
pub fn clear_legacy_passwords() -> usize {
    let mut count = 0u32;
    let mut credentials: *mut *mut CREDENTIALW = null_mut();
    let enumerated = unsafe {
        CredEnumerateW(
            PCWSTR::null(),
            CRED_ENUMERATE_FLAGS(0),
            &mut count,
            &mut credentials,
        )
    };
    if enumerated.is_err() || credentials.is_null() {
        return 0;
    }

    let entries = unsafe { slice::from_raw_parts(credentials, count as usize) };
    let mut removed = 0usize;
    for entry in entries {
        if entry.is_null() {
            continue;
        }
        let credential = unsafe { &**entry };
        let target = credential.TargetName.0;
        if target.is_null() {
            continue;
        }
        let is_auraarc = unsafe {
            let mut len = 0usize;
            while *target.add(len) != 0 {
                len += 1;
            }
            let name = String::from_utf16_lossy(slice::from_raw_parts(target, len));
            name.starts_with("AuraArc:")
        };
        if is_auraarc
            && unsafe { CredDeleteW(PCWSTR::from_raw(target), credential.Type, 0) }.is_ok()
        {
            removed += 1;
        }
    }

    unsafe { CredFree(credentials.cast()) };
    removed
}

/// Не-Windows: Windows Credential Manager нет, чистить нечего
/// (пароли и так не сохраняются на диск).
#[cfg(not(windows))]
pub fn clear_legacy_passwords() -> usize {
    0
}
