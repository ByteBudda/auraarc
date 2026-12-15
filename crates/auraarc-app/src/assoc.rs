//! Ассоциации файлов (HKCU\Software\Classes): AuraArc как обработчик форматов
//! архивов. Права администратора не требуются — пишем только в HKCU.

use auraarc_ui::i18n::tr;
#[cfg(windows)]
use std::path::PathBuf;
#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::ERROR_SUCCESS;
#[cfg(windows)]
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_READ, KEY_SET_VALUE, REG_SZ,
    REG_VALUE_TYPE,
};

// Иконки форматов (многоразмерные .ico), встроенные в бинарник.
#[cfg(windows)]
const FORMAT_ICONS: &[(&str, &[u8])] = &[
    ("aura", include_bytes!("../assets/icons/arch-aura.ico")),
    ("7z", include_bytes!("../assets/icons/arch-7z.ico")),
    ("zip", include_bytes!("../assets/icons/arch-zip.ico")),
    ("tar", include_bytes!("../assets/icons/arch-tar.ico")),
    ("rar", include_bytes!("../assets/icons/arch-rar.ico")),
    ("cab", include_bytes!("../assets/icons/arch-cab.ico")),
    ("cpio", include_bytes!("../assets/icons/arch-cpio.ico")),
    ("lha", include_bytes!("../assets/icons/arch-lha.ico")),
    ("lzh", include_bytes!("../assets/icons/arch-lzh.ico")),
    ("ar", include_bytes!("../assets/icons/arch-ar.ico")),
    ("gz", include_bytes!("../assets/icons/arch-gz.ico")),
    ("tgz", include_bytes!("../assets/icons/arch-tgz.ico")),
    ("bz2", include_bytes!("../assets/icons/arch-bz2.ico")),
    ("tbz2", include_bytes!("../assets/icons/arch-tbz2.ico")),
    ("xz", include_bytes!("../assets/icons/arch-xz.ico")),
    ("txz", include_bytes!("../assets/icons/arch-txz.ico")),
    ("zst", include_bytes!("../assets/icons/arch-zst.ico")),
    ("tzst", include_bytes!("../assets/icons/arch-tzst.ico")),
    ("zstd", include_bytes!("../assets/icons/arch-zstd.ico")),
    ("jar", include_bytes!("../assets/icons/arch-jar.ico")),
    // zip-контейнеры под чужими именами — иконка общая с zip
    ("pk3", include_bytes!("../assets/icons/arch-zip.ico")),
    ("pk4", include_bytes!("../assets/icons/arch-zip.ico")),
    ("cbz", include_bytes!("../assets/icons/arch-zip.ico")),
    ("zipx", include_bytes!("../assets/icons/arch-zip.ico")),
];

/// Каталог извлечённых иконок форматов: %LOCALAPPDATA%\AuraArc\icons.
#[cfg(windows)]
fn icons_dir() -> Option<PathBuf> {
    let base = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    Some(base.join("AuraArc").join("icons"))
}

/// Записать иконки форматов на диск (встроенные в exe). Возвращает
/// число успешно записанных файлов.
#[cfg(windows)]
pub fn write_icon_files() -> usize {
    let Some(dir) = icons_dir() else { return 0 };
    let _ = std::fs::create_dir_all(&dir);
    let mut n = 0;
    for (ext, data) in FORMAT_ICONS {
        let p = dir.join(format!("arch-{ext}.ico"));
        // перезаписываем только отсутствующие или изменившиеся по размеру —
        // иначе каждый запуск трогает файлы и Проводник перерисовывает иконки
        let need = std::fs::metadata(&p)
            .map(|m| m.len() != data.len() as u64)
            .unwrap_or(true);
        if need && std::fs::write(&p, data).is_ok() {
            n += 1;
        }
    }
    n
}

/// Путь к иконке формата (после write_icon_files).
#[cfg(windows)]
fn icon_path(ext: &str) -> Option<PathBuf> {
    icons_dir().map(|d| d.join(format!("arch-{ext}.ico")))
}

