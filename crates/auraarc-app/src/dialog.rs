//! Системные диалоги выбора каталога/файла.
//!
//! Раунд 10: на части систем (тонкая настройка Windows) в реестре нет
//! коклассов {C0B4E2F3-…} (IFileSaveDialog) / {DC1C5A9C-…} (IFileOpenDialog)
//! — CoCreateInstance даёт 0x80040154 �Класс не зарегистрирован�, и кнопки
//! �Обзор…� (создание архива, SFX) выглядели сломанными. Теперь:
//!   1) при 0x80040154 класс дозаписывается в HKCU\Software\Classes\CLSID
//!      (HKCR — мерж-view, HKCU перекрывает HKLM; права админа не нужны) и
//!      попытка повторяется;
//!   2) если и это не помогло — используется классический диалог comdlg32
//!      (GetSaveFileNameW/GetOpenFileNameW) или SHBrowseForFolderW.
//! Каждая неудача пишется в startup.log (раунд 3), ошибку больше не глотаем.
//!
//! Диалоги открываются в отдельном потоке (STA + собственный цикл сообщений),
//! поэтому GPU-рендер GPUI не блокируется; результат возвращается через
//! std::sync::mpsc, а UI-поток дожидается его в `cx.spawn`.
//!
//! Не-Windows бэкенд — крейт `rfd` (GTK/Cocoa): те же публичные функции и
//! тот же Receiver-канал `DialogResult<T>`, реализация — ниже в файле под
//! `cfg(not(windows))`.

#[cfg(not(windows))]
use std::path::PathBuf;
#[cfg(windows)]
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};

#[cfg(windows)]
use windows::core::{GUID, PCWSTR, PWSTR};
#[cfg(windows)]
use windows::Win32::Foundation::HWND;
#[cfg(windows)]
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
#[cfg(windows)]
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
#[cfg(windows)]
use windows::Win32::UI::Shell::{
    IFileOpenDialog, IFileSaveDialog, FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM,
    FOS_OVERWRITEPROMPT, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

/// Результат диалога: `Ok(None)` — пользователь отменил,
/// `Err(текст)` — системный диалог не открылся/завершился ошибкой.
pub type DialogResult<T> = Result<Option<T>, String>;

// Стабильные CLSID коклассов из shobjidl (отсутствуют в windows-0.58 как константы)
#[cfg(windows)]
const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xDC1C5A9C_E88A_4dde_A5A1_60F82A20AEF7);
#[cfg(windows)]
const CLSID_FILE_SAVE_DIALOG: GUID = GUID::from_u128(0xC0B4E2F3_0538_4d6f_8B35_2078D6ACD448);
#[cfg(windows)]
const CLSID_FILE_OPEN_DIALOG_STR: &str = "{DC1C5A9C-E88A-4DDE-A5A1-60F82A20AEF7}";
#[cfg(windows)]
const CLSID_FILE_SAVE_DIALOG_STR: &str = "{C0B4E2F3-0538-4D6F-8B35-2078D6ACD448}";

#[cfg(windows)]
const HR_CLASS_NOT_REGISTERED: i32 = 0x8004_0154u32 as i32;
/// Этот же сбой из comdlg32: �Требуемый класс отсутствует в ClassFactory�
#[cfg(windows)]
const HR_CLASS_NOT_AVAILABLE: i32 = 0x8004_0111u32 as i32;

#[cfg(windows)]
fn pw(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

/// Превратить HRESULT-результат в читаемую ошибку (не терять молча).
#[cfg(windows)]
fn hr<T>(r: windows::core::Result<T>, what: &str) -> Result<T, String> {
    r.map_err(|e| format!("{what}: {e}"))
}

/// HRESULT отмены пользователем (0x800704C7) — НЕ ошибка:
/// не триггерим классический фолбэк (иначе диалог открывается второй раз).
#[cfg(windows)]
const HR_CANCELLED: i32 = 0x8007_04C7_u32 as i32;
#[cfg(windows)]
fn hr_show<T>(r: windows::core::Result<T>, what: &str) -> Result<Option<T>, String> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.code().0 == HR_CANCELLED => Ok(None),
        Err(e) => Err(format!("{what}: {e}")),
    }
}

