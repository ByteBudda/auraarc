//! Раунд 57 (10.2): вставка .ico в exe установщика через UpdateResourceW —
//! без внешних утилит (Resource Hacker не нужен).
//!
//! ВАЖНО: вызывать только для «чистой» заглушки (без payload/трейлера за
//! последней секцией). UpdateResourceW переписывает PE и затирает оверлей,
//! поэтому сборка SFX (см. ops.rs) сначала вставляет иконку в копию
//! заглушки и лишь потом конкатенирует payload+конфиг+трейлер.
//!
//! Схема классическая (та же, что у RH/.rc-компиляторов):
//! 1) разобрать ICO-каталог (auraarc_core::sfx::parse_ico);
//! 2) открыть exe BeginUpdateResourceW;
//! 3) удалить старые RT_ICON (чтобы не оставлять осиротевшие картинки);
//! 4) добавить каждую картинку как RT_ICON (данные как есть);
//! 5) пересобрать RT_GROUP_ICON (GRPICONDIR: offsets → ID);
//! 6) EndUpdateResourceW.

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HANDLE, HMODULE};
use windows::Win32::System::LibraryLoader::{
    BeginUpdateResourceW, EndUpdateResourceW, EnumResourceLanguagesW, EnumResourceNamesW,
    LoadLibraryExW, UpdateResourceW, ENUMRESLANGPROCW, ENUMRESNAMEPROCW, LOAD_LIBRARY_AS_DATAFILE,
            LOAD_LIBRARY_AS_IMAGE_RESOURCE,
};
use windows::Win32::UI::WindowsAndMessaging::{RT_GROUP_ICON, RT_ICON};

use auraarc_core::sfx::{build_group_icon, parse_ico};

/// Имя целочисленного ресурса из PCWSTR (ID < 0x10000 передаются прямо
/// в указателе). None — ресурс со строковым именем (для иконок не бывает).
fn res_id(name: PCWSTR) -> Option<u16> {
    let p = name.0 as usize;
    if p < 0x10000 {
        Some(p as u16)
    } else {
        None
    }
}

/// Первый ID группы RT_GROUP_ICON и её язык (для замены именно её).
/// Раунд 58 (44): аудит S-5 — ошибка перечисления теперь честная ошибка
/// (раньше `let _ =` молча давал None → создавалась вторая группа с ID 1,
/// исходная иконка осиротевала, а сборка сообщала об успехе).
unsafe fn find_group(hmod: HMODULE) -> Result<Option<(u16, u16)>, String> {
    // EnumResourceNamesW не даёт язык, поэтому два прохода: имена, затем
    // языки первой найденной группы.
    unsafe extern "system" fn name_proc(
        _: HMODULE,
        _: PCWSTR,
        name: PCWSTR,
        param: isize,
    ) -> windows::Win32::Foundation::BOOL {
        let slot = &mut *(param as *mut Option<u16>);
        if slot.is_none() {
            *slot = res_id(name);
        }
        // Раунд 58 (76), жалоба «файл занят»: FALSE от колбэка — штатный
        // способ прервать, EnumResourceNamesW вернёт FALSE и GetLastError
        // будет мусорным (0x3b02 от LoadLibraryEx) — это трактовалось как
        // ошибка перечисления и вставка иконки всегда срывалась.
        // RT_GROUP_ICON в стабе 1-2, перебираем все без прерывания.
        windows::Win32::Foundation::BOOL(1)
    }
    unsafe extern "system" fn lang_proc(
        _: HMODULE,
        _: PCWSTR,
        _: PCWSTR,
        lang: u16,
        param: isize,
    ) -> windows::Win32::Foundation::BOOL {
        let slot = &mut *(param as *mut Option<u16>);
        if slot.is_none() {
            *slot = Some(lang);
        }
        windows::Win32::Foundation::BOOL(1)
    }
    let mut first: Option<u16> = None;
    let cb: ENUMRESNAMEPROCW = Some(name_proc);
    let listed = EnumResourceNamesW(
        hmod,
        RT_GROUP_ICON,
        cb,
        &mut first as *mut Option<u16> as isize,
    );
    if !listed.as_bool() {
        let le = windows::Win32::Foundation::GetLastError();
        // ERROR_RESOURCE_TYPE_NOT_FOUND (1813) — группы нет вообще: это
        // норма для лайт-стаба, новая группа создаётся с ID 1.
        // Раунд 58 (76): колбэки больше не прерывают перечисление, поэтому
        // здесь FALSE — только честная ошибка.
        if le.0 == 1813 {
            return Ok(None);
        }
        return Err(format!(
            "EnumResourceNamesW(RT_GROUP_ICON): ошибка {:#x}",
            le.0
        ));
    }
    let id = first.ok_or("RT_GROUP_ICON со строковым именем — замена не поддерживается")?;
    let mut lang: Option<u16> = None;
    let lc: ENUMRESLANGPROCW = Some(lang_proc);
    EnumResourceLanguagesW(
        hmod,
        RT_GROUP_ICON,
        PCWSTR(id as *const u16),
        lc,
        &mut lang as *mut Option<u16> as isize,
    )
    .map_err(|e| format!("EnumResourceLanguagesW: {e}"))?;
    Ok(Some((id, lang.unwrap_or(0))))
}

