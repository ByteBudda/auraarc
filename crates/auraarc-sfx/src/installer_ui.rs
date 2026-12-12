//! Диалоги, прогресс-окно, ярлыки и запуск программ установщика.

use crate::LockRecover as _;
use windows::core::{Interface, GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};

use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{WaitForSingleObject, INFINITE};
use windows::Win32::UI::Controls::{PBM_SETPOS, PBM_SETRANGE32, PROGRESS_CLASSW};
use windows::Win32::UI::Shell::{
    IFileOpenDialog, IShellLinkW, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SEE_MASK_NOCLOSEPROCESS,
    SHELLEXECUTEINFOW, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, IsWindow,
    LoadCursorW, MessageBoxW, RegisterClassW, SendMessageW, SetWindowTextW, ShowWindow, IDC_ARROW,
    IDNO, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO,
    MB_YESNOCANCEL, SW_SHOW, WINDOW_EX_STYLE, WM_PAINT, WNDCLASSW, WS_CHILD, WS_OVERLAPPEDWINDOW,
    WS_VISIBLE,
};

// Стабильные CLSID (в windows-0.58 нет констант коклассов)
const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_C000_000000000046);
const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xDC1C5A9C_E88A_4dde_A5A1_60F82A20AEF7);

pub const WM_APP_FINISHED: u32 = 0x0400 + 11;
/// Прогресс (permille 0..1000) в окно прогресса.
pub const WM_APP_PROGRESS: u32 = 0x0400 + 13;

/// Сообщение worker-потока «установка завершена».
pub fn post_finished(hwnd: windows::Win32::Foundation::HWND) {
    unsafe {
        // SFX-01: не постим в уничтоженное окно — сообщение потерялось бы
        if windows::Win32::UI::WindowsAndMessaging::IsWindow(hwnd).as_bool() {
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                hwnd,
                WM_APP_FINISHED,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// Прогресс из worker-потока: не постим в уничтоженное окно.
/// Раунд 54: `text` — подпись текущего файла/процента для окна.
pub fn post_progress(hwnd: windows::Win32::Foundation::HWND, permille: u32, text: &str) {
    unsafe {
        if windows::Win32::UI::WindowsAndMessaging::IsWindow(hwnd).as_bool() {
            *PROG_TEXT.lock_recover() = text.to_string();
            let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                hwnd,
                WM_APP_PROGRESS,
                WPARAM(permille as usize),
                LPARAM(0),
            );
        }
    }
}

/// Текст подписи прогресса (обновляется воркером до поста сообщения).
static PROG_TEXT: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
/// HWND STATIC-метки прогресса (для обновления подписи).
static PROG_LABEL: std::sync::Mutex<Option<isize>> = std::sync::Mutex::new(None);

pub fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

/// Да (IDYES) / нет.
pub fn ask(title: &str, text: &str) -> bool {
    unsafe {
        let t = wide(title);
        let m = wide(text);
        let flags = MB_YESNO | MB_SETFOREGROUND | MB_TOPMOST;
        MessageBoxW(
            None,
            PCWSTR::from_raw(m.as_ptr()),
            PCWSTR::from_raw(t.as_ptr()),
            flags,
        ) == IDYES
    }
}

/// Раунд 56/L1: три варианта ответа (7z-стиль): Some(true) — «Да»
/// (заменить все), Some(false) — «Нет» (пропускать существующие),
/// None — «Отмена».
pub fn ask3(title: &str, text: &str) -> Option<bool> {
    unsafe {
        let t = wide(title);
        let m = wide(text);
        let flags = MB_YESNOCANCEL | MB_SETFOREGROUND | MB_TOPMOST;
        match MessageBoxW(
            None,
            PCWSTR::from_raw(m.as_ptr()),
            PCWSTR::from_raw(t.as_ptr()),
            flags,
        ) {
            IDYES => Some(true),
            IDNO => Some(false),
            _ => None,
        }
    }
}

pub fn error_box(title: &str, text: &str) {
    unsafe {
        let t = wide(title);
        let m = wide(text);
        MessageBoxW(
            None,
            PCWSTR::from_raw(m.as_ptr()),
            PCWSTR::from_raw(t.as_ptr()),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}

pub fn info_box(title: &str, text: &str) {
    unsafe {
        let t = wide(title);
        let m = wide(text);
        MessageBoxW(
            None,
            PCWSTR::from_raw(m.as_ptr()),
            PCWSTR::from_raw(t.as_ptr()),
            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}

/// Диалог выбора каталога установки.
/// На системах без регистрации кокласса {DC1C5A9C-…} в HKLM класс
/// дозаписывается в HKCU (без прав админа) и попытка повторяется;
/// при повторной неудаче — SHBrowseForFolderW без COM-коклассов.
pub fn pick_folder(title: &str) -> Option<std::path::PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog =
            match CoCreateInstance(&CLSID_FILE_OPEN_DIALOG, None, CLSCTX_ALL) {
                Ok(d) => d,
                Err(e) => {
                    if e.code().0 == 0x8004_0154u32 as i32 && register_dialog_class_in_hkcu() {
                        match CoCreateInstance(&CLSID_FILE_OPEN_DIALOG, None, CLSCTX_ALL) {
                            Ok(d) => d,
                            Err(_) => return classic_pick_folder(title),
                        }
                    } else {
                        return classic_pick_folder(title);
                    }
                }
            };
        let mut opts = dialog.GetOptions().ok()?;
        opts |= FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM;
        dialog.SetOptions(opts).ok()?;
        let t = wide(title);
        dialog.SetTitle(PCWSTR::from_raw(t.as_ptr())).ok()?;
        dialog.Show(HWND::default()).ok()?;
        let item = dialog.GetResult().ok()?;
        let name: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let ptr = name.as_ptr();
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let s = String::from_utf16_lossy(slice);
        // строка выделена CoTaskMemAlloc — освобождаем (иначе утечка на
        // каждый показ диалога выбора папки)
        windows::Win32::System::Com::CoTaskMemFree(Some(ptr as *const core::ffi::c_void));
        Some(std::path::PathBuf::from(s))
    }
}

/// Резерв: выбрать папку через SHBrowseForFolderW (shell32, без IFileDialog).
unsafe fn classic_pick_folder(title: &str) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
        BROWSEINFOW,
    };

    let title_w = wide(title);
    let mut display = [0u16; 260];
    let mut bi = BROWSEINFOW::default();
    bi.hwndOwner = HWND::default();
    bi.lpszTitle = PCWSTR::from_raw(title_w.as_ptr());
    bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
    bi.pszDisplayName = PWSTR::from_raw(display.as_mut_ptr());

    let pidl = SHBrowseForFolderW(&bi);
    if pidl.is_null() {
        return None;
    }
    let mut path = [0u16; 260];
    let ok = SHGetPathFromIDListW(pidl, &mut path).as_bool();
    CoTaskMemFree(Some(pidl as *const core::ffi::c_void));
    if ok {
        let len = path.iter().position(|&c| c == 0).unwrap_or(0);
        Some(std::path::PathBuf::from(String::from_utf16_lossy(
            &path[..len],
        )))
    } else {
        None
    }
}

/// Дозаписать кокласс File Open Dialog в HKCU\Software\Classes\CLSID
/// (HKCR — мерж-view; HKCU перекрывает HKLM, права админа не нужны).
fn register_dialog_class_in_hkcu() -> bool {
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, REG_SZ,
    };

    const CLSID_STR: &str = "{DC1C5A9C-E88A-4DDE-A5A1-60F82A20AEF7}";
    unsafe {
        // путь к shell32.dll — реализация диалога (расхождение с dialog.rs
        // аудита 12: comdlg32.dll неверна, кокласс File Open Dialog живёт в shell32)
        let mut sysdir = [0u16; 260];
        let n = windows::Win32::System::SystemInformation::GetSystemDirectoryW(Some(&mut sysdir));
        let n = (n as usize).min(260);
        let comdlg = format!("{}\\shell32.dll", String::from_utf16_lossy(&sysdir[..n]));

        let clsid_key = wide(&format!("Software\\Classes\\CLSID\\{CLSID_STR}"));
        let mut hk = HKEY::default();
        if RegCreateKeyW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(clsid_key.as_ptr()),
            &mut hk,
        )
        .is_err()
        {
            return false;
        }
        let friendly = wide("File Open Dialog");
        let _ = RegSetValueExW(
            hk,
            PCWSTR::null(),
            0,
            REG_SZ,
            Some(std::slice::from_raw_parts(
                friendly.as_ptr() as *const u8,
                friendly.len() * 2,
            )),
        );

        let inproc_key = wide(&format!(
            "Software\\Classes\\CLSID\\{CLSID_STR}\\InprocServer32"
        ));
        let mut hk2 = HKEY::default();
        if RegCreateKeyW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(inproc_key.as_ptr()),
            &mut hk2,
        )
        .is_err()
        {
            let _ = RegCloseKey(hk);
            return false;
        }
        let comdlg_w = wide(&comdlg);
        let _ = RegSetValueExW(
            hk2,
            PCWSTR::null(),
            0,
            REG_SZ,
            Some(std::slice::from_raw_parts(
                comdlg_w.as_ptr() as *const u8,
                comdlg_w.len() * 2,
            )),
        );
        let threading = wide("Apartment");
        let threading_name = wide("ThreadingModel");
        let _ = RegSetValueExW(
            hk2,
            PCWSTR::from_raw(threading_name.as_ptr()),
            0,
            REG_SZ,
            Some(std::slice::from_raw_parts(
                threading.as_ptr() as *const u8,
                threading.len() * 2,
            )),
        );
        let _ = RegCloseKey(hk2);
        let _ = RegCloseKey(hk);
    }
    true
}