#[cfg(windows)]
unsafe fn take_pwstr(p: PWSTR) -> String {
    let ptr = p.as_ptr();
    let mut len = 0usize;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    let slice = std::slice::from_raw_parts(ptr, len);
    let s = String::from_utf16_lossy(slice);
    // GetDisplayName выделяет строку через CoTaskMemAlloc — освобождаем
    windows::Win32::System::Com::CoTaskMemFree(Some(ptr as *const core::ffi::c_void));
    s
}

/// Запустить задачу в отдельном потоке с инициализацией COM (STA).
#[cfg(windows)]
fn com_thread<F, T>(job: F) -> Receiver<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = channel::<T>();
    std::thread::spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let value = job();
        let _ = tx.send(value);
    });
    rx
}

/// Окно-владелец диалога: то, что было в фокусе при клике по кнопке.
#[cfg(windows)]
fn owner_window() -> HWND {
    unsafe { GetForegroundWindow() }
}

// ---------------------------------------------------------------------------
// Самолечение реестра: кокласс диалога отсутствует в HKLM/HKCR
// ---------------------------------------------------------------------------

#[cfg(windows)]
static OPEN_CLASS_FIXED: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static SAVE_CLASS_FIXED: AtomicBool = AtomicBool::new(false);

/// Зарегистрировать кокласс диалога в HKCU (перекрывает HKLM в мерж-view
/// HKCR; права администратора не требуются). Возвращает true, если запись
/// создана/уже есть.
#[cfg(windows)]
fn register_dialog_class_in_hkcu(clsid_str: &str, friendly: &str, done_flag: &AtomicBool) -> bool {
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, REG_SZ,
    };

    if done_flag.load(Ordering::SeqCst) {
        return true;
    }

    // путь к shell32.dll — реальный сервер общего файлового диалога
    // (FileOpenDialog/FileSaveDialog). comdlg32.dll реализацию IFileDialog
    // НЕ содержит: после �лечения� comdlg32 CoCreateInstance получал
    // E_NOINTERFACE навсегда, и фолбэк блокировался.
    let mut sysdir = [0u16; 260];
    let sysdir = unsafe {
        use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
        let n = GetSystemDirectoryW(Some(&mut sysdir));
        let n = n.min(260) as usize;
        String::from_utf16_lossy(&sysdir[..n])
    };
    let comdlg = format!("{sysdir}\\shell32.dll");

    unsafe {
        let clsid_key = pw(&format!("Software\\Classes\\CLSID\\{clsid_str}"));
        let mut hk = HKEY::default();
        let res = RegCreateKeyW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(clsid_key.as_ptr()),
            &mut hk,
        );
        if res.is_err() {
            return false;
        }
        // (default) = �File Save Dialog�
        let friendly_w = pw(friendly);
        let friendly_bytes =
            std::slice::from_raw_parts(friendly_w.as_ptr() as *const u8, friendly_w.len() * 2);
        let _ = RegSetValueExW(hk, PCWSTR::null(), 0, REG_SZ, Some(friendly_bytes));

        // подключ InprocServer32: (default) = comdlg32.dll, ThreadingModel = Apartment
        let inproc_key = pw(&format!(
            "Software\\Classes\\CLSID\\{clsid_str}\\InprocServer32"
        ));
        let mut hk2 = HKEY::default();
        let res2 = RegCreateKeyW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(inproc_key.as_ptr()),
            &mut hk2,
        );
        if res2.is_err() {
            let _ = RegCloseKey(hk);
            return false;
        }
        let comdlg_w = pw(&comdlg);
        let comdlg_bytes =
            std::slice::from_raw_parts(comdlg_w.as_ptr() as *const u8, comdlg_w.len() * 2);
        let _ = RegSetValueExW(hk2, PCWSTR::null(), 0, REG_SZ, Some(comdlg_bytes));
        let threading = pw("Apartment");
        let threading_bytes =
            std::slice::from_raw_parts(threading.as_ptr() as *const u8, threading.len() * 2);
        let threading_name = pw("ThreadingModel");
        let _ = RegSetValueExW(
            hk2,
            PCWSTR::from_raw(threading_name.as_ptr()),
            0,
            REG_SZ,
            Some(threading_bytes),
        );
        let _ = RegCloseKey(hk2);
        let _ = RegCloseKey(hk);
    }

    done_flag.store(true, Ordering::SeqCst);
    true
}