/// Обновить DefaultIcon уже установленных ассоциаций на иконки форматов
/// (иконки форматов появились позже самих ассоциаций).
#[cfg(windows)]
pub fn repair_icons() -> usize {
    write_icon_files();
    let mut updated = 0;
    for ext in ASSOC_EXTS {
        if is_associated(ext) {
            if let Some(p) = icon_path(ext) {
                let v = format!("\"{}\"", p.to_string_lossy());
                let sub = format!("Software\\Classes\\{}\\DefaultIcon", prog_id(ext));
                // пишем только если значение реально отличается — иначе
                // SHChangeNotify каждый запуск заставляет значки моргать
                if get_value(&sub, None).as_deref() != Some(v.as_str())
                    && set_value(&sub, None, &v).is_ok()
                {
                    updated += 1;
                }
            }
        }
    }
    if updated > 0 {
        notify_shell_changed();
    }
    updated
}

/// Расширения, доступные для ассоциации (иконки arch-*.ico).
pub const ASSOC_EXTS: &[&str] = &[
    "aura", "7z", "zip", "tar", "rar", "cab", "cpio", "lha", "lzh", "ar", "gz", "tgz", "bz2",
    "tbz2", "xz", "txz", "zst", "tzst", "zstd", "jar", "pk3", "pk4", "cbz", "zipx",
];

#[cfg(windows)]
fn pw(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

#[cfg(windows)]
pub fn prog_id(ext: &str) -> String {
    format!("AuraArc.Archive{}", ext.to_uppercase())
}

#[cfg(windows)]
fn current_exe() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

/// Существует ли раздел реестра.
#[cfg(windows)]
fn key_exists(sub: &str) -> bool {
    let sub = pw(sub);
    let mut hk = HKEY::default();
    let res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(sub.as_ptr()),
            0,
            KEY_READ,
            &mut hk,
        )
    };
    if res == ERROR_SUCCESS {
        unsafe {
            let _ = RegCloseKey(hk);
        }
        true
    } else {
        false
    }
}

/// Установить строковое значение в разделе (создав раздел при необходимости).
#[cfg(windows)]
fn set_value(sub: &str, name: Option<&str>, value: &str) -> Result<(), String> {
    let sub_w = pw(sub);
    let mut hk = HKEY::default();
    let res =
        unsafe { RegCreateKeyW(HKEY_CURRENT_USER, PCWSTR::from_raw(sub_w.as_ptr()), &mut hk) };
    if res != ERROR_SUCCESS {
        return Err(format!("RegCreateKeyW: {:#x}", res.0));
    }
    let name_w = name.map(pw);
    let val_w = pw(value);
    let bytes: &[u8] =
        unsafe { std::slice::from_raw_parts(val_w.as_ptr().cast(), val_w.len() * 2) };
    let name_ptr = match &name_w {
        Some(v) => PCWSTR::from_raw(v.as_ptr()),
        None => PCWSTR::null(),
    };
    let res = unsafe { RegSetValueExW(hk, name_ptr, 0, REG_SZ, Some(bytes)) };
    unsafe {
        let _ = RegCloseKey(hk);
    }
    if res == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("RegSetValueExW: {:#x}", res.0))
    }
}