/// Создать ярлык (.lnk) через IShellLinkW + IPersistFile.
/// Раунд 57: `icon` — «путь[,индекс]» (SetIconLocation); пусто — иконка
/// берётся от target как раньше.
pub fn create_shortcut(
    dir: &str,
    name: &str,
    target: &str,
    args: &str,
    icon: &str,
) -> Result<(), String> {
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&CLSID_SHELL_LINK, None, CLSCTX_ALL)
            .map_err(|e| format!("IShellLinkW: {e}"))?;
        link.SetPath(PCWSTR::from_raw(wide(target).as_ptr()))
            .map_err(|e| format!("SetPath: {e}"))?;
        if !args.is_empty() {
            let _ = link.SetArguments(PCWSTR::from_raw(wide(args).as_ptr()));
        }
        // раунд 57: своя иконка ярлыка. Формат поля: "путь" или
        // "путь,индекс" — только числовое продолжение после последней
        // запятой считаем индексом (в пути запятая легальна).
        if !icon.is_empty() {
            let (ipath, idx) = match icon.rsplit_once(',') {
                Some((p, sfx)) if !p.is_empty() && sfx.trim().parse::<i32>().is_ok() => {
                    (p.to_string(), sfx.trim().parse::<i32>().unwrap_or(0))
                }
                _ => (icon.to_string(), 0),
            };
            let _ = link.SetIconLocation(PCWSTR::from_raw(wide(&ipath).as_ptr()), idx);
        }
        // рабочая папка = каталог программы: приложения, ищущие ресурсы/
        // DLL рядом с exe, падают без этого
        if let Some(tdir) = std::path::Path::new(target).parent() {
            let _ =
                link.SetWorkingDirectory(PCWSTR::from_raw(wide(&tdir.to_string_lossy()).as_ptr()));
        }
        // Save не создаёт каталог: подпапка меню «Пуск» упала бы
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir))?;
        let file: windows::Win32::System::Com::IPersistFile =
            link.cast().map_err(|e| format!("IPersistFile: {e}"))?;
        let path = std::path::PathBuf::from(dir).join(format!("{name}.lnk"));
        file.Save(
            PCWSTR::from_raw(wide(&path.to_string_lossy()).as_ptr()),
            true,
        )
        .map_err(|e| format!("Сохранение ярлыка: {e}"))?;
        Ok(())
    }
}

/// Раскрыть переменные окружения (%VAR%).
pub fn expand_env(s: &str) -> String {
    unsafe {
        use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
        let src = wide(s);
        let mut buf = vec![0u16; 2048];
        let n = ExpandEnvironmentStringsW(PCWSTR::from_raw(src.as_ptr()), Some(&mut buf));
        let n = n as usize;
        if n > 1 && n <= buf.len() {
            String::from_utf16_lossy(&buf[..n - 1])
        } else {
            s.to_string()
        }
    }
}

fn split_cmdline(program: &str) -> (String, String) {
    let program = program.trim();
    if let Some(rest) = program.strip_prefix('"') {
        if let Some(end) = rest.find('"') {
            return (rest[..end].to_string(), rest[end + 1..].trim().to_string());
        }
    }
    match program.split_once(' ') {
        Some((a, b)) => (a.to_string(), b.to_string()),
        None => (program.to_string(), String::new()),
    }
}

/// Запуск программы (опционально с ожиданием завершения). verb — Some("runas")
/// для запроса прав администратора.
pub fn run_program_verb(
    dir: &str,
    program: &str,
    wait: bool,
    verb: Option<&str>,
) -> Result<(), String> {
    use windows::Win32::UI::Shell::ShellExecuteExW;
    unsafe {
        let (prog, args) = split_cmdline(program);
        let prog = expand_env(&prog);
        let args = expand_env(&args);
        // ВАЖНО: буферы wide() нужно держать живыми до вызова ShellExecuteExW —
        // указатели на временные Vec<u16> умирают в конце statement'а, и
        // оболочка читает мусор (отсюда «иероглифы» в имени файла)
        let prog_w = wide(&prog);
        let args_w = wide(&args);
        let dir_w = wide(dir);
        let verb_w = verb.map(wide);
        let mut sei = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: if wait {
                SEE_MASK_NOCLOSEPROCESS
            } else {
                windows::Win32::UI::Shell::SEE_MASK_DEFAULT
            },
            lpVerb: match &verb_w {
                Some(v) => PCWSTR::from_raw(v.as_ptr()),
                None => PCWSTR::null(),
            },
            lpFile: PCWSTR::from_raw(prog_w.as_ptr()),
            lpParameters: PCWSTR::from_raw(args_w.as_ptr()),
            lpDirectory: PCWSTR::from_raw(dir_w.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut sei).map_err(|e| format!("Не удалось запустить «{prog}»: {e}"))?;
        if wait && !sei.hProcess.is_invalid() {
            let _ = WaitForSingleObject(sei.hProcess, INFINITE);
            let _ = CloseHandle(sei.hProcess);
        }
        Ok(())
    }
}

/// Запуск программы (опционально с ожиданием завершения).
pub fn run_program(dir: &str, program: &str, wait: bool) -> Result<(), String> {
    run_program_verb(dir, program, wait, None)
}

// ---------------------------------------------------------------------------
// Раунд 57 (10.2): иконка окон установщика из конфига (base64 PNG/ICO).
// HICON создаётся один раз на процесс и раздаётся всем окнам через
// WM_SETICON (ICON_SMALL/ICON_BIG).
// ---------------------------------------------------------------------------

/// Байты иконки из конфига (PNG или .ico; пусто — системная иконка).
static WIN_ICON_BYTES: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());
/// Кешированный HICON (isize — HICON не Send, но создание только в
/// потоках, создающих окна; хэндл годен для любого HWND процесса).
static WIN_ICON_HICON: std::sync::Mutex<Option<isize>> = std::sync::Mutex::new(None);

/// Задать байты иконки окон (вызывается стабом после разбора конфига).
pub fn set_window_icon_bytes(bytes: &[u8]) {
    *WIN_ICON_BYTES.lock_recover() = bytes.to_vec();
}

/// HICON из байтов конфига: PNG — как есть (CreateIconFromResourceEx
/// понимает PNG с Vista), .ico — первая картинка каталога (данные RT_ICON).
unsafe fn window_hicon() -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconFromResourceEx, HICON, LR_DEFAULTCOLOR,
    };
    if let Some(h) = *WIN_ICON_HICON.lock_recover() {
        return Some(HICON(h as *mut core::ffi::c_void));
    }
    let bytes = WIN_ICON_BYTES.lock_recover().clone();
    if bytes.is_empty() {
        return None;
    }
    let is_png = bytes.len() >= 4 && bytes[0..4] == [0x89, 0x50, 0x4E, 0x47];
    let data = if is_png {
        bytes
    } else {
        auraarc_core::sfx::ico_first_image(&bytes)?
    };
    // dwVer 0x00030000 — формат ресурсов; размер 0 — натуральный размер картинки
    let hicon = CreateIconFromResourceEx(&data, true, 0x0003_0000, 0, 0, LR_DEFAULTCOLOR).ok()?;
    *WIN_ICON_HICON.lock_recover() = Some(hicon.0 as isize);
    Some(hicon)
}

/// WM_SETICON (маленькая + большая) окну установщика; без иконки в конфиге —
/// ничего не делает (окна остаются со стандартной иконкой процесса).
unsafe fn apply_window_icon(hwnd: HWND) {
    use windows::Win32::UI::WindowsAndMessaging::{ICON_BIG, ICON_SMALL, WM_SETICON};
    if let Some(h) = window_hicon() {
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            WPARAM(ICON_SMALL as usize),
            LPARAM(h.0 as isize),
        );
        let _ = SendMessageW(
            hwnd,
            WM_SETICON,
            WPARAM(ICON_BIG as usize),
            LPARAM(h.0 as isize),
        );
    }
}

// ---------------------------------------------------------------------------
// Прогресс-окно
// ---------------------------------------------------------------------------