/// Все (ID, язык) ресурсов RT_ICON — для удаления перед вставкой новых.
unsafe fn enum_icon_resources(hmod: HMODULE) -> Vec<(u16, u16)> {
    unsafe extern "system" fn name_proc(
        _: HMODULE,
        _: PCWSTR,
        name: PCWSTR,
        param: isize,
    ) -> windows::Win32::Foundation::BOOL {
        let out = &mut *(param as *mut Vec<u16>);
        if let Some(id) = res_id(name) {
            out.push(id);
        }
        windows::Win32::Foundation::BOOL(1)
    }
    unsafe extern "system" fn lang_proc(
        _: HMODULE,
        _: PCWSTR,
        _: PCWSTR,
        lang: u16,
        param: isize,
    ) -> windows::Win32::Foundation::BOOL {
        let out = &mut *(param as *mut Vec<u16>);
        out.push(lang);
        windows::Win32::Foundation::BOOL(1)
    }
    let mut names: Vec<u16> = Vec::new();
    let cb: ENUMRESNAMEPROCW = Some(name_proc);
    let _ = EnumResourceNamesW(hmod, RT_ICON, cb, &mut names as *mut Vec<u16> as isize);
    let mut out = Vec::new();
    let lc: ENUMRESLANGPROCW = Some(lang_proc);
    for id in names {
        let mut langs: Vec<u16> = Vec::new();
        let _ = EnumResourceLanguagesW(
            hmod,
            RT_ICON,
            PCWSTR(id as *const u16),
            lc,
            &mut langs as *mut Vec<u16> as isize,
        );
        if langs.is_empty() {
            langs.push(0);
        }
        for l in langs {
            out.push((id, l));
        }
    }
    out
}