/// Прочитать строковое значение раздела (None — нет значения/раздела).
#[cfg(windows)]
fn get_value(sub: &str, name: Option<&str>) -> Option<String> {
    let sub_w = pw(sub);
    let mut hk = HKEY::default();
    let res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(sub_w.as_ptr()),
            0,
            KEY_QUERY_VALUE,
            &mut hk,
        )
    };
    if res != ERROR_SUCCESS {
        return None;
    }
    let name_w = name.map(pw);
    let name_ptr = match &name_w {
        Some(v) => PCWSTR::from_raw(v.as_ptr()),
        None => PCWSTR::null(),
    };
    // узнаём точный размер значения (длинные строки типа AppliesTo не
    // влезают в фиксированный буфер — ERROR_MORE_DATA читался как None и
    // значение перезаписывалось при каждом запуске → моргание значков)
    let mut kind = REG_VALUE_TYPE(0);
    let mut size: u32 = 0;
    let res =
        unsafe { RegQueryValueExW(hk, name_ptr, None, Some(&mut kind), None, Some(&mut size)) };
    if res != ERROR_SUCCESS {
        unsafe {
            let _ = RegCloseKey(hk);
        }
        return None;
    }
    let chars = (size as usize).max(2) / 2 + 1;
    let mut buf = vec![0u16; chars];
    let mut size = (buf.len() * 2) as u32;
    let res = unsafe {
        RegQueryValueExW(
            hk,
            name_ptr,
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    unsafe {
        let _ = RegCloseKey(hk);
    }
    if res != ERROR_SUCCESS {
        return None;
    }
    let len = (size as usize) / 2;
    let len = len.min(buf.len());
    let end = buf[..len].iter().position(|&c| c == 0).unwrap_or(len);
    Some(String::from_utf16_lossy(&buf[..end]))
}

/// Удалить раздел целиком (если есть).
#[cfg(windows)]
fn delete_tree(sub: &str) {
    if !key_exists(sub) {
        return;
    }
    let sub = pw(sub);
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR::from_raw(sub.as_ptr()));
    }
}

/// Ассоциирован ли формат (проверка значения .ext).
#[cfg(windows)]
pub fn is_associated(ext: &str) -> bool {
    get_value(&format!("Software\\Classes\\.{ext}"), None)
        .map(|v| v == prog_id(ext))
        .unwrap_or(false)
}

/// Ассоциация ПОЛНАЯ: значение .ext = ProgID и у ProgID есть
/// shell\open\command (без него двойной клик не работает).
#[cfg(windows)]
pub fn is_fully_associated(ext: &str) -> bool {
    is_associated(ext)
        && key_exists(&format!(
            "Software\\Classes\\{}\\shell\\open\\command",
            prog_id(ext)
        ))
}

/// Самопроверка ассоциаций: если .ext указывает на наш ProgID, но у ProgID
/// нет команды запуска (старые/недописанные записи) — переустановить.
/// Возвращает число починенных форматов.
#[cfg(windows)]
pub fn repair_associations() -> usize {
    write_icon_files();
    let mut n = 0;
    for ext in ASSOC_EXTS {
        if is_associated(ext) && !is_fully_associated(ext) {
            crate::startup::log(&format!(
                "repair_associations: ассоциация «{ext}» неполная — переустанавливаю"
            ));
            if set_association(ext).is_ok() {
                n += 1;
            }
        }
    }
    if n > 0 {
        notify_shell_changed();
    }
    n
}

/// Ассоциировать AuraArc с расширением (.7z / .zip).
#[cfg(windows)]
pub fn set_association(ext: &str) -> Result<(), String> {
    let exe = current_exe().ok_or("Не удалось определить путь AuraArc.exe")?;
    let exe_str = exe.to_string_lossy().to_string();
    let pid = prog_id(ext);

    // иконка формата должна существовать на диске (извлекаем из exe)
    if icon_path(ext).map(|p| !p.exists()).unwrap_or(true) {
        write_icon_files();
    }
    let icon_str = match icon_path(ext) {
        Some(p) => format!("\"{}\"", p.to_string_lossy()),
        None => format!("\"{exe_str}\",0"),
    };

    // пишем только отличающиеся значения и уведомляем shell только при
    // реальных изменениях — иначе каждый вызов заставляет Проводник
    // перечитывать ассоциации (моргание значков)
    let mut changed = false;
    if set_value_if_needed(
        &format!("Software\\Classes\\{pid}"),
        None,
        &format!("Архив {} (AuraArc)", ext.to_uppercase()),
    )? {
        changed = true;
    }
    if set_value_if_needed(
        &format!("Software\\Classes\\{pid}\\DefaultIcon"),
        None,
        &icon_str,
    )? {
        changed = true;
    }
    if set_value_if_needed(
        &format!("Software\\Classes\\{pid}\\shell\\open\\command"),
        None,
        &format!("\"{exe_str}\" \"%1\""),
    )? {
        changed = true;
    }
    if set_value_if_needed(&format!("Software\\Classes\\.{ext}"), None, &pid)? {
        changed = true;
    }

    if changed {
        crate::startup::log(&format!("set_association({ext}): значения обновлены"));
        notify_shell_changed();
    }
    Ok(())
}

