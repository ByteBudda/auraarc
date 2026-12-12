//! Диагностика запуска: журнал, panic-hook с видимым сообщением,
//! предпусковая проверка DLL и локальная реализация `u_strlen`
//! (чтобы не требовалась системная icuuc.dll, отсутствующая на части
//! Windows — из-за неё загрузчик молча убивал процесс до main()).
//!
//! GUI-приложение (`windows_subsystem = "windows"`) не пишет ничего в
//! консоль: любая ошибка до создания окна раньше была невидима. Теперь
//! каждое затруднение попадает в журнал и в MessageBox.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

// ---------------------------------------------------------------------------
// Минимальный FFI без крейта windows (независимо от набора его features)
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(hwnd: isize, text: *const u16, caption: *const u16, flags: u32) -> i32;
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> isize;
    fn GetLastError() -> u32;
}

#[repr(C)]
#[cfg(windows)]
struct OsVersionInfoW {
    size: u32,
    major: u32,
    minor: u32,
    build: u32,
    platform_id: u32,
    csd: [u16; 128],
}

#[cfg(windows)]
#[link(name = "ntdll")]
extern "system" {
    fn RtlGetVersion(info: *mut OsVersionInfoW) -> i32;
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.push(0);
    v
}

#[cfg(windows)]
const MB_ICONERROR: u32 = 0x10;
#[cfg(windows)]
const MB_ICONWARNING: u32 = 0x30;
#[cfg(windows)]
const MB_SETFOREGROUND: u32 = 0x1_0000;
#[cfg(windows)]
const MB_TOPMOST: u32 = 0x4_0000;

/// Не-Windows: MessageBox нет — ошибка пишется в stderr и журнал.
#[cfg(not(windows))]
pub fn fatal(title: &str, text: &str) {
    eprintln!("{title}: {text}");
    log(&format!("{title}: {text}"));
}

/// Видимое сообщение об ошибке (работает и до создания окна).
#[cfg(windows)]
pub fn fatal(title: &str, text: &str) {
    unsafe {
        MessageBoxW(
            0,
            wide(text).as_ptr(),
            wide(title).as_ptr(),
            MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST,
        );
    }
}

// ---------------------------------------------------------------------------
// Журнал запуска
// ---------------------------------------------------------------------------

fn log_file() -> Option<PathBuf> {
    let base = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join("AuraArc").join("logs");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("startup.log"))
}

/// Дописать строку в журнал запуска (сбои записи игнорируются).
pub fn log(msg: &str) {
    let Some(path) = log_file() else { return };
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("[{ts}] {msg}\n");
    use std::io::Write as _;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Найти в %TEMP% файлы, спасённые TmpGuard после падений/ошибок крупных
/// упаковок (`*.tmprescue*`), и записать их в журнал: раньше спасённые
/// файлы обнаруживались только ручным поиском по диску. Сканируется
/// только %TEMP% (верхний уровень) — rescue-файлы рядом с назначением
/// архива пользователь увидит по расширению имени сам.
pub fn log_rescue_files() {
    let dir = std::env::temp_dir();
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let mut found: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".tmprescue"))
        .map(|e| e.path().display().to_string())
        .collect();
    if found.is_empty() {
        return;
    }
    found.sort();
    let shown = found.len().min(20);
    log(&format!(
        "Обнаружено спасённых временных файлов ({}): {}",
        found.len(),
        found[..shown].join("; ")
    ));
}

#[cfg(not(windows))]
fn windows_version() -> String {
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

#[cfg(windows)]
fn windows_version() -> String {
    let mut vi = OsVersionInfoW {
        size: std::mem::size_of::<OsVersionInfoW>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform_id: 0,
        csd: [0; 128],
    };
    let ok = unsafe { RtlGetVersion(&mut vi) } == 0;
    if ok {
        format!("Windows {}.{}.{}", vi.major, vi.minor, vi.build)
    } else {
        "Windows (версия неизвестна)".into()
    }
}

// ---------------------------------------------------------------------------
// Panic hook: паника больше не невидима
// ---------------------------------------------------------------------------

static BOX_SHOWN: AtomicBool = AtomicBool::new(false);

pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let msg = info.to_string();
        // отмена фоновой операции (ops::install_progress прерывает worker
        // паникой) — это НЕ крах: не пугаем пользователя
        if msg.contains("операция отменена пользователем") {
            log("ПАНИКА (контролируемая отмена): {msg}");
            return;
        }
        let bt = std::backtrace::Backtrace::force_capture();
        let msg = format!("{info}\n--- backtrace ---\n{bt}");
        log(&format!("ПАНИКА: {msg}"));
        // Один бокс на процесс: паники в worker-потоках не заваливают экран
        if !BOX_SHOWN.swap(true, Ordering::SeqCst) {
            let text = format!(
                "AuraArc: внутренняя ошибка и аварийное завершение.\n\n{msg}\n\nПодробности в журнале:\n{}",
                log_file().map(|p| p.display().to_string()).unwrap_or_default()
            );
            fatal("AuraArc", &text);
        }
    }));
}

// ---------------------------------------------------------------------------
// Предпусковая проверка DLL (ошибка загрузчика раньше была немой)
// ---------------------------------------------------------------------------