/// CoCreateInstance кокласса диалога с самолечением реестра при
/// 0x80040154 �Класс не зарегистрирован�. Перед самолечением удаляем
/// устаревшие HKCU-записи (в т.ч. мусор comdlg32 из старых версий),
/// перекрывающие HKLM в мерж-view — иначе CoCreateInstance навсегда
/// получает E_NOINTERFACE и фолбэк блокируется.
#[cfg(windows)]
fn create_dialog_instance<T: windows::core::Interface>(
    clsid: &GUID,
    clsid_str: &'static str,
    friendly: &'static str,
    done_flag: &'static AtomicBool,
) -> Result<T, String> {
    unsafe {
        match CoCreateInstance::<Option<&windows::core::IUnknown>, T>(clsid, None, CLSCTX_ALL) {
            Ok(d) => Ok(d),
            Err(e) => {
                crate::startup::log(&format!(
                    "диалог: CoCreateInstance({clsid_str}) не удался: {e}"
                ));
                let class_problem = e.code().0 == HR_CLASS_NOT_REGISTERED
                    || e.code().0 == HR_CLASS_NOT_AVAILABLE
                    || e.code().0 == 0x8004_000Fu32 as i32; // CLASS_E_CLASSNOTAVAILABLE?
                let interface_problem = e.code().0 == 0x8000_4002u32 as i32; // E_NOINTERFACE
                if class_problem || interface_problem {
                    // чистим устаревшую HKCU-запись (перекрывает HKLM)
                    {
                        use windows::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
                        let key = pw(&format!("Software\\Classes\\CLSID\\{clsid_str}"));
                        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR::from_raw(key.as_ptr()));
                        crate::startup::log(&format!(
                            "диалог: устаревшая HKCU-запись {clsid_str} удалена"
                        ));
                    }
                    if let Ok(d) = CoCreateInstance::<Option<&windows::core::IUnknown>, T>(
                        clsid, None, CLSCTX_ALL,
                    ) {
                        return Ok(d);
                    }
                    if class_problem
                        && register_dialog_class_in_hkcu(clsid_str, friendly, done_flag)
                    {
                        crate::startup::log(&format!(
                            "диалог: класс {clsid_str} дозаписан в HKCU, повторная попытка"
                        ));
                        return CoCreateInstance::<Option<&windows::core::IUnknown>, T>(
                            clsid, None, CLSCTX_ALL,
                        )
                        .map_err(|e2| format!("Не удалось создать диалог: {e2}"));
                    }
                }
                Err(format!("Не удалось создать диалог: {e}"))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Современные диалоги (IFileDialog)
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn modern_open_archive(title: &str) -> DialogResult<PathBuf> {
    unsafe {
        let dialog = create_dialog_instance::<IFileOpenDialog>(
            &CLSID_FILE_OPEN_DIALOG,
            CLSID_FILE_OPEN_DIALOG_STR,
            "File Open Dialog",
            &OPEN_CLASS_FIXED,
        )?;
        let mut opts = hr(dialog.GetOptions(), "Не удалось получить параметры диалога")?;
        opts |= FOS_FORCEFILESYSTEM;
        hr(dialog.SetOptions(opts), "Не удалось настроить диалог")?;
        // буферы живут до конца функции — указатели внутри SPEC валидны при Show
        let bufs: Vec<(Vec<u16>, Vec<u16>)> = [
            ("Все поддерживаемые архивы",
             "*.aura;*.7z;*.zip;*.jar;*.war;*.ear;*.tar;*.tgz;*.tar.gz;*.tbz2;*.tar.bz2;*.txz;*.tar.xz;*.tar.zst;*.tzst;*.rar;*.cab;*.cpio;*.ar;*.a;*.lib;*.lha;*.lzh"),
            (".aura", "*.aura"),
            ("7z и zip", "*.7z;*.zip"),
        ]
        .iter()
        .map(|(n, s)| (pw(n), pw(s)))
        .collect();
        let filter_list: Vec<COMDLG_FILTERSPEC> = bufs
            .iter()
            .map(|(n, s)| COMDLG_FILTERSPEC {
                pszName: PCWSTR::from_raw(n.as_ptr()),
                pszSpec: PCWSTR::from_raw(s.as_ptr()),
            })
            .collect();
        let _ = dialog.SetFileTypes(&filter_list);
        let t = pw(title);
        let _ = dialog.SetTitle(PCWSTR::from_raw(t.as_ptr()));
        if hr_show(dialog.Show(owner_window()), "Не удалось открыть диалог")?.is_none()
        {
            return Ok(None); // пользователь отменил — без фолбэка
        };

        let item = hr(dialog.GetResult(), "Не удалось получить выбор")?;
        let display_name: PWSTR = hr(
            item.GetDisplayName(SIGDN_FILESYSPATH),
            "Не удалось получить путь",
        )?;
        Ok(Some(PathBuf::from(take_pwstr(display_name))))
    }
}

#[cfg(windows)]
fn modern_open_files(title: &str) -> DialogResult<Vec<PathBuf>> {
    unsafe {
        let dialog = create_dialog_instance::<IFileOpenDialog>(
            &CLSID_FILE_OPEN_DIALOG,
            CLSID_FILE_OPEN_DIALOG_STR,
            "File Open Dialog",
            &OPEN_CLASS_FIXED,
        )?;
        let mut opts = hr(dialog.GetOptions(), "Не удалось получить параметры диалога")?;
        opts |= FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM;
        hr(dialog.SetOptions(opts), "Не удалось настроить диалог")?;
        let t = pw(title);
        let _ = dialog.SetTitle(PCWSTR::from_raw(t.as_ptr()));
        if hr_show(dialog.Show(owner_window()), "Не удалось открыть диалог")?.is_none()
        {
            return Ok(None); // пользователь отменил — без фолбэка
        };

        let results = hr(dialog.GetResults(), "Не удалось получить выбор")?;
        let count = hr(results.GetCount(), "Не удалось получить количество")?;
        let mut paths = Vec::new();
        for i in 0..count {
            if let Ok(item) = results.GetItemAt(i) {
                if let Ok(name) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                    paths.push(PathBuf::from(take_pwstr(name)));
                }
            }
        }
        if paths.is_empty() {
            Ok(None)
        } else {
            Ok(Some(paths))
        }
    }
}

#[cfg(windows)]
fn modern_pick_folder(title: &str) -> DialogResult<PathBuf> {
    unsafe {
        let dialog = create_dialog_instance::<IFileOpenDialog>(
            &CLSID_FILE_OPEN_DIALOG,
            CLSID_FILE_OPEN_DIALOG_STR,
            "File Open Dialog",
            &OPEN_CLASS_FIXED,
        )?;
        let mut opts = hr(dialog.GetOptions(), "Не удалось получить параметры диалога")?;
        opts |= FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM;
        hr(dialog.SetOptions(opts), "Не удалось настроить диалог")?;
        let t = pw(title);
        let _ = dialog.SetTitle(PCWSTR::from_raw(t.as_ptr()));
        if hr_show(dialog.Show(owner_window()), "Не удалось открыть диалог")?.is_none()
        {
            return Ok(None); // пользователь отменил — без фолбэка
        };

        let item = hr(dialog.GetResult(), "Не удалось получить выбор")?;
        let name: PWSTR = hr(
            item.GetDisplayName(SIGDN_FILESYSPATH),
            "Не удалось получить путь",
        )?;
        Ok(Some(PathBuf::from(take_pwstr(name))))
    }
}

#[cfg(windows)]
fn modern_save(title: &str, default_name: &str, ext: &str) -> DialogResult<PathBuf> {
    unsafe {
        let dialog = create_dialog_instance::<IFileSaveDialog>(
            &CLSID_FILE_SAVE_DIALOG,
            CLSID_FILE_SAVE_DIALOG_STR,
            "File Save Dialog",
            &SAVE_CLASS_FIXED,
        )?;
        let mut opts = hr(dialog.GetOptions(), "Не удалось получить параметры диалога")?;
        opts |= FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM;
        hr(dialog.SetOptions(opts), "Не удалось настроить диалог")?;
        let n = pw(default_name);
        let _ = dialog.SetFileName(PCWSTR::from_raw(n.as_ptr()));
        let e = pw(ext);
        let _ = dialog.SetDefaultExtension(PCWSTR::from_raw(e.as_ptr()));
        let t = pw(title);
        let _ = dialog.SetTitle(PCWSTR::from_raw(t.as_ptr()));
        if hr_show(dialog.Show(owner_window()), "Не удалось открыть диалог")?.is_none()
        {
            return Ok(None); // пользователь отменил — без фолбэка
        };

        let item = hr(dialog.GetResult(), "Не удалось получить выбор")?;
        let name: PWSTR = hr(
            item.GetDisplayName(SIGDN_FILESYSPATH),
            "Не удалось получить путь",
        )?;
        Ok(Some(PathBuf::from(take_pwstr(name))))
    }
}

// ---------------------------------------------------------------------------
// Классические фолбэки (comdlg32 / shell32 — без COM-коклассов)
// ---------------------------------------------------------------------------

/// Открыть файл(ы) через GetOpenFileNameW. `multi` — мультивыбор.
#[cfg(windows)]
unsafe fn classic_open_files(title: &str, filter: &str, multi: bool) -> DialogResult<Vec<PathBuf>> {
    use windows::Win32::UI::Controls::Dialogs::{
        CommDlgExtendedError, GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER,
        OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    let title_w = pw(title);
    let filter_w = pw(&format!("{filter}\0"));
    let mut file_buf = vec![0u16; 65536];
    let mut ofn = OPENFILENAMEW::default();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner_window();
    ofn.lpstrFilter = PCWSTR::from_raw(filter_w.as_ptr());
    ofn.lpstrFile = PWSTR::from_raw(file_buf.as_mut_ptr());
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = PCWSTR::from_raw(title_w.as_ptr());
    ofn.Flags = OFN_EXPLORER | OFN_HIDEREADONLY | OFN_PATHMUSTEXIST | OFN_FILEMUSTEXIST;
    if multi {
        ofn.Flags |= OFN_ALLOWMULTISELECT;
    }

    if GetOpenFileNameW(&mut ofn).as_bool() {
        // буфер: либо один полный путь, либо �каталог\0имя1\0имя2…\0\0�
        let mut parts: Vec<String> = Vec::new();
        let mut start = 0usize;
        for i in 0..file_buf.len() {
            if file_buf[i] == 0 {
                if i == start {
                    break;
                }
                parts.push(String::from_utf16_lossy(&file_buf[start..i]));
                start = i + 1;
                if start >= file_buf.len() || file_buf[start] == 0 {
                    break;
                }
            }
        }
        if parts.is_empty() {
            return Ok(None);
        }
        let mut paths = Vec::new();
        if parts.len() == 1 {
            paths.push(PathBuf::from(&parts[0]));
        } else {
            let dir = Path::new(&parts[0]);
            for name in &parts[1..] {
                paths.push(dir.join(name));
            }
        }
        Ok(Some(paths))
    } else {
        let err = CommDlgExtendedError();
        if err.0 == 0 {
            Ok(None) // отмена пользователя
        } else {
            Err(format!(
                "Классический диалог не открылся (код {:#06x})",
                err.0
            ))
        }
    }
}

/// Сохранить файл через GetSaveFileNameW.
#[cfg(windows)]
unsafe fn classic_save(title: &str, default_name: &str, ext: &str) -> DialogResult<PathBuf> {
    use windows::Win32::UI::Controls::Dialogs::{
        CommDlgExtendedError, GetSaveFileNameW, OFN_HIDEREADONLY, OFN_OVERWRITEPROMPT,
        OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    let title_w = pw(title);
    let ext_w = pw(ext);
    let filter_w = pw("Все файлы (*.*)\0*.*\0\0");
    let mut file_buf = vec![0u16; 32768];
    for (i, c) in default_name.encode_utf16().enumerate() {
        if i + 1 < file_buf.len() {
            file_buf[i] = c;
        }
    }
    let mut ofn = OPENFILENAMEW::default();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner_window();
    ofn.lpstrFilter = PCWSTR::from_raw(filter_w.as_ptr());
    ofn.lpstrFile = PWSTR::from_raw(file_buf.as_mut_ptr());
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = PCWSTR::from_raw(title_w.as_ptr());
    ofn.lpstrDefExt = PCWSTR::from_raw(ext_w.as_ptr());
    ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY;

    if GetSaveFileNameW(&mut ofn).as_bool() {
        let len = file_buf.iter().position(|&c| c == 0).unwrap_or(0);
        Ok(Some(PathBuf::from(String::from_utf16_lossy(
            &file_buf[..len],
        ))))
    } else {
        let err = CommDlgExtendedError();
        if err.0 == 0 {
            Ok(None)
        } else {
            Err(format!(
                "Классический диалог не открылся (код {:#06x})",
                err.0
            ))
        }
    }
}

/// Выбрать папку через SHBrowseForFolderW (без IFileOpenDialog).
#[cfg(windows)]
unsafe fn classic_pick_folder(title: &str) -> DialogResult<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
        BROWSEINFOW,
    };

    let title_w = pw(title);
    let mut display = [0u16; 260];
    let mut bi = BROWSEINFOW::default();
    bi.hwndOwner = owner_window();
    bi.lpszTitle = PCWSTR::from_raw(title_w.as_ptr());
    bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
    bi.pszDisplayName = PWSTR::from_raw(display.as_mut_ptr());

    let pidl = SHBrowseForFolderW(&bi);
    if pidl.is_null() {
        return Ok(None);
    }
    let mut path = [0u16; 260];
    let ok = SHGetPathFromIDListW(pidl, &mut path).as_bool();
    CoTaskMemFree(Some(pidl as *const core::ffi::c_void));
    if ok {
        let len = path.iter().position(|&c| c == 0).unwrap_or(0);
        Ok(Some(PathBuf::from(String::from_utf16_lossy(&path[..len]))))
    } else {
        Err("Не удалось получить выбранный каталог".into())
    }
}

// ---------------------------------------------------------------------------
// Публичные диалоги: современный диалог + классический фолбэк
// ---------------------------------------------------------------------------

/// Диалог открытия одного архива с фильтром *.7z;*.zip.
#[cfg(windows)]
pub fn open_archive_dialog(title: &str) -> Receiver<DialogResult<PathBuf>> {
    let title = title.to_string();
    com_thread(move || match modern_open_archive(&title) {
        Ok(r) => Ok(r),
        Err(e) => {
            crate::startup::log(&format!(
                "диалог: современный �{title}� не открылся: {e}; фолбэк comdlg32"
            ));
            unsafe {
                classic_open_files(
                    &title,
                    "Все поддерживаемые архивы\0*.aura;*.7z;*.zip;*.jar;*.war;*.ear;*.tar;*.tgz;*.tar.gz;*.tbz2;*.tar.bz2;*.txz;*.tar.xz;*.tar.zst;*.tzst;*.rar;*.cab;*.cpio;*.ar;*.a;*.lib;*.lha;*.lzh\0.aura\0*.aura\07z и zip\0*.7z;*.zip\0\0",
                    false,
                )
                .map(|opt| opt.and_then(|paths| paths.into_iter().next()))
            }
        }
    })
}

/// Диалог выбора нескольких файлов (Ctrl/Shift в диалоге Windows).
#[cfg(windows)]
pub fn open_files_dialog(title: &str) -> Receiver<DialogResult<Vec<PathBuf>>> {
    let title = title.to_string();
    com_thread(move || match modern_open_files(&title) {
        Ok(r) => Ok(r),
        Err(e) => {
            crate::startup::log(&format!(
                "диалог: современный �{title}� не открылся: {e}; фолбэк comdlg32"
            ));
            unsafe { classic_open_files(&title, "Все файлы (*.*)\0*.*\0\0", true) }
        }
    })
}

/// Диалог выбора папки.
#[cfg(windows)]
pub fn pick_folder_dialog(title: &str) -> Receiver<DialogResult<PathBuf>> {
    let title = title.to_string();
    com_thread(move || match modern_pick_folder(&title) {
        Ok(r) => Ok(r),
        Err(e) => {
            crate::startup::log(&format!(
                "диалог: современный �{title}� не открылся: {e}; фолбэк shell32"
            ));
            unsafe { classic_pick_folder(&title) }
        }
    })
}

/// Диалог сохранения файла (возвращает путь).
#[cfg(windows)]
pub fn save_dialog(title: &str, default_name: &str, ext: &str) -> Receiver<DialogResult<PathBuf>> {
    let title = title.to_string();
    let default_name = default_name.to_string();
    let ext = ext.to_string();
    com_thread(move || match modern_save(&title, &default_name, &ext) {
        Ok(r) => Ok(r),
        Err(e) => {
            crate::startup::log(&format!(
                "диалог: современный �{title}� не открылся: {e}; фолбэк comdlg32"
            ));
            unsafe { classic_save(&title, &default_name, &ext) }
        }
    })
}

/// Дождаться результата диалога внутри `cx.spawn`, не блокируя UI-поток.
pub async fn await_dialog<T: 'static>(
    rx: Receiver<DialogResult<T>>,
    cx: &mut gpui::AsyncApp,
) -> DialogResult<T> {
    loop {
        match rx.try_recv() {
            Ok(value) => return value,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                return Err("Поток диалога завершился аварийно".into())
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(90))
                    .await;
            }
        }
    }
}