/// Убрать ассоциацию AuraArc (наши ProgID и наше значение .ext).
#[cfg(windows)]
pub fn remove_association(ext: &str) -> Result<(), String> {
    let pid = prog_id(ext);
    delete_tree(&format!("Software\\Classes\\{pid}"));
    if key_exists(&format!("Software\\Classes\\.{ext}")) {
        let sub = pw(&format!("Software\\Classes\\.{ext}"));
        unsafe {
            let mut hk = HKEY::default();
            let res = RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR::from_raw(sub.as_ptr()),
                0,
                KEY_QUERY_VALUE | KEY_SET_VALUE,
                &mut hk,
            );
            if res == ERROR_SUCCESS {
                // ассоциация писалась как DEFAULT-значение (имя = NULL);
                // удаляем его — и только если оно наше
                let mut buf = [0u16; 128];
                let mut ty = REG_VALUE_TYPE(0);
                let mut sz = (buf.len() * 2) as u32;
                let cur = RegQueryValueExW(
                    hk,
                    PCWSTR::null(),
                    None,
                    Some(&mut ty),
                    Some(buf.as_mut_ptr() as *mut u8),
                    Some(&mut sz),
                );
                let is_ours = cur == ERROR_SUCCESS
                    && ty == REG_VALUE_TYPE(REG_SZ.0)
                    && String::from_utf16_lossy(&buf[..(sz as usize / 2).min(buf.len())])
                        .trim_end_matches('\0')
                        .eq_ignore_ascii_case(&pid);
                if is_ours {
                    let _ = RegDeleteValueW(hk, PCWSTR::null());
                }
                let _ = RegCloseKey(hk);
            }
        }
    }
    notify_shell_changed();
    Ok(())
}

/// SHChangeNotify(SHCNE_ASSOCCHANGED), чтобы Проводник обновил ассоциации.
#[cfg(windows)]
pub fn notify_shell_changed_public() {
    notify_shell_changed();
}
#[cfg(windows)]
fn notify_shell_changed() {
    crate::startup::log("notify_shell_changed: SHCNE_ASSOCCHANGED отправлен");
    const SHCNE_ASSOCCHANGED: u32 = 0x0800_0000;
    const SHCNF_IDLIST: u32 = 0x0000_0000;
    const SHCNF_FLUSH: u32 = 0x0000_1000;
    extern "system" {
        fn SHChangeNotify(
            event: u32,
            flags: u32,
            pidl1: *const core::ffi::c_void,
            pidl2: *const core::ffi::c_void,
        );
    }
    unsafe {
        SHChangeNotify(
            SHCNE_ASSOCCHANGED,
            SHCNF_IDLIST | SHCNF_FLUSH,
            core::ptr::null(),
            core::ptr::null(),
        );
    }
}

// ---------------------------------------------------------------------------
// Контекстное меню Проводника: «Сжать в архив» и «Извлечь здесь» (раунд 9).
// Статические команды реестра (HKCU\Software\Classes): Windows 7–11,
// в Windows 11 показываются в «Показать другие параметры».
// ---------------------------------------------------------------------------

/// Имя команды сжатия (для любых файлов и для папок).
#[cfg(windows)]
pub const MENU_COMPRESS_KEY: &str = "AuraArc.Compress";
/// Имя команды извлечения (создаётся под каждым расширением).
#[cfg(windows)]
pub const MENU_EXTRACT_KEY: &str = "AuraArc.Extract";