unsafe extern "system" fn prog_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            // фон окна по теме (класс больше не несёт кисть — она одна
            // на тему при одноразовой регистрации, а тема бывает разной)
            use windows::Win32::Graphics::Gdi::*;
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = windows::Win32::Foundation::RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
            let bgb = CreateSolidBrush(col(prog_bg_color()));
            FillRect(hdc, &rc, bgb);
            let _ = DeleteObject(HGDIOBJ(bgb.0));
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        // SFX-01: закрытие крестиком уничтожало окно, сообщение
        // WM_APP_FINISHED терялось и pump_until_finished висел навсегда.
        // Теперь крестик/Alt+F4 = «Отмена»: распаковка прерывается в хуке
        // прогресса, окно закрывается после WM_APP_FINISHED воркера.
        windows::Win32::UI::WindowsAndMessaging::WM_CLOSE => {
            PROG_CANCEL.store(true, std::sync::atomic::Ordering::SeqCst);
            disable_cancel_button();
            LRESULT(0)
        }
        // кнопка «Отмена» (id 101)
        windows::Win32::UI::WindowsAndMessaging::WM_COMMAND => {
            let id = wparam.0 & 0xFFFF; // LOWORD: идентификатор контрола
            if id == PROG_BTN_CANCEL {
                PROG_CANCEL.store(true, std::sync::atomic::Ordering::SeqCst);
                disable_cancel_button();
            }
            LRESULT(0)
        }
        // SFX-03: реальный прогресс (permille) из worker-потока;
        // раунд 54: подпись текущего файла/процента в метке
        WM_APP_PROGRESS => {
            let pos = wparam.0 as i32;
            let bar = *PROG_BAR.lock_recover();
            if let Some(p) = bar {
                use windows::Win32::UI::Controls::PBM_SETPOS;
                let _ = SendMessageW(
                    windows::Win32::Foundation::HWND(p as *mut core::ffi::c_void),
                    PBM_SETPOS,
                    WPARAM(pos as usize),
                    LPARAM(0),
                );
            }
            // подпись: файл + процент (в потоке окна — безопасно)
            // Раунд 58 (44): аудит S-1 — кортеж-паттерн вычислял второй
            // элемент всегда: label.unwrap() паниковал при None внутри
            // оконной процедуры (abort). Проверяем по шагам.
            let label = *PROG_LABEL.lock_recover();
            let text = PROG_TEXT.lock_recover().clone();
            if let Some(l) = label {
                if IsWindow(HWND(l as *mut core::ffi::c_void)).as_bool() {
                    let _ = SetWindowTextW(
                        HWND(l as *mut core::ffi::c_void),
                        PCWSTR::from_raw(wide(&text).as_ptr()),
                    );
                }
            }
            LRESULT(0)
        }
        // подпись под полосой прогресса (STATIC-метка) — цвета по теме
        0x0138 => {
            // WM_CTLCOLORSTATIC: фон + текст. Кисть — кешированная (одна на
            // тему), НЕ новая на каждый вызов: возвращённую кисть удаляет
            // Windows, но утечка хэндла при каждой перерисовке недопустима
            use windows::Win32::Graphics::Gdi::*;
            unsafe {
                let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                let light = PROG_LIGHT.load(std::sync::atomic::Ordering::SeqCst);
                let (dim, bg): (u32, u32) = if light {
                    (PAL_CLASSIC.dim, PAL_CLASSIC.bg)
                } else {
                    (PAL_GLASS.dim, PAL_GLASS.bg)
                };
                SetTextColor(hdc, col(dim));
                SetBkColor(hdc, col(bg));
                PROG_BG_BRUSH.with(|b| {
                    let mut slot = b.borrow_mut();
                    match &*slot {
                        Some((l, br)) if *l == light => LRESULT(br.0 as isize),
                        _ => {
                            let br = CreateSolidBrush(col(bg));
                            *slot = Some((light, br));
                            LRESULT(br.0 as isize)
                        }
                    }
                })
            }
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Создать окно прогресса: (окно, полоса прогресса).
pub fn create_progress_window(title: &str, label: &str, light: bool) -> (HWND, HWND) {
    // новая установка — сброс флага отмены прошлой (процесс одноразовый,
    // но на всякий случай держим сброс у создания окна)
    PROG_CANCEL.store(false, std::sync::atomic::Ordering::SeqCst);
    *PROG_CANCEL_BTN.lock_recover() = None;
    *PROG_TEXT.lock_recover() = String::new();
    *PROG_LABEL.lock_recover() = None;
    // раунд 56: тема окна прогресса
    PROG_LIGHT.store(light, std::sync::atomic::Ordering::SeqCst);
    unsafe {
        // PROGRESS_CLASSW появляется в comctl32 v6 только после
        // InitCommonControlsEx(ICC_PROGRESS_CLASS) — без этого на части
        // конфигураций CreateWindowExW для прогресс-бара падает
        use windows::Win32::UI::Controls::{
            InitCommonControlsEx, ICC_PROGRESS_CLASS, INITCOMMONCONTROLSEX,
        };
        static CONTROLS_INIT: std::sync::Once = std::sync::Once::new();
        CONTROLS_INIT.call_once(|| {
            let icc = INITCOMMONCONTROLSEX {
                dwSize: core::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_PROGRESS_CLASS,
            };
            let _ = InitCommonControlsEx(&icc);
        });
        let hinstance: windows::Win32::Foundation::HINSTANCE = GetModuleHandleW(PCWSTR::null())
            .map(|h| h.into())
            .unwrap_or_default();
        let class_name: Vec<u16> = "AuraArcSfxProgress\0".encode_utf16().collect();
        let wc = WNDCLASSW {
            style: windows::Win32::UI::WindowsAndMessaging::WNDCLASS_STYLES(0),
            lpfnWndProc: Some(prog_wnd_proc),
            hInstance: hinstance,
            // фон рисуем в WM_PAINT (класс — один, темы разные)
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR::from_raw(class_name.as_ptr()),
            PCWSTR::from_raw(wide(title).as_ptr()),
            WS_OVERLAPPEDWINDOW
                & !windows::Win32::UI::WindowsAndMessaging::WS_MAXIMIZEBOX
                & !windows::Win32::UI::WindowsAndMessaging::WS_MINIMIZEBOX
                & !windows::Win32::UI::WindowsAndMessaging::WS_THICKFRAME,
            200,
            200,
            480,
            170,
            None,
            None,
            hinstance,
            None,
        )
        .unwrap_or_default();
        // Раунд 58 (44): аудит S-3 — .expect() в релизном установщике
        // паниковал вместо сообщения; окно может не создаться (нет comctl,
        // исчерпаны хэндлы) — тогда показываем MessageBox и работаем без
        // окна прогресса
        if hwnd.is_invalid() {
            let msg = wide("Не удалось открыть окно прогресса.\nУстановка продолжится без него.");
            let _ = MessageBoxW(
                None,
                PCWSTR::from_raw(msg.as_ptr()),
                PCWSTR::from_raw(wide(title).as_ptr()),
                MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
            );
            return (HWND::default(), HWND::default());
        }
        // раунд 57: иконка окон установщика (WM_SETICON из конфига)
        apply_window_icon(hwnd);

        // кнопка «Отмена» внизу справа: прерывает распаковку (аудит 15:
        // окно без «Отмена» — тупик при зависании)
        {
            let mut rc = windows::Win32::Foundation::RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
            let bw = 96i32;
            let bh = 28i32;
            let cancel = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR::from_raw(wide("BUTTON\0").as_ptr()),
                PCWSTR::from_raw(wide("Отмена\0").as_ptr()),
                WS_CHILD | WS_VISIBLE,
                rc.right - 16 - bw,
                rc.bottom - 16 - bh,
                bw,
                bh,
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::HMENU(
                    PROG_BTN_CANCEL as *mut core::ffi::c_void,
                ),
                hinstance,
                None,
            )
            .unwrap_or_default();
            // Раунд 58 (44): аудит S-3 — без кнопки «Отмена» работаем,
            // но окно остаётся; отмена доступна закрытием окна
            if !cancel.is_invalid() {
                *PROG_CANCEL_BTN.lock_recover() = Some(cancel.0 as isize);
            }
        }

        // заголовок и скруглённые углы (Win10/11): тема по настройке
        let dark: u32 = !PROG_LIGHT.load(std::sync::atomic::Ordering::SeqCst) as u32;
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const u32 as *const core::ffi::c_void,
            4,
        );
        let pref: u32 = 2; // DWMWCP_ROUND
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const u32 as *const core::ffi::c_void,
            4,
        );

        let label_hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR::from_raw(wide("STATIC\0").as_ptr()),
            PCWSTR::from_raw(wide(label).as_ptr()),
            WS_CHILD | WS_VISIBLE,
            16,
            16,
            440,
            22,
            hwnd,
            None,
            hinstance,
            None,
        )
        .unwrap_or_default();
        // Раунд 58 (44): аудит S-3 — метка не создалась: текст пойдёт в
        // заголовок окна (SetWindowTextW по hwnd в post_progress и так
        // дублирует file+процент)
        if !label_hwnd.is_invalid() {
            *PROG_LABEL.lock_recover() = Some(label_hwnd.0 as isize);
        }

        let prog = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PROGRESS_CLASSW,
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE,
            16,
            56,
            440,
            22,
            hwnd,
            None,
            hinstance,
            None,
        )
        .unwrap_or_default();
        // Раунд 58 (44): аудит S-3 — полоса не создалась: продолжаем с
        // заголовком/меткой (PROG_BAR остаётся None, WM_APP игнорирует)
        if prog.is_invalid() {
            let _ = ShowWindow(hwnd, SW_SHOW);
            return (hwnd, HWND::default());
        }
        SendMessageW(prog, PBM_SETRANGE32, WPARAM(0), LPARAM(1000));
        // фирменная полоса: цвета по теме (цвета — в BBGGRR)
        let (bar, track) = if light {
            (0xD77800, 0xFFFFFF) // классический синий 0x0078D7, белый трек
        } else {
            (0xF8C838, 0x301B10) // циан 0x38C8F8, тёмный трек 0x101B30
        };
        SendMessageW(
            prog,
            0x0409_u32, /* PBM_SETBARCOLOR */
            WPARAM(0),
            LPARAM(bar),
        );
        // Раунд 58 (44): аудит S-4 — был послан 0x0408 (PBM_GETPOS),
        // цвет трека никогда не применялся; PBM_SETBKCOLOR = 0x0401
        SendMessageW(
            prog,
            0x0401_u32, /* PBM_SETBKCOLOR */
            WPARAM(0),
            LPARAM(track),
        );
        // запоминаем HWND полосы: WM_APP_PROGRESS из worker-потока
        // обновляет её через proc-обработчик
        *PROG_BAR.lock_recover() = Some(prog.0 as isize);
        let _ = ShowWindow(hwnd, SW_SHOW);
        (hwnd, prog)
    }
}

/// Погасить кнопку «Отмена» (повторные нажатия игнорируются).
fn disable_cancel_button() {
    let h = *PROG_CANCEL_BTN.lock_recover();
    if let Some(h) = h {
        unsafe {
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                windows::Win32::Foundation::HWND(h as *mut core::ffi::c_void),
                false,
            );
        }
    }
}

/// HWND полосы прогресса (isize — HWND не Send).
static PROG_BAR: std::sync::Mutex<Option<isize>> = std::sync::Mutex::new(None);
/// Кнопка «Отмена» окна прогресса (isize — HWND не Send).
static PROG_CANCEL_BTN: std::sync::Mutex<Option<isize>> = std::sync::Mutex::new(None);
/// Флаг отмены: ставится из окна прогресса, читается хуком прогресса воркера
/// (по образцу cliwin.rs: отмена прерывает работу, затем чистятся
/// только СОЗДАННЫЕ файлы — см. snapshot_dest/delete_untracked в main.rs).
static PROG_CANCEL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// ID кнопки «Отмена» в окне прогресса.
const PROG_BTN_CANCEL: usize = 101;
/// Раунд 56: тема окна прогресса (светлая/тёмная) — задаётся перед созданием.
static PROG_LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Цвет фона окна прогресса по текущей теме.
fn prog_bg_color() -> u32 {
    if PROG_LIGHT.load(std::sync::atomic::Ordering::SeqCst) {
        PAL_CLASSIC.bg
    } else {
        PAL_GLASS.bg
    }
}

/// Установку отменили из окна прогресса?
pub fn progress_cancelled() -> bool {
    PROG_CANCEL.load(std::sync::atomic::Ordering::SeqCst)
}