/// DLL из таблицы импортов AuraArc.exe, которых может не быть
/// на части систем (все остальное — базовые системные библиотеки).
#[cfg(windows)]
const CRITICAL_DLLS: &[&str] = &[
    "icuuc.dll",
    "d3dcompiler_47.dll",
    "dcomp.dll",
    "combase.dll",
    "propsys.dll",
    "uiautomationcore.dll",
    "bcryptprimitives.dll",
    "d3d11.dll",
    "dxgi.dll",
    "dwrite.dll",
    "api-ms-win-core-synch-l1-2-0.dll",
    "api-ms-win-core-winrt-l1-1-0.dll",
    "api-ms-win-core-winrt-error-l1-1-0.dll",
    "api-ms-win-shcore-scaling-l1-1-1.dll",
    "api-ms-win-crt-runtime-l1-1-0.dll",
];

#[cfg(windows)]
fn dll_probe() -> (Vec<(&'static str, u32)>, Vec<&'static str>) {
    let mut ok = Vec::new();
    let mut missing = Vec::new();
    for &name in CRITICAL_DLLS {
        let w = wide(name);
        let handle = unsafe { LoadLibraryW(w.as_ptr()) };
        if handle != 0 {
            ok.push((name, 0));
        } else {
            let err = unsafe { GetLastError() };
            missing.push(name);
            ok.push((name, err));
        }
    }
    (ok, missing)
}

/// Не-Windows: проверки DLL-набора Windows нет — зависимостями рулит
/// линкер/загрузчик платформы.
#[cfg(not(windows))]
pub fn preflight() -> Result<(), String> {
    Ok(())
}

/// Проверить зависимости до инициализации gpui.
/// Ok — всё загрузилось; Err — текст для пользователя.
#[cfg(windows)]
pub fn preflight() -> Result<(), String> {
    let (_detail, missing) = dll_probe();
    if missing.is_empty() {
        Ok(())
    } else {
        let list = missing
            .iter()
            .map(|s| format!("  • {s}"))
            .collect::<Vec<_>>()
            .join("\n");
        Err(format!(
            "Отсутствуют системные библиотеки, без которых AuraArc не может запуститься:\n\n{list}\n\nПроверьте версию Windows (требуется Windows 10 1709+) и обновления системы."
        ))
    }
}

// ---------------------------------------------------------------------------
// --diag: сводка диагностики без запуска интерфейса
// ---------------------------------------------------------------------------

pub fn run_diag() {
    let mut report = String::new();
    report.push_str(&format!("Система: {}\n", windows_version()));
    report.push_str(&format!(
        "EXE: {}\n\n",
        std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "?".into())
    ));
    #[cfg(windows)]
    let (detail, missing) = dll_probe();
    #[cfg(not(windows))]
    let (detail, missing): (Vec<(&'static str, u32)>, Vec<&'static str>) = (Vec::new(), Vec::new());
    report.push_str("Проверка DLL:\n");
    for (name, err) in &detail {
        let status = if *err == 0 {
            "ок".to_string()
        } else {
            format!("ОТСУТСТВУЕТ (ошибка {err})")
        };
        report.push_str(&format!("  {name}: {status}\n"));
    }
    let status = if missing.is_empty() {
        "Все библиотеки на месте — если приложение всё равно не запускается,\nпричина видна в журнале (паника внутри gpui)."
    } else {
        "Найдены отсутствующие библиотеки — это и есть причина немого отказа."
    };
    report.push_str(&format!("\n{status}\n"));

    // Диагностика ассоциаций: реестр против is_fully_associated
    report.push_str("\nАссоциации (HKCU):\n");
    for ext in crate::assoc::ASSOC_EXTS {
        let val = crate::assoc::debug_get_ext_value(ext);
        let assoc = crate::assoc::is_fully_associated(ext);
        report.push_str(&format!(
            "  .{ext}: registry={:?} полностью_ассоциирован={}\n",
            val.as_deref().unwrap_or("<нет>"),
            if assoc { "ДА" } else { "НЕТ" },
        ));
    }

    log("---- AuraArc --diag ----");
    log(&report);
    #[cfg(windows)]
    unsafe {
        MessageBoxW(
            0,
            wide(&report).as_ptr(),
            wide("AuraArc — диагностика запуска").as_ptr(),
            if missing.is_empty() {
                MB_ICONWARNING | MB_SETFOREGROUND | MB_TOPMOST
            } else {
                MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST
            },
        );
    }
    #[cfg(not(windows))]
    eprintln!("{report}");
}

// ---------------------------------------------------------------------------
// Локальная u_strlen вместо импорта из icuuc.dll
// ---------------------------------------------------------------------------

/// gpui-pre-windows и accesskit_windows вызывают ICU-функцию `u_strlen`
/// через raw-dylib → в таблице импортов появляется icuuc.dll, которой нет
/// на части систем: загрузчик молча убивает процесс ещё до main().
/// Определяем символ локально — тривиальная длина UTF-16 строки.
#[no_mangle]
#[cfg(windows)]
unsafe extern "C" fn u_strlen(s: *const u16) -> i32 {
    let mut n = 0i32;
    while *s.add(n as usize) != 0 {
        n += 1;
    }
    n
}

/// Windows-вызовы через dllimport идут по указателю __imp_u_strlen:
/// даём линкеру локальный IAT-эквивалент, чтобы импорт исчез совсем.
#[no_mangle]
#[cfg(windows)]
static __imp_u_strlen: unsafe extern "C" fn(*const u16) -> i32 = u_strlen;