/// Диалог открытия одного файла с произвольным фильтром
/// `filters = [(название, "ф*;ф*"), ...]`.
#[cfg(windows)]
pub fn open_file_dialog_filtered(
    title: &str,
    filters: &[(&'static str, &'static str)],
) -> Receiver<DialogResult<PathBuf>> {
    let title = title.to_string();
    let filters: Vec<(String, String)> = filters
        .iter()
        .map(|(n, s)| (n.to_string(), s.to_string()))
        .collect();
    com_thread(move || unsafe {
        let res: DialogResult<PathBuf> = (|| {
            let dialog = create_dialog_instance::<IFileOpenDialog>(
                &CLSID_FILE_OPEN_DIALOG,
                CLSID_FILE_OPEN_DIALOG_STR,
                "File Open Dialog",
                &OPEN_CLASS_FIXED,
            )?;
            let mut opts = hr(dialog.GetOptions(), "Не удалось получить параметры диалога")?;
            opts |= FOS_FORCEFILESYSTEM;
            hr(dialog.SetOptions(opts), "Не удалось настроить диалог")?;
            let bufs: Vec<(Vec<u16>, Vec<u16>)> =
                filters.iter().map(|(n, s)| (pw(n), pw(s))).collect();
            let filter_list: Vec<COMDLG_FILTERSPEC> = bufs
                .iter()
                .map(|(n, s)| COMDLG_FILTERSPEC {
                    pszName: PCWSTR::from_raw(n.as_ptr()),
                    pszSpec: PCWSTR::from_raw(s.as_ptr()),
                })
                .collect();
            let _ = dialog.SetFileTypes(&filter_list);
            let t = pw(&title);
            let _ = dialog.SetTitle(PCWSTR::from_raw(t.as_ptr()));
            if hr_show(dialog.Show(owner_window()), "Не удалось открыть диалог")?.is_none()
            {
                return Ok(None); // пользователь отменил — без фолбэка
            };

            let item = hr(dialog.GetResult(), "Не удалось получить выбор")?;
            let display_name: PWSTR = hr(
                item.GetDisplayName(SIGDN_FILESYSPATH),
                "Не удалось получить путь",
            )?;
            Ok(Some(PathBuf::from(take_pwstr(display_name))))
        })();
        if let Err(e) = &res {
            crate::startup::log(&format!(
                "диалог: современный �{title}� не открылся: {e}; фолбэк comdlg32"
            ));
            let spec = filters
                .iter()
                .map(|(n, s)| format!("{n}\x00{s}"))
                .collect::<Vec<_>>()
                .join("\x00");
            let spec = format!("{}\x00\x00", spec);
            return classic_open_files(&title, &spec, false)
                .map(|opt| opt.and_then(|paths| paths.into_iter().next()));
        }
        res
    })
}