/// Расширения, для которых добавляется команда извлечения.
/// Одиночные gz/bz2/xz/zst включены, потому что у «x.tar.gz» расширение — «gz»;
/// CLI перепроверит архив детектором движка и откажет одиночному .gz.
#[cfg(windows)]
pub const MENU_EXTRACT_EXTS: &[&str] = &[
    "aura", "7z", "zip", "jar", "war", "ear", "pk3", "pk4", "cbz", "zipx", "tar", "gz", "tgz",
    "bz2", "tbz2", "xz", "txz", "zst", "tzst", "zstd", "rar", "cab", "cpio", "lha", "lzh",
];

#[cfg(windows)]
fn exe_command_line() -> Result<String, String> {
    let exe = current_exe().ok_or("Не удалось определить путь AuraArc.exe")?;
    Ok(exe.to_string_lossy().to_string())
}

/// Записать значение реестра только если оно отличается от текущего.
/// Ok(true) — значение изменено, Ok(false) — уже верное.
#[cfg(windows)]
fn set_value_if_needed(sub: &str, name: Option<&str>, value: &str) -> Result<bool, String> {
    let old = get_value(sub, name);
    if old.as_deref() == Some(value) {
        return Ok(false);
    }
    crate::startup::log(&format!(
        "set_value_if_needed: {} [{}] «{:?}» → «{:?}»",
        sub,
        name.unwrap_or("(default)"),
        old,
        value
    ));
    set_value(sub, name, value)?;
    Ok(true)
}

#[cfg(windows)]
fn write_verb(sub: &str, text: &str, command: &str) -> Result<bool, String> {
    let exe = exe_command_line()?;
    let mut changed = false;
    if set_value_if_needed(sub, Some("MUIVerb"), text)? {
        changed = true;
    }
    if set_value_if_needed(sub, Some("MultiSelectModel"), "Player")? {
        changed = true;
    }
    if set_value_if_needed(sub, Some("Icon"), &format!("\"{exe}\",0"))? {
        changed = true;
    }
    if set_value_if_needed(&format!("{sub}\\command"), None, command)? {
        changed = true;
    }
    Ok(changed)
}

#[cfg(windows)]
fn compress_sub(class: &str) -> String {
    format!("Software\\Classes\\{class}\\shell\\{MENU_COMPRESS_KEY}")
}

/// AQS-фильтр для «Сжать в архив»: скрывает команду на файлах-архивах.
#[cfg(windows)]
fn compress_applies_to() -> String {
    let mut s = String::from("NOT (");
    for (i, ext) in MENU_EXTRACT_EXTS.iter().enumerate() {
        if i > 0 {
            s.push_str(" OR ");
        }
        s.push_str(&format!("System.FileExtension:=.{ext}"));
    }
    s.push(')');
    s
}

#[cfg(windows)]
fn extract_sub(ext: &str) -> String {
    format!("Software\\Classes\\.{ext}\\shell\\{MENU_EXTRACT_KEY}")
}

/// Установить команду «Сжать в архив» (любой файл и папка).
/// `%1` — выбранный элемент; при мультивыборе (MultiSelectModel=Player)
/// Проводник вызывает команду по разу на каждый элемент, и CLI
/// собирает вызовы в один общий архив (см. cli::run_compress).
#[cfg(windows)]
pub fn set_compress_verb() -> Result<(), String> {
    let exe = exe_command_line()?;
    let mut changed = false;
    for class in ["*", "Directory"] {
        if write_verb(
            &compress_sub(class),
            tr("assoc_menu_compress"),
            &format!("\"{exe}\" --compress \"%1\""),
        )? {
            changed = true;
        }
        // Файлы-архивы сами сжимать бессмысленно — скрываем команду через
        // AppliesTo (AQS; NOT (a OR b) скрывает пункт на перечисленных форматах).
        if class == "*"
            && set_value_if_needed(
                &compress_sub(class),
                Some("AppliesTo"),
                &compress_applies_to(),
            )?
        {
            changed = true;
        }
    }
    // уведомляем Проводник только при реальных изменениях — иначе значки
    // на рабочем столе моргают при каждом запуске
    if changed {
        notify_shell_changed();
    }
    Ok(())
}