/// Вставить .ico в exe установщика: все картинки из каталога — как RT_ICON
/// (ID с 1), группа — на место существующей (или новая с ID 1).
/// Ошибка возвращается наружу: вызывающий (сборка SFX) логирует
/// предупреждение и оставляет установщик со стандартной иконкой стаба.
pub fn embed_icon_in_exe(exe: &std::path::Path, ico: &[u8]) -> Result<(), String> {
    // валидный .ico обязателен: невалидный — сразу наверх, без порчи exe
    let entries = parse_ico(ico).ok_or("файл не является корректным .ico")?;
    if entries.is_empty() {
        return Err(".ico не содержит картинок".into());
    }
    unsafe {
        // Read-only представление файла — только чтобы перечислить
        // существующие ресурсы (ID группы и RT_ICON для удаления)
        let exe_w = exe.to_string_lossy();
        let mut wide: Vec<u16> = exe_w.encode_utf16().collect();
        wide.push(0);
        let hmod = LoadLibraryExW(
            PCWSTR::from_raw(wide.as_ptr()),
            None,
            LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE,
        )
        .map_err(|e| format!("LoadLibraryExW: {e}"))?;
        let group = find_group(hmod)?;
        let old_icons = enum_icon_resources(hmod);
        let _ = windows::Win32::Foundation::FreeLibrary(hmod);

        let h = {
            // Раунд 58 (76), жалоба: «файл занят» при вставке иконки.
            // Причина 2: свежезаписанный .exe на миг открывает антивирус
            // (Defender сканирует перед подписью закрытия) — ретраи на
            // sharing/lock violation решают.
            const RETRIES: usize = 8;
            let mut attempt = 0usize;
            loop {
                match BeginUpdateResourceW(PCWSTR::from_raw(wide.as_ptr()), false) {
                    Ok(h) => break h,
                    Err(e) => {
                        // windows 0.58: HRESULT::from_win32 принимает сырой код
                        let raw = e.code().0 & 0xFFFF;
                        let transient = matches!(raw, 32 | 33); // ERROR_SHARING_VIOLATION / ERROR_LOCK_VIOLATION
                        attempt += 1;
                        if !transient || attempt >= RETRIES {
                            return Err(format!("BeginUpdateResourceW: {e}"));
                        }
                        std::thread::sleep(std::time::Duration::from_millis(150 * attempt as u64));
                    }
                }
            }
        };

        // ошибка очистки ресурсов → откат (диск не тронут)
        let rollback = |h: HANDLE, e: String| -> String {
            let _ = EndUpdateResourceW(h, true);
            e
        };

        // 1) удалить старые RT_ICON (у полной заглушки windres их вставил;
        //    остаются бы осиротевшими после замены группы)
        for (id, lang) in &old_icons {
            if let Err(e) = UpdateResourceW(h, RT_ICON, PCWSTR(*id as *const u16), *lang, None, 0) {
                return Err(rollback(h, format!("удаление RT_ICON {id}: {e}")));
            }
        }

        // 2) новые RT_ICON: ID с 1, язык — как у группы (или нейтральный)
        let lang = group.map(|(_, l)| l).unwrap_or(0);
        for (i, e) in entries.iter().enumerate() {
            let id = i + 1;
            if let Err(er) = UpdateResourceW(
                h,
                RT_ICON,
                PCWSTR(id as *const u16),
                lang,
                Some(e.data.as_ptr() as *const core::ffi::c_void),
                e.data.len() as u32,
            ) {
                return Err(rollback(h, format!("RT_ICON {id}: {er}")));
            }
        }

        // 3) RT_GROUP_ICON: замена существующей группы (полный стаб — ID 1
        //    от windres) или создание новой (лайт-стаб без .rc-иконки)
        let group_data = build_group_icon(&entries, 1);
        let (group_id, group_lang) = group.unwrap_or((1, lang));
        if let Err(er) = UpdateResourceW(
            h,
            RT_GROUP_ICON,
            PCWSTR(group_id as *const u16),
            group_lang,
            Some(group_data.as_ptr() as *const core::ffi::c_void),
            group_data.len() as u32,
        ) {
            return Err(rollback(h, format!("RT_GROUP_ICON: {er}")));
        }

        EndUpdateResourceW(h, false).map_err(|e| {
            // финальная запись не удалась — Windows сам откатывает изменения
            format!("EndUpdateResourceW: {e}")
        })?;
    }
    Ok(())
}

/// Проверка, что exe содержит RT_GROUP_ICON (для e2e-пробника и тестов).
pub fn has_group_icon(exe: &std::path::Path) -> bool {
    unsafe {
        let mut wide: Vec<u16> = exe.to_string_lossy().encode_utf16().collect();
        wide.push(0);
        let Ok(hmod) = LoadLibraryExW(
            PCWSTR::from_raw(wide.as_ptr()),
            None,
            LOAD_LIBRARY_AS_DATAFILE | LOAD_LIBRARY_AS_IMAGE_RESOURCE,
        ) else {
            return false;
        };
        let found = find_group(hmod).map(|g| g.is_some()).unwrap_or(false);
        let _ = windows::Win32::Foundation::FreeLibrary(hmod);
        found
    }
}
