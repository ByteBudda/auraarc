//! UserChoice (Windows 10/11): программная установка ассоциации по
//! двойному клику. Проводник использует UserChoice в первую очередь; без
//! него Windows 11 показывает «Открыть с помощью…», а кэш иконок может
//! остаться с белыми листами.
//!
//! Запись UserChoice защищена хешем (XPAD/MD5-скрэмбл), который Windows
//! проверяет при чтении. Алгоритм открыт Mozilla (Firefox,
//! browser/components/shell/WindowsUserChoice.cpp, MPL-2.0) и воспроизведён
//! здесь: ProgId записывается, затем берётся время последней записи ключа
//! UserChoice (секунды и миллисекунды обнуляются — это делает хеш
//! устойчивым к последующей записи Hash в ту же минуту), из ext + SID +
//! ProgId + метки времени + служебной строки считается хеш и пишется
//! рядом. UCPD-драйвер блокирует правку СУЩЕСТВУЮЩЕГО UserChoice, поэтому
//! прежний ключ сначала переименовывается/удаляется.

use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_SUCCESS, FILETIME, HANDLE, SYSTEMTIME};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::Cryptography::{
    BCryptCloseAlgorithmProvider, BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash,
    BCryptHashData, BCryptOpenAlgorithmProvider, BCRYPT_ALG_HANDLE, BCRYPT_HASH_HANDLE,
    BCRYPT_MD5_ALGORITHM,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenUser, PSID, SID_AND_ATTRIBUTES, TOKEN_QUERY,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
    RegQueryInfoKeyW, RegRenameKey, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE,
    REG_NONE, REG_OPTION_NON_VOLATILE, REG_ROUTINE_FLAGS, REG_SAM_FLAGS, REG_SZ, RRF_RT_REG_NONE,
    RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToFileTime};
use windows_core::PWSTR;

use crate::startup;

/// Служебная строка Windows внутри хеша (константа версии Win10 1803+).
const USER_EXPERIENCE: &str =
    "User Choice set via Windows User Experience {D18B6DD5-6124-4341-9318-804003BAFA0B}";