/// Удалить команду сжатия.
#[cfg(windows)]
pub fn remove_compress_verb() {
    delete_tree(&compress_sub("*"));
    delete_tree(&compress_sub("Directory"));
    notify_shell_changed();
}

/// Установить команду «Извлечь здесь» для поддерживаемых расширений.
/// `%1` — архив, команда вызывается Проводником для каждого выбранного.
#[cfg(windows)]
pub fn set_extract_verbs() -> Result<(), String> {
    let exe = exe_command_line()?;
    let mut changed = false;
    for ext in MENU_EXTRACT_EXTS {
        if write_verb(
            &extract_sub(ext),
            tr("assoc_menu_extract_here"),
            &format!("\"{exe}\" --extract \"%1\""),
        )? {
            changed = true;
        }
        // Эксплорер игнорирует verb'ы под расширением, когда у расширения
        // есть UserChoice ProgID — дублируем команду и под ProgID.
        if is_associated(ext)
            && write_verb(
                &format!(
                    "Software\\Classes\\{}\\shell\\{MENU_EXTRACT_KEY}",
                    prog_id(ext)
                ),
                tr("assoc_menu_extract_here"),
                &format!("\"{exe}\" --extract \"%1\""),
            )?
        {
            changed = true;
        }
    }
    if changed {
        notify_shell_changed();
    }
    Ok(())
}

/// Удалить команды извлечения.
#[cfg(windows)]
pub fn remove_extract_verbs() {
    for ext in MENU_EXTRACT_EXTS {
        delete_tree(&extract_sub(ext));
        delete_tree(&format!(
            "Software\\Classes\\{}\\shell\\{MENU_EXTRACT_KEY}",
            prog_id(ext)
        ));
    }
    notify_shell_changed();
}

/// Текущее состояние команд меню: (сжатие, извлечение).
#[cfg(windows)]
pub fn menu_state() -> (bool, bool) {
    let compress = key_exists(&compress_sub("*")) || key_exists(&compress_sub("Directory"));
    let extract = key_exists(&extract_sub("7z"));
    (compress, extract)
}

/// Для --diag: значение по умолчанию ключа Software\Classes\.<ext>.
#[cfg(windows)]
pub fn debug_get_ext_value(ext: &str) -> Option<String> {
    get_value(&format!("Software\\Classes\\.{ext}"), None)
}

// ---------------------------------------------------------------------------
// Не-Windows заглушки: реестр HKCU и ассоциации Проводника — Windows-фича.
// Публичный API сохранён, чтобы вызывающие места не знали о платформе.
// ---------------------------------------------------------------------------

#[cfg(not(windows))]
pub fn repair_icons() -> usize {
    0
}

#[cfg(not(windows))]
#[allow(dead_code)]
pub fn is_associated(_ext: &str) -> bool {
    false
}

#[cfg(not(windows))]
pub fn is_fully_associated(_ext: &str) -> bool {
    false
}

#[cfg(not(windows))]
pub fn repair_associations() -> usize {
    0
}

#[cfg(not(windows))]
pub fn set_association(_ext: &str) -> Result<(), String> {
    Err(tr("assoc_windows_only_files").into())
}

#[cfg(not(windows))]
pub fn remove_association(_ext: &str) -> Result<(), String> {
    Ok(())
}

#[cfg(not(windows))]
pub fn notify_shell_changed_public() {}

#[cfg(not(windows))]
pub fn set_compress_verb() -> Result<(), String> {
    Err(tr("assoc_windows_only_menu").into())
}

#[cfg(not(windows))]
pub fn remove_compress_verb() {}

#[cfg(not(windows))]
pub fn set_extract_verbs() -> Result<(), String> {
    Err(tr("assoc_windows_only_menu").into())
}

#[cfg(not(windows))]
pub fn remove_extract_verbs() {}

#[cfg(not(windows))]
pub fn menu_state() -> (bool, bool) {
    (false, false)
}

#[cfg(not(windows))]
pub fn debug_get_ext_value(_ext: &str) -> Option<String> {
    None
}