// ---------------------------------------------------------------------------
// Не-Windows бэкенд (rfd): та же публичная поверхность — Receiver-канал
// с DialogResult, диалоги в отдельном потоке, UI-поток ждёт в await_dialog.
// ---------------------------------------------------------------------------

#[cfg(not(windows))]
fn spawn_dialog<T: Send + 'static>(
    job: impl FnOnce() -> DialogResult<T> + Send + 'static,
) -> Receiver<DialogResult<T>> {
    let (tx, rx) = channel::<DialogResult<T>>();
    std::thread::spawn(move || {
        let _ = tx.send(job());
    });
    rx
}

#[cfg(not(windows))]
pub fn open_archive_dialog(title: &str) -> Receiver<DialogResult<PathBuf>> {
    let title = title.to_string();
    spawn_dialog(move || {
        let dialog = rfd::FileDialog::new()
            .set_title(&title)
            .add_filter(
                "Все поддерживаемые архивы",
                &[
                    "aura", "7z", "zip", "jar", "war", "ear", "tar", "tgz", "tbz2", "bz2", "txz",
                    "xz", "zst", "tzst", "zstd", "rar", "cab", "cpio", "ar", "a", "lib", "lha",
                    "lzh", "gz",
                ],
            )
            .add_filter(".aura", &["aura"])
            .add_filter("7z и zip", &["7z", "zip"]);
        Ok(dialog.pick_file())
    })
}