fn pw(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Строковый SID текущего пользователя.
unsafe fn current_user_sid() -> Result<String, String> {
    let mut token = HANDLE::default();
    OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
        .map_err(|e| format!("OpenProcessToken: {e}"))?;
    let mut size = 0u32;
    let _ = GetTokenInformation(token, TokenUser, None, 0, &mut size);
    if size == 0 {
        return Err("GetTokenInformation: размер 0".into());
    }
    let mut buf = vec![0u8; size as usize];
    GetTokenInformation(
        token,
        TokenUser,
        Some(buf.as_mut_ptr() as *mut _),
        size,
        &mut size,
    )
    .map_err(|e| format!("GetTokenInformation: {e}"))?;
    let tu = buf.as_ptr() as *const SID_AND_ATTRIBUTES;
    let mut str_sid: PWSTR = PWSTR::null();
    ConvertSidToStringSidW(PSID((*tu).Sid.0), &mut str_sid)
        .map_err(|e| format!("ConvertSidToStringSidW: {e}"))?;
    let sid = str_sid.to_string();
    let _ = windows::Win32::Foundation::LocalFree(windows::Win32::Foundation::HLOCAL(
        str_sid.0 as *mut _,
    ));
    sid.map_err(|e| e.to_string())
}

/// MD5 через CNG (как в Firefox). Возвращает 4 DWORD в little-endian.
unsafe fn cng_md5(data: &[u8]) -> Result<[u32; 4], String> {
    let mut alg: BCRYPT_ALG_HANDLE = BCRYPT_ALG_HANDLE::default();
    BCryptOpenAlgorithmProvider(
        &mut alg,
        BCRYPT_MD5_ALGORITHM,
        PCWSTR::null(),
        windows::Win32::Security::Cryptography::BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
    )
    .ok()
    .map_err(|e| format!("BCryptOpenAlgorithmProvider: {e}"))?;
    let mut hh: BCRYPT_HASH_HANDLE = BCRYPT_HASH_HANDLE::default();
    let mut ok = BCryptCreateHash(alg, &mut hh, None, None, 0).is_ok();
    if ok {
        ok = BCryptHashData(hh, data, 0).is_ok();
    }
    let mut out = [0u8; 16];
    if ok {
        ok = BCryptFinishHash(hh, &mut out, 0).is_ok();
    }
    let _ = BCryptDestroyHash(hh);
    let _ = BCryptCloseAlgorithmProvider(alg, 0);
    if !ok {
        return Err("BCrypt MD5".into());
    }
    Ok([
        u32::from_le_bytes([out[0], out[1], out[2], out[3]]),
        u32::from_le_bytes([out[4], out[5], out[6], out[7]]),
        u32::from_le_bytes([out[8], out[9], out[10], out[11]]),
        u32::from_le_bytes([out[12], out[13], out[14], out[15]]),
    ])
}

fn word_swap(v: u32) -> u32 {
    v.rotate_left(16)
}

/// XPAD-скрэмбл (HashString из Firefox). Вход — UTF-16LE байты строки
/// вместе с нулевым терминатором.
fn xpad_hash(input_bytes: &[u8]) -> Option<String> {
    let md5 = unsafe { cng_md5(input_bytes) }.ok()?;
    const DWORDS_PER_BLOCK: usize = 2;
    let block_count = input_bytes.len() / (DWORDS_PER_BLOCK * 4);
    if block_count == 0 {
        return None;
    }
    let c0s: [[u32; 5]; 2] = [
        [md5[0] | 1, 0xCF98B111, 0x87085B9F, 0x12CEB96D, 0x257E1D83],
        [md5[1] | 1, 0xA27416F5, 0xD38396FF, 0x7C932B89, 0xBFA49F69],
    ];
    let c1s: [[u32; 5]; 2] = [
        [md5[0] | 1, 0xEF0569FB, 0x689B6B9F, 0x79F8A395, 0xC3EFEA97],
        [md5[1] | 1, 0xC31713DB, 0xDDCD1F0F, 0x59C3AF2D, 0x35BD1EC9],
    ];
    let mut h0: u32 = 0;
    let mut h1: u32 = 0;
    let mut h0_acc: u32 = 0;
    let mut h1_acc: u32 = 0;
    for i in 0..block_count {
        for j in 0..DWORDS_PER_BLOCK {
            let c0 = c0s[j];
            let c1 = c1s[j];
            let off = (i * DWORDS_PER_BLOCK + j) * 4;
            let input = u32::from_le_bytes([
                input_bytes[off],
                input_bytes[off + 1],
                input_bytes[off + 2],
                input_bytes[off + 3],
            ]);
            h0 = h0.wrapping_add(input);
            h0 = h0.wrapping_mul(c0[0]);
            h0 = word_swap(h0).wrapping_mul(c0[1]);
            h0 = word_swap(h0).wrapping_mul(c0[2]);
            h0 = word_swap(h0).wrapping_mul(c0[3]);
            h0 = word_swap(h0).wrapping_mul(c0[4]);
            h0_acc = h0_acc.wrapping_add(h0);

            h1 = h1.wrapping_add(input);
            h1 = word_swap(h1)
                .wrapping_mul(c1[1])
                .wrapping_add(h1.wrapping_mul(c1[0]));
            h1 = (h1 >> 16)
                .wrapping_mul(c1[2])
                .wrapping_add(h1.wrapping_mul(c1[3]));
            h1 = word_swap(h1).wrapping_mul(c1[4]).wrapping_add(h1);
            h1_acc = h1_acc.wrapping_add(h1);
        }
    }
    let hash_bytes: [u8; 8] = [
        (h0 ^ h1) as u8,
        ((h0 ^ h1) >> 8) as u8,
        ((h0 ^ h1) >> 16) as u8,
        ((h0 ^ h1) >> 24) as u8,
        (h0_acc ^ h1_acc) as u8,
        ((h0_acc ^ h1_acc) >> 8) as u8,
        ((h0_acc ^ h1_acc) >> 16) as u8,
        ((h0_acc ^ h1_acc) >> 24) as u8,
    ];
    Some(base64_8(hash_bytes))
}

/// Base64 (стандартный алфавит) для 8 байт — ровно 12 символов.
fn base64_8(b: [u8; 8]) -> String {
    const ALPHA: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(12);
    for chunk in b.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | (*chunk.get(2).unwrap_or(&0) as u32);
        out.push(ALPHA[(n >> 18) as usize & 63] as char);
        out.push(ALPHA[(n >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHA[(n >> 6) as usize & 63] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHA[n as usize & 63] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Входная строка хеша: ext + SID + ProgId + метка времени + служебная
/// строка, целиком в нижнем регистре.
fn format_user_choice(ext: &str, sid: &str, prog_id: &str, ft: FILETIME) -> String {
    format!(
        "{}{}{}{:08x}{:08x}{}",
        ext,
        sid,
        prog_id,
        { ft.dwHighDateTime },
        { ft.dwLowDateTime },
        USER_EXPERIENCE
    )
    .to_lowercase()
}

fn fileexts_key(ext: &str) -> String {
    format!(
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\.{}",
        ext
    )
}

/// Прочитать текущий UserChoice ProgId расширения (None — ключа нет).
unsafe fn user_choice_prog_id(ext: &str) -> Option<String> {
    let sub = pw(&fileexts_key(ext));
    let mut hk = HKEY::default();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        PCWSTR::from_raw(sub.as_ptr()),
        0,
        KEY_READ,
        &mut hk,
    ) != ERROR_SUCCESS
    {
        return None;
    }
    let res = get_subkey_sz(hk, "UserChoice", "ProgId");
    let _ = RegCloseKey(hk);
    res
}

unsafe fn get_subkey_sz(hk: HKEY, subkey: &str, name: &str) -> Option<String> {
    let sub_w = pw(subkey);
    let name_w = pw(name);
    let mut size: u32 = 0;
    let res = RegGetValueW(
        hk,
        PCWSTR::from_raw(sub_w.as_ptr()),
        PCWSTR::from_raw(name_w.as_ptr()),
        RRF_RT_REG_SZ,
        None,
        None,
        Some(&mut size),
    );
    if res != ERROR_SUCCESS || size == 0 {
        return None;
    }
    let mut buf = vec![0u16; (size as usize) / 2 + 1];
    let mut size = (buf.len() * 2) as u32;
    let res = RegGetValueW(
        hk,
        PCWSTR::from_raw(sub_w.as_ptr()),
        PCWSTR::from_raw(name_w.as_ptr()),
        RRF_RT_REG_SZ,
        None,
        Some(buf.as_mut_ptr() as *mut _),
        Some(&mut size),
    );
    if res != ERROR_SUCCESS {
        return None;
    }
    let len = (size as usize) / 2;
    let end = buf[..len].iter().position(|&c| c == 0).unwrap_or(len);
    Some(String::from_utf16_lossy(&buf[..end]))
}

/// Время последней записи ключа → FILETIME с обнулёнными секундами.
unsafe fn key_time_zeroed(hk: HKEY) -> Result<FILETIME, String> {
    let mut ft = FILETIME::default();
    RegQueryInfoKeyW(
        hk,
        PWSTR::null(),
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Some(&mut ft),
    )
    .ne(&ERROR_SUCCESS)
    .then(|| String::from("RegQueryInfoKeyW"))
    .map_or(Ok(()), Err)?;
    let mut st = SYSTEMTIME::default();
    FileTimeToSystemTime(&ft, &mut st).map_err(|e| format!("FileTimeToSystemTime: {e}"))?;
    st.wSecond = 0;
    st.wMilliseconds = 0;
    let mut ft2 = FILETIME::default();
    SystemTimeToFileTime(&st, &mut ft2).map_err(|e| format!("SystemTimeToFileTime: {e}"))?;
    Ok(ft2)
}

/// Установить UserChoice = {ext → prog_id} с корректным хешем.
/// Возвращает Ok(true), если значение изменилось.
pub unsafe fn set_user_choice(ext: &str, prog_id: &str) -> Result<bool, String> {
    if user_choice_prog_id(ext).as_deref() == Some(prog_id) {
        return Ok(false); // уже наш выбор
    }
    match write_user_choice(ext, prog_id) {
        Ok(()) => {
            // контрольная проверка: Windows пересчитает хеш от фактического
            // времени ключа; если секунды пересекли границу минуты — одна
            // повторная попытка
            let sid = current_user_sid()?;
            if verify_user_choice(ext, prog_id, &sid)
                || write_user_choice(ext, prog_id).is_ok() && verify_user_choice(ext, prog_id, &sid)
            {
                // Решающая проверка: спрашиваем У САМОЙ Windows, что она
                // считает текущим выбором. Самопроверка хеша не отличает
                // «принято» от «мы сами так посчитали»: если формат входной
                // строки отличается от ожидаемого Windows, она молча удалит
                // UserChoice при чтении, и маркер попытки заблокирует retry.
                match query_current_default(ext) {
                    Some(actual) if actual == prog_id => {
                        // OpenWithProgids в FileExts — так же делает Windows при
                        // ручном «Всегда открывать»
                        let _ = write_open_with_progids(ext, prog_id);
                        Ok(true)
                    }
                    // COM недоступен (проверить нечем) — не считаем провалом,
                    // чтобы не зацикливать попытки
                    None => {
                        let _ = write_open_with_progids(ext, prog_id);
                        Ok(true)
                    }
                    Some(other) => Err(format!(
                        ".{ext}: Windows вернул «{other}» вместо {prog_id} — UserChoice не принят"
                    )),
                }
            } else {
                Err(format!("хеш UserChoice .{ext} не сошёлся"))
            }
        }
        Err(e) => Err(e),
    }
}

/// Спросить Windows о текущем выборе: QueryCurrentDefault(.ext).
/// None — COM/интерфейс недоступен, проверить нельзя.
fn query_current_default(ext: &str) -> Option<String> {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
    use windows::Win32::UI::Shell::{
        ApplicationAssociationRegistration, IApplicationAssociationRegistration, AL_EFFECTIVE,
        AT_FILEEXTENSION,
    };
    unsafe {
        let Ok(reg) = CoCreateInstance::<_, IApplicationAssociationRegistration>(
            &ApplicationAssociationRegistration,
            None,
            CLSCTX_ALL,
        ) else {
            return None;
        };
        let q = pw(&format!(".{ext}"));
        let Ok(pwstr) =
            reg.QueryCurrentDefault(PCWSTR::from_raw(q.as_ptr()), AT_FILEEXTENSION, AL_EFFECTIVE)
        else {
            return None;
        };
        let s = pwstr.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(
            Some(pwstr.as_ptr() as *const core::ffi::c_void),
        );
        (!s.is_empty()).then_some(s)
    }
}

unsafe fn write_user_choice(ext: &str, prog_id: &str) -> Result<(), String> {
    let sid = current_user_sid()?;
    let base_w = pw(&fileexts_key(ext));
    let mut hk = HKEY::default();
    if RegCreateKeyExW(
        HKEY_CURRENT_USER,
        PCWSTR::from_raw(base_w.as_ptr()),
        0,
        PCWSTR::null(),
        REG_OPTION_NON_VOLATILE,
        REG_SAM_FLAGS(KEY_READ.0 | KEY_WRITE.0),
        None,
        &mut hk,
        None,
    ) != ERROR_SUCCESS
    {
        return Err(format!("нет ключа FileExts\\.{ext}"));
    }

    // UCPD блокирует правку существующего UserChoice — переименовываем и
    // удаляем его, создаём заново
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp_name = pw(&format!("UserChoiceOld-{stamp:032x}"));
    let renamed = RegRenameKey(
        hk,
        PCWSTR::from_raw(pw("UserChoice").as_ptr()),
        PCWSTR::from_raw(temp_name.as_ptr()),
    ) == ERROR_SUCCESS;
    if renamed {
        let _ = RegDeleteTreeW(hk, PCWSTR::from_raw(temp_name.as_ptr()));
    } else {
        let _ = RegDeleteTreeW(hk, PCWSTR::from_raw(pw("UserChoice").as_ptr()));
    }

    let res = (|| -> Result<(), String> {
        let mut uck = HKEY::default();
        if RegCreateKeyExW(
            hk,
            PCWSTR::from_raw(pw("UserChoice").as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            REG_SAM_FLAGS(KEY_READ.0 | KEY_WRITE.0),
            None,
            &mut uck,
            None,
        ) != ERROR_SUCCESS
        {
            return Err(format!("не удалось создать UserChoice для .{ext}"));
        }

        let pv = pw(prog_id);
        let pv_bytes = std::slice::from_raw_parts(pv.as_ptr() as *const u8, pv.len() * 2);
        let mut r = RegSetValueExW(
            uck,
            PCWSTR::from_raw(pw("ProgId").as_ptr()),
            0,
            REG_SZ,
            Some(pv_bytes),
        );
        if r != ERROR_SUCCESS {
            let _ = RegCloseKey(uck);
            return Err(format!("не удалось записать ProgId .{ext}: {r:?}"));
        }

        let ft2 = key_time_zeroed(uck)?;
        let input = format_user_choice(ext, &sid, prog_id, ft2);
        let input_w: Vec<u16> = input.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes: Vec<u8> = input_w.iter().flat_map(|c| c.to_le_bytes()).collect();
        let hash = xpad_hash(&bytes).ok_or("xpad_hash: пустой вход")?;

        let hv = pw(&hash);
        let hv_bytes = std::slice::from_raw_parts(hv.as_ptr() as *const u8, hv.len() * 2);
        r = RegSetValueExW(
            uck,
            PCWSTR::from_raw(pw("Hash").as_ptr()),
            0,
            REG_SZ,
            Some(hv_bytes),
        );
        let _ = RegCloseKey(uck);
        if r != ERROR_SUCCESS {
            return Err(format!("не удалось записать Hash .{ext}: {r:?}"));
        }
        Ok(())
    })();

    let _ = RegCloseKey(hk);
    res
}

/// Контрольная проверка хеша (как это делает Windows).
unsafe fn verify_user_choice(ext: &str, prog_id: &str, sid: &str) -> bool {
    let base_w = pw(&fileexts_key(ext));
    let mut hk = HKEY::default();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        PCWSTR::from_raw(base_w.as_ptr()),
        0,
        KEY_READ,
        &mut hk,
    ) != ERROR_SUCCESS
    {
        return false;
    }
    let mut uck = HKEY::default();
    let ok = if RegOpenKeyExW(
        hk,
        PCWSTR::from_raw(pw("UserChoice").as_ptr()),
        0,
        KEY_READ,
        &mut uck,
    ) == ERROR_SUCCESS
    {
        let stored = get_subkey_sz(hk, "UserChoice", "Hash");
        let ft2 = key_time_zeroed(uck);
        let _ = RegCloseKey(uck);
        if let (Some(stored), Ok(ft2)) = (stored, ft2) {
            let input = format_user_choice(ext, sid, prog_id, ft2);
            let input_w: Vec<u16> = input.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes: Vec<u8> = input_w.iter().flat_map(|c| c.to_le_bytes()).collect();
            match xpad_hash(&bytes) {
                Some(computed) => stored == computed,
                None => false,
            }
        } else {
            false
        }
    } else {
        false
    };
    let _ = RegCloseKey(hk);
    ok
}

/// OpenWithProgids в FileExts\.{ext} — так же, как это делает Windows при
/// ручном «Всегда открывать» (имя значения = ProgID, тип REG_NONE).
unsafe fn write_open_with_progids(ext: &str, prog_id: &str) -> Result<(), String> {
    let sub = pw(&format!(r"{}\OpenWithProgids", fileexts_key(ext)));
    let mut hk = HKEY::default();
    if RegCreateKeyExW(
        HKEY_CURRENT_USER,
        PCWSTR::from_raw(sub.as_ptr()),
        0,
        PCWSTR::null(),
        REG_OPTION_NON_VOLATILE,
        REG_SAM_FLAGS(KEY_READ.0 | KEY_WRITE.0),
        None,
        &mut hk,
        None,
    ) != ERROR_SUCCESS
    {
        return Err("нет ключа OpenWithProgids".into());
    }
    // есть ли уже такое имя значения (любого типа)?
    let pv = pw(prog_id);
    let mut size: u32 = 0;
    let exists = RegGetValueW(
        hk,
        PCWSTR::null(),
        PCWSTR::from_raw(pv.as_ptr()),
        RRF_RT_REG_NONE | REG_ROUTINE_FLAGS(0x00000008 /*RRF_RT_ANY*/),
        None,
        None,
        Some(&mut size),
    ) == ERROR_SUCCESS;
    if !exists {
        let _ = RegSetValueExW(hk, PCWSTR::from_raw(pv.as_ptr()), 0, REG_NONE, None);
    }
    let _ = RegCloseKey(hk);
    Ok(())
}

/// Починить UserChoice для всех ассоциированных форматов. Возвращает
/// число обновлённых. «Чужой» осознанный выбор (например, CABFolder для
/// .cab) не перебивается.
///
/// Если Windows отвергла наш UserChoice (ключ удалён) и маркер попытки
/// уже стоит — больше не переписываем и не рассылаем SHCNE_ASSOCCHANGED,
/// иначе каждое запуск приложения моргает значками.
/// Маркер «Windows отвергала нашу запись UserChoice»: unix-время попытки
/// в значении «attempted». Старые маркеры со значением «1» и записи старше
/// 24 часов считаются истёкшими — попытка разрешается снова. Без этого
/// .aura после первой неудачи навсегда оставался без UserChoice.
unsafe fn uc_marker(ext: &str) -> bool {
    let sub = pw(&format!(r"Software\AuraArc\UC\.{}", ext));
    let mut hk = HKEY::default();
    if RegOpenKeyExW(
        HKEY_CURRENT_USER,
        PCWSTR::from_raw(sub.as_ptr()),
        0,
        KEY_READ,
        &mut hk,
    ) != ERROR_SUCCESS
    {
        return false;
    }
    let pv = pw("attempted");
    let mut size: u32 = 0;
    let mut buf = [0u16; 32];
    let ok = RegGetValueW(
        hk,
        PCWSTR::null(),
        PCWSTR::from_raw(pv.as_ptr()),
        RRF_RT_REG_SZ,
        None,
        Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
        Some(&mut size),
    ) == ERROR_SUCCESS;
    let _ = RegCloseKey(hk);
    if !ok {
        return false;
    }
    let chars = &buf[..(size as usize / 2).min(buf.len())];
    let s = String::from_utf16_lossy(chars.split(|&c| c == 0).next().unwrap_or_default());
    let ts = s.trim().parse::<u64>().unwrap_or(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    ts > 0 && now.saturating_sub(ts) < 24 * 3600
}

unsafe fn set_uc_marker(ext: &str) {
    let sub = pw(&format!(r"Software\AuraArc\UC\.{}", ext));
    let mut hk = HKEY::default();
    if RegCreateKeyExW(
        HKEY_CURRENT_USER,
        PCWSTR::from_raw(sub.as_ptr()),
        0,
        PCWSTR::null(),
        REG_OPTION_NON_VOLATILE,
        REG_SAM_FLAGS(KEY_WRITE.0),
        None,
        &mut hk,
        None,
    ) != ERROR_SUCCESS
    {
        return;
    }
    let pv = pw("attempted");
    let data = pw(&format!(
        "{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    ));
    let bytes = std::slice::from_raw_parts(data.as_ptr() as *const u8, data.len() * 2);
    let _ = RegSetValueExW(hk, PCWSTR::from_raw(pv.as_ptr()), 0, REG_SZ, Some(bytes));
    let _ = RegCloseKey(hk);
}

pub fn repair_user_choice() -> usize {
    unsafe {
        let mut n = 0;
        for ext in crate::assoc::ASSOC_EXTS {
            let want = crate::assoc::prog_id(ext);
            // UserChoice ставим ТОЛЬКО для расширений, где наш ProgID реально
            // прописан в .ext (значит, пользователь включал ассоциацию).
            // Иначе мы молча перебиваем осознанный выбор пользователя
            // (7-Zip/WinRAR/Проводник) при каждом запуске.
            if !crate::assoc::is_associated(ext) {
                continue;
            }
            match user_choice_prog_id(ext) {
                Some(cur) if cur == want => continue,            // уже наш
                Some(other) if other == "CABFolder" => continue, // системный выбор не трогаем
                _ => {}
            }
            // Windows уже отвергала нашу попытку — не создаём цикл
            // «записали → удалено → снова записали» с морганием значков
            if uc_marker(ext) {
                continue;
            }
            match set_user_choice(ext, &want) {
                Ok(true) => {
                    set_uc_marker(ext);
                    n += 1;
                    startup::log(&format!("userchoice: .{ext} → {want}"));
                }
                Ok(false) => {}
                Err(e) => {
                    startup::log(&format!("userchoice: .{ext} ошибка: {e}"));
                }
            }
        }
        n
    }
}

/// Чистка осевших «UserChoiceOld-*»: если после RegRenameKey удаление
/// не удалось, ключ навсегда торчит в реестре. Пробегаемся по расширениям
/// с нашей ассоциацией и удаляем все такие подключи.
pub fn cleanup_stale_old() -> usize {
    unsafe {
        let mut removed = 0usize;
        for ext in crate::assoc::ASSOC_EXTS {
            let sub = pw(&fileexts_key(ext));
            let mut hk = HKEY::default();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR::from_raw(sub.as_ptr()),
                0,
                REG_SAM_FLAGS(KEY_READ.0 | KEY_WRITE.0),
                &mut hk,
            ) != windows::Win32::Foundation::WIN32_ERROR(0)
            {
                continue;
            }
            let mut idx = 0u32;
            loop {
                let mut name = [0u16; 64];
                let mut len = name.len() as u32;
                let r = RegEnumKeyExW(
                    hk,
                    idx,
                    PWSTR::from_raw(name.as_mut_ptr()),
                    &mut len,
                    None,
                    PWSTR::null(),
                    None,
                    None,
                );
                if r != windows::Win32::Foundation::WIN32_ERROR(0) {
                    break;
                }
                let key_name = String::from_utf16_lossy(&name[..len as usize]);
                if key_name.starts_with("UserChoiceOld-") {
                    let target = pw(&key_name);
                    if RegDeleteTreeW(hk, PCWSTR::from_raw(target.as_ptr()))
                        == windows::Win32::Foundation::WIN32_ERROR(0)
                    {
                        removed += 1;
                        startup::log(&format!("userchoice: удалён осевший {key_name} (.{})", ext));
                        // не инкрементируем idx: индексы сместились
                        continue;
                    }
                }
                idx += 1;
            }
            let _ = RegCloseKey(hk);
        }
        removed
    }
}