/// Раунд 58 (44): аудит L-4 — сброс флага отмены перед новой операцией:
/// старый флаг без сброса трактовал ошибку после прошлого «Отмена» как
/// отмену и удалял созданные файлы.
pub fn reset_progress_cancelled() {
    PROG_CANCEL.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// Обновить полосу прогресса (потокобезопасно через SendMessage).
#[allow(dead_code)]
pub fn set_progress(prog: HWND, done: u64, total: u64) {
    unsafe {
        let pos = if total > 0 {
            (done * 1000 / total) as usize
        } else {
            0
        };
        SendMessageW(prog, PBM_SETPOS, WPARAM(pos), LPARAM(0));
    }
}

/// Неопределённый (marquee) режим полосы прогресса: totebag не даёт процентов.
#[allow(dead_code)]
pub fn set_marquee(prog: HWND) {
    // PBM_SETMARQUEE = WM_USER + 10; wParam = вкл/выкл, lParam = период обновления, мс
    const PBM_SETMARQUEE: u32 = 0x040A;
    unsafe {
        SendMessageW(prog, PBM_SETMARQUEE, WPARAM(1), LPARAM(30));
    }
}

/// Насос сообщений до WM_APP_FINISHED.
pub fn pump_until_finished() {
    unsafe {
        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        loop {
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 <= 0 {
                break;
            }
            if msg.message == WM_APP_FINISHED {
                break;
            }
            let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

// (пост-обёртки post_finished/post_progress определены в шапке файла)
pub fn close_window(hwnd: HWND) {
    unsafe {
        *PROG_BAR.lock_recover() = None;
        *PROG_CANCEL_BTN.lock_recover() = None;
        // Раунд 58 (44): аудит S-1 — метка окна прогресса тоже сбрасывается,
        // иначе следующая установка может отправить текст в мёртвый HWND
        *PROG_LABEL.lock_recover() = None;
        let _ = DestroyWindow(hwnd);
    }
}

// ---------------------------------------------------------------------------
// Стилизованная карточка (тёмное стекло, как интерфейс AuraArc):
// диалог установки и финальное окно вместо серых MessageBox
// ---------------------------------------------------------------------------

pub const WM_APP_CARD: u32 = 0x0400 + 12;

// Палитра AuraArc (0xRRGGBB); для GDI переводится в COLORREF 0x00BBGGRR
const C_BG: u32 = 0x0A1120;
const C_PANEL: u32 = 0x101B30;
const C_FIELD: u32 = 0x0D1729;
const C_BORDER: u32 = 0x223452;
const C_TEXT: u32 = 0xECF3FF;
const C_DIM: u32 = 0xB9C6E0;
const C_FAINT: u32 = 0x8291B5;
const C_CYAN: u32 = 0x38C8F8;
const C_VIOLET: u32 = 0x8B7CFF;

/// Палитра карточки SFX-модуля (glass — тёмная, classic — светлая).
struct Palette {
    bg: u32,
    panel: u32,
    field: u32,
    border: u32,
    text: u32,
    dim: u32,
    faint: u32,
    accent: u32,
    accent_hover: u32,
    accent_pressed: u32,
    accent_text: u32,
    hover_panel: u32,
    hover_border: u32,
}

const PAL_GLASS: Palette = Palette {
    bg: C_BG,
    panel: C_PANEL,
    field: C_FIELD,
    border: C_BORDER,
    text: C_TEXT,
    dim: C_DIM,
    faint: C_FAINT,
    accent: C_CYAN,
    accent_hover: 0x52D2FF,
    accent_pressed: 0x2FB4E0,
    accent_text: C_BG,
    hover_panel: 0x16233E,
    hover_border: 0x2E4468,
};

const PAL_CLASSIC: Palette = Palette {
    bg: 0xF5F7FA,
    panel: 0xE8ECF3,
    field: 0xFFFFFF,
    border: 0xC5CDDA,
    text: 0x1A2233,
    dim: 0x3A465C,
    faint: 0x6B7893,
    accent: 0x0078D7,
    accent_hover: 0x2E92E8,
    accent_pressed: 0x0066B8,
    accent_text: 0xFFFFFF,
    hover_panel: 0xDDE3EC,
    hover_border: 0xA8B4C8,
};

fn col(c: u32) -> windows::Win32::Foundation::COLORREF {
    windows::Win32::Foundation::COLORREF(((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF))
}

struct CardButton {
    rect: windows::Win32::Foundation::RECT,
    label: String,
    primary: bool,
}

struct CardState {
    title: String,
    body: Vec<String>,        // абзацы (каждый переносится отдельно)
    path: Option<String>,     // показываемый путь назначения
    path_label: String,       // подпись над полем пути
    buttons: Vec<CardButton>, // последняя кнопка — «отмена/закрыть»
    hover: isize,
    pressed: isize,
    dpi: u32,
    pal: &'static Palette,
    // текстовая карточка (README/лицензия): многострочный read-only EDIT
    #[allow(dead_code)]
    edit: Option<String>,
    edit_hwnd: isize,
    // кнопка «Обзор…» рядом с каталогом установки
    browse: bool,
    browse_btn: Option<CardButton>,
    // фоновая картинка (BMP 32bpp из конфига)
    image: Vec<u8>,
}

thread_local! {
    static CARD_RESULT: std::cell::Cell<Option<(usize, Option<String>)>> =
        const { std::cell::Cell::new(None) };
    static EDIT_BRUSH: std::cell::RefCell<Option<windows::Win32::Graphics::Gdi::HBRUSH>> =
        const { std::cell::RefCell::new(None) };
    // кисть фона для WM_CTLCOLORSTATIC окна прогресса (кешируется один раз)
    static PROG_BG_BRUSH: std::cell::RefCell<Option<(bool, windows::Win32::Graphics::Gdi::HBRUSH)>> =
        const { std::cell::RefCell::new(None) };
    // Раунд 58 (44): аудит S-2 — кисть EDIT-поля окна ввода ключа/пароля
    // (кешируется, иначе GDI-утечка на каждый WM_CTLCOLOREDIT)
    static IC_EDIT_BRUSH: std::cell::RefCell<Option<windows::Win32::Graphics::Gdi::HBRUSH>> =
        const { std::cell::RefCell::new(None) };
    // шрифт EDIT-поля карточки: создаётся в card_dialog, удаляется там же
    static CARD_EDIT_FONT: std::cell::Cell<Option<windows::Win32::Graphics::Gdi::HFONT>> =
        const { std::cell::Cell::new(None) };
}

fn scale(dpi: u32, v: i32) -> i32 {
    (v as u32 * dpi / 96) as i32
}

unsafe fn font(dpi: u32, px: i32, bold: bool) -> windows::Win32::Graphics::Gdi::HFONT {
    use windows::Win32::Graphics::Gdi::{CreateFontW, FW_BOLD, FW_NORMAL};
    CreateFontW(
        -scale(dpi, px),
        0,
        0,
        0,
        if bold {
            FW_BOLD.0 as i32
        } else {
            FW_NORMAL.0 as i32
        },
        0,
        0,
        0,
        windows::Win32::Graphics::Gdi::DEFAULT_CHARSET.0 as u32,
        0,
        0,
        windows::Win32::Graphics::Gdi::CLEARTYPE_QUALITY.0 as u32,
        0,
        windows::core::w!("Segoe UI"),
    )
}

unsafe fn draw_round_rect(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    r: &windows::Win32::Foundation::RECT,
    radius: i32,
    fill: u32,
    border: Option<u32>,
) {
    use windows::Win32::Graphics::Gdi::*;
    let brush = CreateSolidBrush(col(fill));
    let old: HGDIOBJ = SelectObject(hdc, HGDIOBJ(brush.0));
    let pen = border
        .map(|b| CreatePen(PS_SOLID, 1, col(b)))
        .unwrap_or_default();
    let old_pen: HGDIOBJ = SelectObject(hdc, HGDIOBJ(pen.0));
    let _ = RoundRect(hdc, r.left, r.top, r.right, r.bottom, radius, radius);
    SelectObject(hdc, old);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(HGDIOBJ(brush.0));
    if !pen.is_invalid() {
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

unsafe fn draw_logo(hdc: windows::Win32::Graphics::Gdi::HDC, x: i32, y: i32, d: i32) {
    use windows::Win32::Graphics::Gdi::*;
    // как логотип AuraArc: циановый круг + фиолетовый со сдвигом вправо-вверх
    let r = d / 2;
    let cyan = CreateSolidBrush(col(C_CYAN));
    let violet = CreateSolidBrush(col(C_VIOLET));
    let old: HGDIOBJ = SelectObject(hdc, HGDIOBJ(cyan.0));
    let old_pen: HGDIOBJ = SelectObject(hdc, GetStockObject(NULL_PEN));
    let _ = Ellipse(hdc, x, y, x + d, y + d);
    SelectObject(hdc, HGDIOBJ(violet.0));
    let _ = Ellipse(
        hdc,
        x + r / 2,
        y - r / 3,
        x + r / 2 + d * 3 / 4,
        y - r / 3 + d * 3 / 4,
    );
    SelectObject(hdc, old);
    SelectObject(hdc, old_pen);
    let _ = DeleteObject(HGDIOBJ(cyan.0));
    let _ = DeleteObject(HGDIOBJ(violet.0));
}

unsafe fn draw_text_at(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    text: &str,
    r: &windows::Win32::Foundation::RECT,
    color: u32,
) {
    use windows::Win32::Graphics::Gdi::*;
    SetTextColor(hdc, col(color));
    SetBkMode(hdc, TRANSPARENT);
    let mut rr = *r;
    DrawTextW(
        hdc,
        &mut wide(text),
        &mut rr,
        DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
    );
}

/// Ширина строки в текущем шрифте (пиксели).
unsafe fn text_width(hdc: windows::Win32::Graphics::Gdi::HDC, s: &str) -> i32 {
    use windows::Win32::Graphics::Gdi::*;
    let w = wide(s);
    let mut size = windows::Win32::Foundation::SIZE::default();
    let _ = GetTextExtentPoint32W(hdc, &w, &mut size);
    size.cx
}

/// Однострочный текст, выровненный по вертикали (в поле пути).
unsafe fn draw_text_at_centered(
    hdc: &windows::Win32::Graphics::Gdi::HDC,
    text: &str,
    r: &mut windows::Win32::Foundation::RECT,
    color: u32,
) {
    use windows::Win32::Graphics::Gdi::*;
    SetTextColor(*hdc, col(color));
    SetBkMode(*hdc, TRANSPARENT);
    DrawTextW(
        *hdc,
        &mut wide(text),
        r,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
}

/// Фоновая картинка (BMP 32bpp) на весь клиент + полупрозрачная вуаль
/// цвета фона, чтобы текст читался. При любой ошибке — однотонный фон.
unsafe fn draw_image_bg(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    rc: &windows::Win32::Foundation::RECT,
    bmp: &[u8],
    pal: &'static Palette,
) {
    use windows::Win32::Graphics::Gdi::*;
    let use_image = bmp.len() >= 54 && &bmp[0..2] == b"BM" && {
        let bpp = u16::from_le_bytes([bmp[28], bmp[29]]);
        bpp == 32
    };
    if use_image {
        let off = u32::from_le_bytes([bmp[10], bmp[11], bmp[12], bmp[13]]) as usize;
        let width = i32::from_le_bytes([bmp[18], bmp[19], bmp[20], bmp[21]]);
        let height_raw = i32::from_le_bytes([bmp[22], bmp[23], bmp[24], bmp[25]]);
        if width > 0
            && width <= 16384
            && height_raw.unsigned_abs() <= 16384
            && height_raw != 0
            // StretchDIBits прочитает w*h*4 байт пикселей от off: буфер
            // обязан их вмещать, иначе чтение за границей (кривой/подменённый
            // BMP → краш установщика)
            && (off as u64) + (width as u64) * (height_raw.unsigned_abs() as u64) * 4
                <= bmp.len() as u64
            && off < bmp.len()
        {
            let h = height_raw.unsigned_abs();
            let mut info = BITMAPINFO::default();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: if height_raw < 0 {
                    -(h as i32)
                } else {
                    h as i32
                },
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let src_w = width;
            let src_h = h as i32;
            // вся отрисовка фона — в буферный DC, затем один BitBlt:
            // так StretchDIBits/AlphaBlend не трогают состояние целевого DC
            let w = rc.right - rc.left;
            let hgt = rc.bottom - rc.top;
            let buf = CreateCompatibleBitmap(hdc, w, hgt);
            let bdc = CreateCompatibleDC(hdc);
            let old_buf = SelectObject(bdc, HGDIOBJ(buf.0));
            // кисть удаляем сразу: CreateSolidBrush на каждую перерисовку —
            // утечка GDI-хэндлов (лимит ~10000 на процесс)
            let bg_brush = CreateSolidBrush(col(pal.bg));
            FillRect(bdc, rc, bg_brush);
            let _ = DeleteObject(HGDIOBJ(bg_brush.0));
            // вписываем картинку в окно целиком (contain): без обрезки,
            // поля — цветом фона; HALFTONE даёт плавное масштабирование
            let k = (w as f64 / src_w as f64).min(hgt as f64 / src_h as f64);
            let drawn_w = (src_w as f64 * k).max(1.0) as i32;
            let drawn_h = (src_h as f64 * k).max(1.0) as i32;
            let dx = (w - drawn_w) / 2;
            let dy = (hgt - drawn_h) / 2;
            let _ = windows::Win32::Graphics::Gdi::SetStretchBltMode(
                bdc,
                windows::Win32::Graphics::Gdi::HALFTONE,
            );
            let _ = windows::Win32::Graphics::Gdi::SetBrushOrgEx(bdc, 0, 0, None);
            StretchDIBits(
                bdc,
                dx,
                dy,
                drawn_w,
                drawn_h,
                0,
                0,
                src_w,
                src_h,
                Some(bmp[off..].as_ptr() as *const core::ffi::c_void),
                &info,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            // раунд 56: картинку НЕ тонируем — рисуется как есть; поля
            // вокруг (contain) остаются цветом фона
            // переносим буфер на экран целиком
            let _ = BitBlt(hdc, 0, 0, w, hgt, bdc, 0, 0, SRCCOPY);
            SelectObject(bdc, old_buf);
            let _ = DeleteObject(HGDIOBJ(buf.0));
            let _ = DeleteDC(bdc);
            return;
        }
    }
    // кисть одноразовая — удаляем (иначе утечка GDI)
    let bg_brush = CreateSolidBrush(col(pal.bg));
    FillRect(hdc, rc, bg_brush);
    let _ = DeleteObject(HGDIOBJ(bg_brush.0));
}

/// Сокращение длинного пути по середине: C:\Users\...\target
/// (конец пути важнее начала — окно узкое). Понимает и /, и \.
unsafe fn elide_path(hdc: windows::Win32::Graphics::Gdi::HDC, path: &str, max_w: i32) -> String {
    if text_width(hdc, path) <= max_w {
        return path.to_string();
    }
    let sep_ch: char = if path.contains('\\') { '\\' } else { '/' };
    let parts: Vec<&str> = path.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
    if parts.len() < 3 {
        // нет середины — просто обрезаем конец
        let mut s = path.to_string();
        while !s.is_empty() && text_width(hdc, &format!("{s}...")) > max_w {
            s.pop();
        }
        return format!("{s}...");
    }
    let sep = match sep_ch {
        '\\' => "\\...\\",
        _ => "/.../",
    };
    let sepc = sep_ch;
    // берём как можно больше хвостовых сегментов
    for tail in 1..parts.len() - 1 {
        let cand = format!(
            "{}{}{}",
            parts[0],
            sep,
            parts[parts.len() - tail..].join(&sepc.to_string())
        );
        if text_width(hdc, &cand) <= max_w {
            return cand;
        }
    }
    // даже первый сегмент + хвост не влезают — резаем последний сегмент
    let head = parts[0];
    let mut tail = parts[parts.len() - 1].to_string();
    while !tail.is_empty() && text_width(hdc, &format!("{}{}{}...", head, sep, tail)) > max_w {
        tail.pop();
    }
    format!("{}{}{}...", head, sep, tail)
}

/// Оценка высоты тела текстовой карточки (для auto-height); пока не используется.
#[allow(dead_code)]
unsafe fn measure_body_height(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    dpi: u32,
    body: &[String],
    width: i32,
) -> i32 {
    use windows::Win32::Graphics::Gdi::*;
    let f = font(dpi, 13, false);
    let old: HGDIOBJ = SelectObject(hdc, HGDIOBJ(f.0));
    let mut total = 0;
    for para in body {
        let mut rect = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: 0,
        };
        DrawTextW(
            hdc,
            &mut wide(para),
            &mut rect,
            DT_LEFT | DT_WORDBREAK | DT_CALCRECT | DT_NOPREFIX,
        );
        total += rect.bottom + scale(dpi, 8);
    }
    SelectObject(hdc, old);
    let _ = DeleteObject(HGDIOBJ(f.0));
    total
}

unsafe extern "system" fn card_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // любые сообщения до установки состояния — строго по умолчанию
    if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        match msg {
            // безрамное окно: тянуть за верхнюю полосу (~46px, по DPI)
            WM_NCHITTEST => {
                if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                let mut pt = POINT {
                    x: (lparam.0 & 0xFFFF) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
                // DPI берём из состояния (не константа 96: при 150–200%
                // зона перетаскивания была вдвое меньше заголовка)
                let dpi = (*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const CardState)).dpi;
                if pt.y < scale(dpi, 46) {
                    return LRESULT(HTCAPTION as isize);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            // крестик/Alt+F4: без этого цикл card_dialog навсегда висел
            // в GetMessageW уже после уничтожения окна
            WM_CLOSE => {
                if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                CARD_RESULT.with(|r| r.set(None));
                let _ = PostMessageW(hwnd, WM_APP_CARD, WPARAM(0), LPARAM(0));
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                    return LRESULT(0);
                }

                let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut CardState;
                let mut rc = windows::Win32::Foundation::RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);

                // 1) параметры раскладки читаем через сырые чтения (без
                // создания ссылок): далее единственный &mut на всё окно
                let (dpi, _n_buttons, browse_flag, has_image) = {
                    let s = &*state_ptr;
                    (s.dpi, s.buttons.len(), s.browse, !s.image.is_empty())
                };
                let pad = scale(dpi, 22);
                let bh = scale(dpi, 36);
                let bw = scale(dpi, 118);
                let gap = scale(dpi, 10);
                let browse_w = if browse_flag { scale(dpi, 96) } else { 0 };

                // 2) раскладка кнопок — по текущим размерам окна (устойчива
                // к изменению размера); единственный точка записи
                {
                    let state = &mut *state_ptr;
                    let mut bx = rc.right - pad;
                    for b in state.buttons.iter_mut() {
                        b.rect = windows::Win32::Foundation::RECT {
                            left: bx - bw,
                            top: rc.bottom - pad - bh,
                            right: bx,
                            bottom: rc.bottom - pad,
                        };
                        bx -= bw + gap;
                    }
                }

                // 3) отрисовка — единственная живая ссылка на состояние
                let state = &mut *state_ptr;
                let mut y = pad;

                // фон: картинка из конфига или однотонный цвет
                if has_image {
                    draw_image_bg(hdc, &rc, &state.image, state.pal);
                } else {
                    // кисть создаётся на один FillRect — иначе утечка GDI
                    let brush = CreateSolidBrush(col(state.pal.bg));
                    FillRect(hdc, &rc, brush);
                    let _ = DeleteObject(HGDIOBJ(brush.0));
                }

                // логотип + заголовок
                let logo_d = scale(state.dpi, 22);
                draw_logo(hdc, pad, y + scale(state.dpi, 2), logo_d);
                let f_title = font(state.dpi, 16, true);
                let old_font = SelectObject(hdc, HGDIOBJ(f_title.0));
                draw_text_at(
                    hdc,
                    &state.title,
                    &windows::Win32::Foundation::RECT {
                        left: pad + logo_d + scale(state.dpi, 10),
                        top: y,
                        right: rc.right - pad,
                        bottom: y + scale(state.dpi, 26),
                    },
                    state.pal.text,
                );
                SelectObject(hdc, old_font);
                let _ = DeleteObject(HGDIOBJ(f_title.0));
                y += scale(dpi, 26) + scale(dpi, 8);

                // раскладка кнопок уже сделана выше (п. 2)
                let state = state;
                // текст-подсказка (абзацы с переносом; высота через DT_CALCRECT)
                let body_w = rc.right - pad * 2;
                let f_body = font(state.dpi, 13, false);
                let old_font = SelectObject(hdc, HGDIOBJ(f_body.0));
                for para in &state.body {
                    let mut mrect = windows::Win32::Foundation::RECT {
                        left: pad,
                        top: y,
                        right: pad + body_w,
                        bottom: 0,
                    };
                    DrawTextW(
                        hdc,
                        &mut wide(para),
                        &mut mrect,
                        DT_LEFT | DT_WORDBREAK | DT_CALCRECT | DT_NOPREFIX,
                    );
                    let mut drect = mrect;
                    drect.bottom = mrect.bottom;
                    DrawTextW(
                        hdc,
                        &mut wide(para),
                        &mut drect,
                        DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
                    );
                    y = mrect.bottom + scale(state.dpi, 6);
                }
                SelectObject(hdc, old_font);
                let _ = DeleteObject(HGDIOBJ(f_body.0));
                y += scale(state.dpi, 4);

                // нижний блок: каталог установки + кнопки
                // кнопки прижаты к низу; поле и его подпись — над кнопками
                let buttons_top = rc.bottom - pad - bh; // bh уже посчитано выше
                                                        // подпись каталога — над полем (отдельной строкой)
                if let Some(path) = &state.path {
                    let fh = scale(dpi, 34);
                    let label_h = scale(dpi, 16);
                    let field_bottom = buttons_top - scale(dpi, 12);
                    let field_top = field_bottom - fh;
                    let label_top = field_top - label_h;
                    // подпись над полем
                    let f_small = font(dpi, 11, false);
                    let old_font = SelectObject(hdc, HGDIOBJ(f_small.0));
                    draw_text_at(
                        hdc,
                        &state.path_label,
                        &windows::Win32::Foundation::RECT {
                            left: pad,
                            top: label_top,
                            right: rc.right - pad,
                            bottom: label_top + label_h,
                        },
                        state.pal.faint,
                    );
                    // browse_w уже посчитано выше (п. 1)
                    let field = windows::Win32::Foundation::RECT {
                        left: pad,
                        top: field_top,
                        right: rc.right
                            - pad
                            - (if browse_w > 0 {
                                browse_w + scale(state.dpi, 10)
                            } else {
                                0
                            }),
                        bottom: field_bottom,
                    };
                    draw_round_rect(
                        hdc,
                        &field,
                        scale(state.dpi, 8),
                        state.pal.field,
                        Some(state.pal.border),
                    );
                    let value_r = windows::Win32::Foundation::RECT {
                        left: field.left + scale(state.dpi, 10),
                        top: field.top,
                        right: field.right - scale(state.dpi, 10),
                        bottom: field.bottom,
                    };
                    // длинный путь сокращаем по середине, чтобы влезал целиком
                    let avail = value_r.right - value_r.left;
                    let shown = elide_path(hdc, path, avail);
                    let mut vr = value_r;
                    draw_text_at_centered(&hdc, &shown, &mut vr, state.pal.dim);
                    // кнопка «Обзор…» (глобальный указатель на каталог)
                    if state.browse {
                        let brect = windows::Win32::Foundation::RECT {
                            left: rc.right - pad - browse_w,
                            top: field_top,
                            right: rc.right - pad,
                            bottom: field_bottom,
                        };
                        // state — уже &mut (см. п. 3): новых ссылок не создаём
                        state.browse_btn = Some(CardButton {
                            rect: brect,
                            label: "Обзор…".into(),
                            primary: false,
                        });
                        let hov = state.hover == -2;
                        let prs = state.pressed == -2;
                        let (fill, tcol, bord) = if prs {
                            (state.pal.accent_pressed, state.pal.accent_text, None)
                        } else if hov {
                            (state.pal.accent_hover, state.pal.accent_text, None)
                        } else {
                            (state.pal.panel, state.pal.dim, Some(state.pal.border))
                        };
                        draw_round_rect(hdc, &brect, scale(state.dpi, 8), fill, bord);
                        let f_b = font(state.dpi, 12, false);
                        let of = SelectObject(hdc, HGDIOBJ(f_b.0));
                        let mut rr = brect;
                        SetTextColor(hdc, col(tcol));
                        SetBkMode(hdc, TRANSPARENT);
                        DrawTextW(
                            hdc,
                            &mut wide("Обзор…"),
                            &mut rr,
                            DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
                        );
                        SelectObject(hdc, of);
                        let _ = DeleteObject(HGDIOBJ(f_b.0));
                    }
                    SelectObject(hdc, old_font);
                    let _ = DeleteObject(HGDIOBJ(f_small.0));
                    // EDIT-текст (README/лицензия) растягиваем между body и подписью
                    if state.edit_hwnd != 0 {
                        let e_top = y + scale(state.dpi, 8);
                        let e_bottom =
                            (label_top - scale(state.dpi, 8)).max(e_top + scale(state.dpi, 40));
                        let _ = SetWindowPos(
                            windows::Win32::Foundation::HWND(
                                state.edit_hwnd as *mut core::ffi::c_void,
                            ),
                            None,
                            pad,
                            e_top,
                            rc.right - pad * 2,
                            e_bottom - e_top,
                            SET_WINDOW_POS_FLAGS(SWP_NOZORDER.0),
                        );
                    }
                } else if state.edit_hwnd != 0 {
                    // без каталога: EDIT от body до кнопок
                    let e_top = y + scale(state.dpi, 8);
                    let e_bottom =
                        (buttons_top - scale(state.dpi, 14)).max(e_top + scale(state.dpi, 40));
                    let _ = SetWindowPos(
                        windows::Win32::Foundation::HWND(state.edit_hwnd as *mut core::ffi::c_void),
                        None,
                        pad,
                        e_top,
                        rc.right - pad * 2,
                        e_bottom - e_top,
                        SET_WINDOW_POS_FLAGS(SWP_NOZORDER.0),
                    );
                }

                // кнопки
                for (i, b) in state.buttons.iter().enumerate() {
                    let hover = state.hover == i as isize;
                    let pressed = state.pressed == i as isize;
                    let (fill, text_col, border) = if b.primary {
                        (
                            if pressed {
                                state.pal.accent_pressed
                            } else if hover {
                                state.pal.accent_hover
                            } else {
                                state.pal.accent
                            },
                            state.pal.accent_text,
                            None,
                        )
                    } else {
                        (
                            if hover {
                                state.pal.hover_panel
                            } else {
                                state.pal.panel
                            },
                            state.pal.dim,
                            Some(if hover {
                                state.pal.hover_border
                            } else {
                                state.pal.border
                            }),
                        )
                    };
                    draw_round_rect(hdc, &b.rect, scale(state.dpi, 9), fill, border);
                    let f_btn = font(state.dpi, 13, b.primary);
                    let old_font = SelectObject(hdc, HGDIOBJ(f_btn.0));
                    let rr = b.rect;
                    SetTextColor(hdc, col(text_col));
                    SetBkMode(hdc, TRANSPARENT);
                    DrawTextW(
                        hdc,
                        &mut wide(&b.label),
                        &mut { rr },
                        DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
                    );
                    SelectObject(hdc, old_font);
                    let _ = DeleteObject(HGDIOBJ(f_btn.0));
                }
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                    return LRESULT(0);
                }

                let state = &mut *(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut CardState);
                let pt = POINT {
                    x: (lparam.0 & 0xFFFF) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                let mut idx = -1isize;
                for (i, b) in state.buttons.iter().enumerate() {
                    let inside = pt.x >= b.rect.left
                        && pt.x < b.rect.right
                        && pt.y >= b.rect.top
                        && pt.y < b.rect.bottom;
                    if inside {
                        idx = i as isize;
                    }
                }
                if idx == -1 {
                    if let Some(bb) = &state.browse_btn {
                        if pt.x >= bb.rect.left
                            && pt.x < bb.rect.right
                            && pt.y >= bb.rect.top
                            && pt.y < bb.rect.bottom
                        {
                            idx = -2;
                        }
                    }
                }
                if idx != state.hover {
                    state.hover = idx;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                // SFX-04: курсор «рука» над кнопками и «Обзор…»
                if idx != -1 {
                    let _ = SetCursor(LoadCursorW(None, IDC_HAND).unwrap_or_default());
                } else {
                    let _ = SetCursor(LoadCursorW(None, IDC_ARROW).unwrap_or_default());
                }
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = TrackMouseEvent(&mut tme);
                LRESULT(0)
            }
            0x02A3 => {
                // WM_MOUSELEAVE
                if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                    return LRESULT(0);
                }

                let state = &mut *(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut CardState);
                if state.hover != -1 {
                    state.hover = -1;
                    let _ = InvalidateRect(hwnd, None, false);
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                    return LRESULT(0);
                }

                let state = &mut *(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut CardState);
                let pt = POINT {
                    x: (lparam.0 & 0xFFFF) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                // считаем кнопку из самой точки — не зависим от того,
                // пришёл ли до этого WM_MOUSEMOVE (hover)
                let mut idx = -1isize;
                for (i, b) in state.buttons.iter().enumerate() {
                    if pt.x >= b.rect.left
                        && pt.x < b.rect.right
                        && pt.y >= b.rect.top
                        && pt.y < b.rect.bottom
                    {
                        idx = i as isize;
                    }
                }
                if idx == -1 {
                    if let Some(bb) = &state.browse_btn {
                        if pt.x >= bb.rect.left
                            && pt.x < bb.rect.right
                            && pt.y >= bb.rect.top
                            && pt.y < bb.rect.bottom
                        {
                            idx = -2; // «Обзор…»
                        }
                    }
                }
                state.pressed = idx;
                state.hover = idx;
                let _ = SetCapture(hwnd);
                let _ = InvalidateRect(hwnd, None, false);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                    return LRESULT(0);
                }

                let state = &mut *(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut CardState);
                let _ = ReleaseCapture();
                let pressed = state.pressed;
                state.pressed = -1;
                let pt = POINT {
                    x: (lparam.0 & 0xFFFF) as i16 as i32,
                    y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
                };
                // «Обзор…» — выбор каталога, без завершения карточки
                if pressed == -2 {
                    state.hover = -2;
                    let mut hit = false;
                    if let Some(bb) = &state.browse_btn {
                        hit = pt.x >= bb.rect.left
                            && pt.x < bb.rect.right
                            && pt.y >= bb.rect.top
                            && pt.y < bb.rect.bottom;
                    }
                    if hit {
                        if let Some(dir) = pick_folder("Выберите каталог установки")
                        {
                            state.path = Some(dir.to_string_lossy().to_string());
                            state.browse_btn = None; // перерисуется в WM_PAINT
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    return LRESULT(0);
                }
                let mut idx = -1isize;
                for (i, b) in state.buttons.iter().enumerate() {
                    if pt.x >= b.rect.left
                        && pt.x < b.rect.right
                        && pt.y >= b.rect.top
                        && pt.y < b.rect.bottom
                    {
                        idx = i as isize;
                    }
                }
                if pressed >= 0 && idx == pressed {
                    CARD_RESULT.with(|r| r.set(Some((idx as usize, state.path.clone()))));
                    let _ = PostMessageW(hwnd, WM_APP_CARD, WPARAM(0), LPARAM(0));
                }
                let _ = InvalidateRect(hwnd, None, false);
                LRESULT(0)
            }
            WM_CTLCOLOREDIT => {
                // цвет read-only EDIT (README/лицензия) под палитру карточки
                if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                    return DefWindowProcW(hwnd, msg, wparam, lparam);
                }
                let state = &*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const CardState);
                use windows::Win32::Graphics::Gdi::HDC;
                let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
                SetTextColor(hdc, col(state.pal.text));
                SetBkColor(hdc, col(state.pal.field));
                EDIT_BRUSH.with(|b| {
                    let mut slot = b.borrow_mut();
                    if slot.is_none() {
                        *slot = Some(CreateSolidBrush(col(state.pal.field)));
                    }
                    LRESULT(slot.unwrap().0 as isize)
                })
            }
            WM_KEYDOWN => {
                if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                    return LRESULT(0);
                }

                let state = &*(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const CardState);
                let vk = wparam.0 as u32;
                if vk == VK_RETURN.0 as u32 {
                    // Enter — основная (первая) кнопка
                    CARD_RESULT.with(|r| r.set(Some((0, state.path.clone()))));
                    let _ = PostMessageW(hwnd, WM_APP_CARD, WPARAM(0), LPARAM(0));
                } else if vk == VK_ESCAPE.0 as u32 {
                    // Esc — последняя кнопка (Отмена/Закрыть)
                    CARD_RESULT.with(|r| {
                        r.set(Some((
                            state.buttons.len().saturating_sub(1),
                            state.path.clone(),
                        )))
                    });
                    let _ = PostMessageW(hwnd, WM_APP_CARD, WPARAM(0), LPARAM(0));
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// Модальная стилизованная карточка. Первая кнопка — основная (Enter),
/// последняя — отмена/закрытие (Esc). Возвращает индекс нажатой кнопки
/// (None — окно закрыто через заголовок).
/// edit — многострочный read-only текст (README/лицензия); browse — кнопка
/// «Обзор…» рядом с путём назначения; path_label — подпись поля пути;
/// image — фоновая картинка (BMP).
fn card_dialog(
    title: &str,
    body: &[String],
    path: Option<&str>,
    path_label: &str,
    buttons: &[(&str, bool)],
    light: bool,
    edit: Option<&str>,
    browse: bool,
    image: &[u8],
) -> Option<(usize, Option<String>)> {
    use windows::Win32::UI::HiDpi::GetDpiForSystem;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};
    unsafe {
        let hinstance: windows::Win32::Foundation::HINSTANCE = GetModuleHandleW(PCWSTR::null())
            .map(|h| h.into())
            .unwrap_or_default();
        let dpi = GetDpiForSystem();
        let pal: &'static Palette = if light { &PAL_CLASSIC } else { &PAL_GLASS };

        // просторная карточка: высота зависит от содержимого (SFX-04):
        // без лицензии/README и без поля пути — компактная карточка
        let pad = scale(dpi, 22);
        let w = scale(dpi, 690);
        let base_h = if edit.is_none() && path.is_none() && image.is_empty() {
            360
        } else if edit.is_none() && image.is_empty() {
            420
        } else {
            480
        };
        let client_h = scale(dpi, base_h);
        // оконная высота = клиентская + рамка/заголовок
        let mut frame = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: client_h,
        };
        let style = WS_OVERLAPPEDWINDOW
            & !WS_MAXIMIZEBOX
            & !WS_MINIMIZEBOX
            & !WS_THICKFRAME
            // без системного заголовка: он дублировал внутреннюю шапку
            // (аудит 15 — «двойной заголовок карточек»); тянуть за верх
            // по-прежнему можно — WM_NCHITTEST возвращает HTCAPTION
            & !windows::Win32::UI::WindowsAndMessaging::WS_CAPTION;
        let _ = AdjustWindowRectEx(&mut frame, style, false, WINDOW_EX_STYLE(0));
        let h = frame.bottom - frame.top;

        let class_name: Vec<u16> = "AuraArcSfxCard\0".encode_utf16().collect();
        // регистрируем класс ОДИН раз: повторный RegisterClassW вернёт 0
        // (ERROR_CLASS_ALREADY_EXISTS) и чистил мусорный лог-файл
        static REGISTER: std::sync::Once = std::sync::Once::new();
        static CLASS_OK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        REGISTER.call_once(|| {
            let wc = WNDCLASSW {
                style: WNDCLASS_STYLES(0),
                lpfnWndProc: Some(card_wnd_proc),
                hInstance: hinstance,
                // класс регистрируется один раз, темы бывают разные —
                // фон карточки рисуется в WM_PAINT/WM_ERASEBKGND
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
                ..Default::default()
            };
            let atom = RegisterClassW(&wc);
            let ok = atom != 0;
            if !ok {
                let _ = std::fs::write(
                    std::env::temp_dir().join("AuraArcCardErr.txt"),
                    format!(
                        "RegisterClassW failed: {:?}",
                        windows::Win32::Foundation::GetLastError()
                    ),
                );
            }
            CLASS_OK.store(ok, std::sync::atomic::Ordering::SeqCst);
        });
        if !CLASS_OK.load(std::sync::atomic::Ordering::SeqCst) {
            // класс не зарегистрирован — карточка невозможна
            return None;
        }

        // экран и центрирование (чуть выше середины)
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let x = (screen_w - w) / 2;
        let y = ((screen_h - h) / 2) * 3 / 5;

        let state = Box::new(CardState {
            title: title.to_string(),
            body: body.to_vec(),
            path: path.map(|p| p.to_string()),
            path_label: path_label.to_string(),
            buttons: buttons
                .iter()
                .map(|(label, primary)| CardButton {
                    rect: windows::Win32::Foundation::RECT::default(),
                    label: label.to_string(),
                    primary: *primary,
                })
                .collect(),
            hover: -1,
            pressed: -1,
            dpi,
            pal,
            edit: edit.map(|t| t.to_string()),
            edit_hwnd: 0,
            browse,
            browse_btn: None,
            image: image.to_vec(),
        });
        let ptr = Box::into_raw(state);

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR::from_raw(class_name.as_ptr()),
            PCWSTR::from_raw(wide(title).as_ptr()),
            style,
            // рассчитанные координаты центрирования (раньше — USEDEFAULT
            // при вычисленных x/y в никуда)
            x,
            y,
            w,
            h,
            None,
            None,
            hinstance,
            None,
        )
        .unwrap_or_else(|e| {
            let le = windows::Win32::Foundation::GetLastError();
            let _ = std::fs::write(
                std::env::temp_dir().join("AuraArcCardErr.txt"),
                format!("{e}; LE={:?}; w={w} h={h} dpi={dpi}", le),
            );
            panic!("card window: {e}; LE={:?}; w={w} h={h} dpi={dpi}", le);
        });
        // раунд 57: иконка окон установщика (WM_SETICON из конфига)
        apply_window_icon(hwnd);

        // состояние сразу: любые сообщения до SetWindowLongPtrW не должны видеть null
        // SFX-04: Per-Monitor DPI — окно создаётся по системному DPI, затем
        // пересчитывается под фактический DPI монитора (раскладка в
        // WM_PAINT берёт state.dpi и размеры окна, так что достаточно
        // поправить dpi и размер окна)
        let wdpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd);
        if wdpi != 0 && wdpi != dpi {
            let state = &mut *(ptr);
            state.dpi = wdpi;
            let w2 = scale(wdpi, 690);
            let ch2 = scale(wdpi, base_h);
            let mut frame2 = windows::Win32::Foundation::RECT {
                left: 0,
                top: 0,
                right: w2,
                bottom: ch2,
            };
            let _ = AdjustWindowRectEx(&mut frame2, style, false, WINDOW_EX_STYLE(0));
            let h2 = frame2.bottom - frame2.top;
            let x2 = (GetSystemMetrics(SM_CXSCREEN) - w2) / 2;
            let y2 = ((GetSystemMetrics(SM_CYSCREEN) - h2) / 2) * 3 / 5;
            let _ = SetWindowPos(hwnd, None, x2, y2, w2, h2, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);

        // многострочный read-only текст (README/лицензия)
        if let Some(text) = edit {
            let edit_style = WINDOW_STYLE(
                WS_CHILD.0
                    | WS_VISIBLE.0
                    | WS_VSCROLL.0
                    | ES_MULTILINE as u32
                    | ES_READONLY as u32
                    | ES_AUTOVSCROLL as u32,
            );
            if let Ok(he) = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR::from_raw(wide("EDIT\0").as_ptr()),
                PCWSTR::from_raw(wide(text).as_ptr()),
                edit_style,
                pad,
                pad,
                w - pad * 2,
                scale(dpi, 200),
                hwnd,
                None,
                hinstance,
                None,
            ) {
                // шрифт карточки (удаляем после DestroyWindow — иначе
                // утечка HFONT на каждый показ карточки)
                let f = font(dpi, 13, false);
                let _ = SendMessageW(
                    he,
                    0x0030, /* WM_SETFONT */
                    WPARAM(f.0 as usize),
                    LPARAM(0),
                );
                CARD_EDIT_FONT.with(|c| c.set(Some(f)));
                let st = &mut *(GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut CardState);
                st.edit_hwnd = he.0 as isize;
            }
        }

        // скруглённые углы и тёмный заголовок (Win10/11)
        let pref: u32 = 2; // DWMWCP_ROUND
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const u32 as *const core::ffi::c_void,
            4,
        );
        let dark: u32 = !light as u32;
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const u32 as *const core::ffi::c_void,
            4,
        );

        // раскладка кнопок: правый нижний угол
        let st = &mut *ptr;
        let bh = scale(dpi, 36);
        let bw = scale(dpi, 118);
        let gap = scale(dpi, 10);
        let mut client = windows::Win32::Foundation::RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        let mut bx = client.right - pad;
        for b in st.buttons.iter_mut() {
            b.rect = windows::Win32::Foundation::RECT {
                left: bx - bw,
                top: client.bottom - pad - bh,
                right: bx,
                bottom: client.bottom - pad,
            };
            bx -= bw + gap;
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);

        // модальный цикл до клика
        let mut msg = MSG::default();
        let mut result = None;
        loop {
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 <= 0 {
                break;
            }
            if msg.message == WM_APP_CARD {
                result = CARD_RESULT.with(|c| c.take());
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = DestroyWindow(hwnd);
        // состояние карточки (и буфер картинки в нём) — освобождаем:
        // Box::into_raw без обратного drop утекал при каждом показе
        drop(Box::from_raw(ptr));
        // и шрифт EDIT-поля
        CARD_EDIT_FONT.with(|c| {
            if let Some(f) = c.take() {
                let _ = windows::Win32::Graphics::Gdi::DeleteObject(
                    windows::Win32::Graphics::Gdi::HGDIOBJ(f.0),
                );
            }
        });
        result
    }
}

/// Стилизованный вопрос перед установкой (замена MessageBox «Да/Нет»):
/// логотип, подсказка, каталог установки, кнопки «Установить»/«Отмена».
/// Возвращает выбранный каталог установки (после «Обзор…» он может
/// отличаться от исходного) — None, если пользователь отказался.
pub fn ask_install(
    title: &str,
    prompt: &str,
    install_path: &str,
    light: bool,
    image: &[u8],
) -> Option<String> {
    let body = vec![prompt.to_string()];
    match card_dialog(
        title,
        &body,
        Some(install_path),
        "Каталог установки:",
        &[("Установить", true), ("Отмена", false)],
        light,
        None,
        true,
        image,
    ) {
        Some((0, path)) => Some(path.unwrap_or_else(|| install_path.to_string())),
        _ => None,
    }
}

/// Стилизованный запрос каталога для Lite SFX.
/// Использует ту же карточку, что установщик, но с терминологией распаковки.
pub fn ask_extract(
    title: &str,
    prompt: &str,
    destination: &str,
    light: bool,
    image: &[u8],
) -> Option<String> {
    let body = vec![prompt.to_string()];
    match card_dialog(
        title,
        &body,
        Some(destination),
        "Распаковать в:",
        &[("Распаковать", true), ("Отмена", false)],
        light,
        None,
        true,
        image,
    ) {
        Some((0, path)) => Some(path.unwrap_or_else(|| destination.to_string())),
        _ => None,
    }
}

/// Стилизованное финальное окно (замена info_box).
pub fn finish_card(title: &str, message: &str, light: bool, image: &[u8]) {
    let body = vec![message.to_string()];
    let _ = card_dialog(
        title,
        &body,
        None,
        "",
        &[("Готово", true)],
        light,
        None,
        false,
        image,
    );
}

/// Карточка лицензии перед установкой (read-only текст + «Принимаю/Отклоняю»).
/// Enter — «Принимаю» (первая кнопка), Esc — «Отклоняю» (последняя):
/// раскладка клавиш задаётся в card_wnd_proc (WM_KEYDOWN).
pub fn license_card(title: &str, text: &str, light: bool, image: &[u8]) -> bool {
    let body = vec!["Прочитайте условия лицензии:".to_string()];
    match card_dialog(
        title,
        &body,
        None,
        "",
        &[("Принимаю", true), ("Отклоняю", false)],
        light,
        Some(text),
        false,
        image,
    ) {
        Some((0, _)) => true,
        _ => false,
    }
}

/// Карточка README после установки (read-only текст + «Готово»).
pub fn readme_card(title: &str, text: &str, light: bool, image: &[u8]) {
    let body = vec!["Что нового и важное:".to_string()];
    let _ = card_dialog(
        title,
        &body,
        None,
        "",
        &[("Готово", true)],
        light,
        Some(text),
        false,
        image,
    );
}

// ---------------------------------------------------------------------------
// Раунд 56: карточка ввода — лицензионный ключ / пароль payload.
// Компактное модальное окно в палитре установщика: подпись, поле
// (с точками при password), кнопки «Продолжить»/«Отмена».
// Enter = продолжить, Esc = отмена.
// ---------------------------------------------------------------------------

const IC_ID_EDIT: i32 = 401;
const IC_ID_OK: i32 = 402;
const IC_ID_CANCEL: i32 = 403;

static IC_DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static IC_OK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static IC_TEXT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
static IC_LABEL: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
static IC_LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

unsafe extern "system" fn input_card_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
    const WM_COMMAND: u32 = 0x0111;
    const WM_CTLCOLOREDIT: u32 = 0x0133;
    const WM_ERASEBKGND: u32 = 0x0014;
    const WM_DESTROY: u32 = 0x0002;
    // DM_GETDEFID: IsDialogMessage по Enter жмёт дефолт-кнопку
    const DM_GETDEFID: u32 = 0x0400;
    const DC_HASDEFID: u32 = 0x534B;
    let light = IC_LIGHT.load(std::sync::atomic::Ordering::SeqCst);
    let (bg, field, text, dim): (u32, u32, u32, u32) = if light {
        (
            PAL_CLASSIC.bg,
            PAL_CLASSIC.field,
            PAL_CLASSIC.text,
            PAL_CLASSIC.dim,
        )
    } else {
        (PAL_GLASS.bg, PAL_GLASS.field, PAL_GLASS.text, PAL_GLASS.dim)
    };
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = windows::Win32::Foundation::RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let bgb = CreateSolidBrush(col(bg));
            FillRect(hdc, &rc, bgb);
            let _ = DeleteObject(HGDIOBJ(bgb.0));
            let label = IC_LABEL.lock_recover().clone();
            if !label.is_empty() {
                let f = font(windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd), 12, false);
                let old: HGDIOBJ = SelectObject(hdc, HGDIOBJ(f.0));
                SetTextColor(hdc, col(dim));
                SetBkMode(hdc, TRANSPARENT);
                let mut r = windows::Win32::Foundation::RECT {
                    left: 20,
                    top: 18,
                    right: rc.right - 20,
                    bottom: rc.bottom - 64,
                };
                let mut w16 = wide(&label);
                let _ = DrawTextW(
                    hdc,
                    &mut w16,
                    &mut r,
                    DT_WORDBREAK | DT_NOPREFIX | DT_END_ELLIPSIS,
                );
                SelectObject(hdc, old);
                let _ = DeleteObject(HGDIOBJ(f.0));
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_CTLCOLOREDIT => {
            use windows::Win32::Graphics::Gdi::{SetBkColor, SetTextColor};
            let hdc = windows::Win32::Graphics::Gdi::HDC(wp.0 as *mut core::ffi::c_void);
            SetTextColor(hdc, col(text));
            SetBkColor(hdc, col(field));
            // Раунд 58 (44): аудит S-2 — кисть кешируется (thread_local):
            // новая на каждый WM_CTLCOLOREDIT утекала GDI-хэндл при вводе
            IC_EDIT_BRUSH.with(|b| {
                let mut slot = b.borrow_mut();
                if slot.is_none() {
                    *slot = Some(CreateSolidBrush(col(field)));
                }
                LRESULT(slot.unwrap().0 as isize)
            })
        }
        DM_GETDEFID => LRESULT(((DC_HASDEFID as isize) << 16) | (IC_ID_OK as isize)),
        WM_COMMAND => {
            let id = (wp.0 & 0xFFFF) as i32;
            if id == IC_ID_OK || id == IC_ID_CANCEL {
                if id == IC_ID_OK {
                    let edit =
                        windows::Win32::UI::WindowsAndMessaging::GetDlgItem(hwnd, IC_ID_EDIT)
                            .unwrap_or_default();
                    if !edit.is_invalid() {
                        let len =
                            windows::Win32::UI::WindowsAndMessaging::GetWindowTextLengthW(edit);
                        let mut buf = vec![0u16; len as usize + 1];
                        windows::Win32::UI::WindowsAndMessaging::GetWindowTextW(edit, &mut buf);
                        *IC_TEXT.lock_recover() =
                            Some(String::from_utf16_lossy(&buf[..len as usize]));
                        IC_OK.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                }
                IC_DONE.store(true, std::sync::atomic::Ordering::SeqCst);
                let _ = DestroyWindow(hwnd);
                windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            IC_DONE.store(true, std::sync::atomic::Ordering::SeqCst);
            windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Окно ввода ключа/пароля. Ok(true) — текст, None — отмена/Esc.
pub fn input_card(title: &str, prompt: &str, password: bool, light: bool) -> Option<String> {
    use windows::Win32::Foundation::HINSTANCE;
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    };
    use windows::Win32::Graphics::Gdi::GetStockObject;
    use windows::Win32::UI::HiDpi::GetDpiForSystem;
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        IC_DONE.store(false, std::sync::atomic::Ordering::SeqCst);
        IC_OK.store(false, std::sync::atomic::Ordering::SeqCst);
        IC_TEXT.lock_recover().take();
        *IC_LABEL.lock_recover() = prompt.to_string();
        IC_LIGHT.store(light, std::sync::atomic::Ordering::SeqCst);

        let hinstance: HINSTANCE = GetModuleHandleW(PCWSTR::null())
            .map(|h| h.into())
            .unwrap_or_default();
        let class_name: Vec<u16> = "AuraArcSfxInput\0".encode_utf16().collect();
        static REGISTER: std::sync::Once = std::sync::Once::new();
        REGISTER.call_once(|| {
            let wc = WNDCLASSW {
                style: WNDCLASS_STYLES(0),
                lpfnWndProc: Some(input_card_proc),
                hInstance: hinstance,
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);
        });

        let dpi = GetDpiForSystem();
        let k = dpi as f32 / 96.0;
        let style: WINDOW_STYLE = WS_CAPTION | WS_SYSMENU;
        let mut frame = windows::Win32::Foundation::RECT {
            left: 0,
            top: 0,
            right: (420.0 * k) as i32,
            bottom: (168.0 * k) as i32,
        };
        let _ = AdjustWindowRectEx(&mut frame, style, false, WINDOW_EX_STYLE(0));
        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR::from_raw(class_name.as_ptr()),
            PCWSTR::from_raw(wide(title).as_ptr()),
            style,
            (screen_w as i32 - (frame.right - frame.left)) / 2,
            ((screen_h as i32 - (frame.bottom - frame.top)) / 2) * 3 / 5,
            frame.right - frame.left,
            frame.bottom - frame.top,
            None,
            HMENU::default(),
            hinstance,
            None,
        )
        .unwrap_or_default();
        if hwnd.is_invalid() {
            return None;
        }
        // раунд 57: иконка окон установщика (WM_SETICON из конфига)
        apply_window_icon(hwnd);
        // поле ввода (тематизируется в WM_CTLCOLOREDIT)
        let edit_style = WINDOW_STYLE(
            WS_CHILD.0
                | WS_VISIBLE.0
                | WS_TABSTOP.0
                | (if password { ES_PASSWORD as u32 } else { 0 })
                | ES_AUTOHSCROLL as u32,
        );
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(WS_EX_CLIENTEDGE.0),
            PCWSTR::from_raw(wide("EDIT\0").as_ptr()),
            PCWSTR::null(),
            edit_style,
            (20.0 * k) as i32,
            (78.0 * k) as i32,
            (380.0 * k) as i32,
            (30.0 * k) as i32,
            hwnd,
            HMENU(IC_ID_EDIT as *mut core::ffi::c_void),
            hinstance,
            None,
        )
        .unwrap_or_default();
        let stock = GetStockObject(windows::Win32::Graphics::Gdi::DEFAULT_GUI_FONT);
        let _ = SendMessageW(edit, WM_SETFONT, WPARAM(stock.0 as usize), LPARAM(0));
        // кнопки: нативные BUTTON — Tab/Enter/Esc через IsDialogMessageW
        let mk = |label: &str, x: f32, id: i32, default: bool| {
            let _ = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR::from_raw(wide("BUTTON\0").as_ptr()),
                PCWSTR::from_raw(wide(&format!("{label}\0")).as_ptr()),
                WINDOW_STYLE(
                    WS_CHILD.0
                        | WS_VISIBLE.0
                        | WS_TABSTOP.0
                        | (if default {
                            BS_DEFPUSHBUTTON as u32
                        } else {
                            BS_PUSHBUTTON as u32
                        }),
                ),
                (x * k) as i32,
                (122.0 * k) as i32,
                (110.0 * k) as i32,
                (30.0 * k) as i32,
                hwnd,
                HMENU(id as *mut core::ffi::c_void),
                hinstance,
                None,
            );
        };
        mk("Отмена", 20.0, IC_ID_CANCEL, false);
        mk("Продолжить", 290.0, IC_ID_OK, true);
        let _ = SendMessageW(edit, WM_SETFONT, WPARAM(stock.0 as usize), LPARAM(0));
        let _ = SetFocus(edit);
        let pref: u32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const u32 as *const core::ffi::c_void,
            4,
        );
        let dark: u32 = !light as u32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const u32 as *const core::ffi::c_void,
            4,
        );
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        loop {
            let mut msg = MSG::default();
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                break;
            }
            if IsDialogMessageW(hwnd, &msg).as_bool() {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if IC_OK.load(std::sync::atomic::Ordering::SeqCst) {
            IC_TEXT.lock_recover().take()
        } else {
            None
        }
    }
}