#[cfg(not(windows))]
pub fn open_files_dialog(title: &str) -> Receiver<DialogResult<Vec<PathBuf>>> {
    let title = title.to_string();
    spawn_dialog(move || {
        let paths = rfd::FileDialog::new()
            .set_title(&title)
            .pick_files()
            .filter(|v| !v.is_empty());
        Ok(paths)
    })
}

#[cfg(not(windows))]
pub fn pick_folder_dialog(title: &str) -> Receiver<DialogResult<PathBuf>> {
    let title = title.to_string();
    spawn_dialog(move || {
        let folder = rfd::FileDialog::new().set_title(&title).pick_folder();
        Ok(folder)
    })
}

#[cfg(not(windows))]
pub fn save_dialog(title: &str, default_name: &str, _ext: &str) -> Receiver<DialogResult<PathBuf>> {
    let title = title.to_string();
    let default_name = default_name.to_string();
    spawn_dialog(move || {
        let path = rfd::FileDialog::new()
            .set_title(&title)
            .set_file_name(&default_name)
            .save_file();
        Ok(path)
    })
}

/// Диалог открытия одного файла с произвольным фильтром
/// `filters = [(название, "ф*;ф*"), ...]`.
#[cfg(not(windows))]
pub fn open_file_dialog_filtered(
    title: &str,
    filters: &[(&'static str, &'static str)],
) -> Receiver<DialogResult<PathBuf>> {
    let title = title.to_string();
    let filters: Vec<(String, String)> = filters
        .iter()
        .map(|(n, s)| (n.to_string(), s.to_string()))
        .collect();
    spawn_dialog(move || {
        let mut dialog = rfd::FileDialog::new().set_title(&title);
        for (name, spec) in &filters {
            let exts: Vec<String> = spec
                .split(';')
                .map(|p| {
                    p.trim()
                        .trim_start_matches("*.")
                        .trim_start_matches('.')
                        .to_string()
                })
                .filter(|e| !e.is_empty() && e != "*")
                .collect();
            if !exts.is_empty() {
                let refs: Vec<&str> = exts.iter().map(|e| e.as_str()).collect();
                dialog = dialog.add_filter(name, &refs);
            }
        }
        Ok(dialog.pick_file())
    })
}
