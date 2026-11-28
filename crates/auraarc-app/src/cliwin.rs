//! Окно прогресса для команд контекстного меню (`--compress`, `--extract`)
//! в стиле AuraArc: тёмная тема, карточка текущего файла с градиентной
//! полосой, статистика (обработано/скорость/прошло/осталось), кнопки
//! «В фоновый режим», «Пауза» и «Отмена» (мгновенная, с чисткой недописанного).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint, FillRect,
    InvalidateRect, SelectObject, SetBkMode, SetTextColor, CreateFontW,
    DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FW_BOLD,
    FW_NORMAL, HGDIOBJ, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, GetClientRect,
    GetWindowTextLengthW, GetWindowTextW, KillTimer, SendMessageW, WINDOW_EX_STYLE,
    LoadCursorW, MessageBoxW, PostQuitMessage, RegisterClassW, SetForegroundWindow, SetTimer,
    ShowWindow, TranslateMessage, HCURSOR, HICON, HMENU, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND,
    SW_HIDE, SW_SHOW, WINDOW_STYLE, WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_PAINT, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_MINIMIZEBOX, WS_SYSMENU,
    WS_EX_APPWINDOW, WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME,
};

use aura_arc::progress::{set_progress_handler, ProgressInfo, ProgressHandler};

use crate::startup;

// Палитра (как в SFX-установщике). Раунд 54: светлая тема — цвета
// выбираются функциями по настройке (UI_LIGHT ставится перед созданием
// окна: Win32-окна сжатия/распаковки больше не игнорируют светлую тему).
static UI_LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Выбрать тему Win32-окон: true — светлая (settings.dark_theme == false).
pub(crate) fn set_ui_light(light: bool) {
    UI_LIGHT.store(light, std::sync::atomic::Ordering::SeqCst);
}

pub(crate) fn ui_is_light() -> bool {
    UI_LIGHT.load(std::sync::atomic::Ordering::SeqCst)
}

pub(crate) fn c_bg() -> u32 {
    if ui_is_light() { 0xEFF3FA } else { 0x0A1120 }
}
pub(crate) fn c_panel() -> u32 {
    if ui_is_light() { 0xFFFFFF } else { 0x101B30 }
}
pub(crate) fn c_field() -> u32 {
    if ui_is_light() { 0xF7F9FD } else { 0x0D1729 }
}
pub(crate) fn c_hover() -> u32 {
    if ui_is_light() { 0xDCE6F4 } else { 0x1A2745 }
}
pub(crate) fn c_border() -> u32 {
    if ui_is_light() { 0xC7D3E6 } else { 0x223452 }
}
pub(crate) fn c_text() -> u32 {
    if ui_is_light() { 0x1A2438 } else { 0xECF3FF }
}
pub(crate) fn c_dim() -> u32 {
    if ui_is_light() { 0x3D4C6E } else { 0xB9C6E0 }
}
pub(crate) fn c_faint() -> u32 {
    if ui_is_light() { 0x556180 } else { 0x8291B5 }
}
pub(crate) fn c_cyan() -> u32 {
    if ui_is_light() { 0x0A6E97 } else { 0x38C8F8 }
}
pub(crate) fn c_blue() -> u32 {
    if ui_is_light() { 0x1D5FBF } else { 0x2E7CF6 }
}
pub(crate) fn c_track() -> u32 {
    if ui_is_light() { 0xD3DCE9 } else { 0x1B2743 }
}

pub(crate) fn col(c: u32) -> COLORREF {
    COLORREF(((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF))
}

pub(crate) fn pw(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// Кнопки (клиентские координаты, масштаб применяется при отрисовке)
const BTN_BG: i32 = 103; // «В фоновый режим»
const BTN_PAUSE: i32 = 102;
const BTN_CANCEL: i32 = 101;

/// Снимок для отрисовки.
#[derive(Clone, Default)]
struct UiState {
    stage: String,
    file: String,
    bytes_done: u64,
    bytes_total: u64,
    entries_done: u64,
    entries_total: u64,
    done: bool,
    paused: bool,
}

/// Политика очистки при отмене операции.
///
/// Раунд 51: раньше все потоки извлечения передавали сам каталог
/// назначения, и отмена делала remove_dir_all — сносила папку вместе с
/// самим архивом и прежними файлами пользователя. Теперь извлечение
/// передаёт снапшот существовавших путей: удаляются только файлы и
/// каталоги, СОЗДАННЫЕ операцией (см. delete_untracked).
#[derive(Clone)]
pub enum CancelCleanup {
    /// Ничего не удалять (например, проверка во временном каталоге).
    None,
    /// Явный список частичных файлов/папок (упаковка: временный вывод).
    Files(Vec<PathBuf>),
    /// Извлечение: каталог назначения; `keep` — пути, существовавшие
    /// до операции (относительные), они не удаляются никогда.
    Dest {
        dir: PathBuf,
        keep: Arc<std::collections::HashSet<PathBuf>>,
    },
}

/// Общий слот политики: заполняется потоком операции перед началом
/// работы, читается потоком окна при отмене.
pub type CancelSlot = Arc<std::sync::Mutex<CancelCleanup>>;

pub fn new_cancel_slot() -> CancelSlot {
    Arc::new(std::sync::Mutex::new(CancelCleanup::None))
}

/// Снапшот существующего содержимого каталога (относительные пути).
pub fn snapshot_dest(dir: &Path) -> std::collections::HashSet<PathBuf> {
    let mut out = std::collections::HashSet::new();
    fn walk(base: &Path, cur: &Path, out: &mut std::collections::HashSet<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(cur) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(rel) = p.strip_prefix(base) else { continue };
            out.insert(rel.to_path_buf());
            let link = p
                .symlink_metadata()
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false);
            if !link && p.is_dir() {
                walk(base, &p, out);
            }
        }
    }
    walk(dir, dir, &mut out);
    out
}

/// Удалить в каталоге только то, чего не было в снапшоте (созданное
/// операцией). Каталоги удаляются снизу вверх и только пустые.
fn delete_untracked(base: &Path, dir: &Path, keep: &std::collections::HashSet<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(rel) = p.strip_prefix(base) else { continue };
        let rel_ok = keep.contains(rel);
        let link = p
            .symlink_metadata()
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        if rel_ok {
            // прежний каталог не удаляем, но обходим вглубь: внутри могли
            // появиться файлы, созданные операцией
            if !link && p.is_dir() {
                delete_untracked(base, &p, keep);
            }
            continue;
        }
        if link {
            let _ = std::fs::remove_file(&p);
        } else if p.is_dir() {
            delete_untracked(base, &p, keep);
            let _ = std::fs::remove_dir(&p);
        } else {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// Выполнить политику очистки.
fn run_cleanup(plan: &CancelCleanup) {
    match plan {
        CancelCleanup::None => {}
        CancelCleanup::Files(files) => {
            for p in files {
                if p.is_dir() {
                    let _ = std::fs::remove_dir_all(p);
                } else {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
        CancelCleanup::Dest { dir, keep } => delete_untracked(dir, dir, keep),
    }
}

/// Прочитать слот и выполнить очистку (идемпотентно).
pub fn run_slot_cleanup(slot: &CancelSlot) {
    let plan = slot.lock().unwrap().clone();
    run_cleanup(&plan);
}

struct Shared {
    ui: Mutex<UiState>,
    cancel: AtomicBool,
    pause: AtomicBool,
    hidden: AtomicBool,
    paused_at: Mutex<Option<std::time::Instant>>,
    paused_total: Mutex<std::time::Duration>,
    // текущий файл (для плавной оценки прогресса внутри файла)
    cur_size: Mutex<u64>,
    cur_start: Mutex<std::time::Instant>,
    // Политика чистки при отмене + маркер «чистка выполняется»:
    // хук прогресса и главный поток не должны одновременно exit(2)
    // (иначе один из них убивает процесс посреди чужой чистки)
    cleanup: std::sync::Mutex<CancelSlot>,
    cleaning: AtomicBool,
    // GUI-режим: окно открыто внутри живого приложения (отмена — мягкая,
    // через развёртывание паники в хуке, а не через exit процесса)
    gui: bool,
}

impl Shared {
    // «Прошло» без учёта времени на паузе
    fn elapsed_secs(&self) -> u64 {
        let mut e = LIVE
            .lock()
            .unwrap()
            .as_ref()
            .map(|l| l.start.elapsed())
            .unwrap_or_default();
        if let Some(t) = &*self.paused_at.lock().unwrap() {
            e -= t.elapsed();
        }
        (e - *self.paused_total.lock().unwrap()).as_secs()
    }

    fn set_paused(&self, p: bool) {
        let mut at = self.paused_at.lock().unwrap();
        if p {
            *at = Some(std::time::Instant::now());
        } else if let Some(t) = at.take() {
            *self.paused_total.lock().unwrap() += t.elapsed();
        }
    }

    fn new(gui: bool) -> Arc<Self> {
        Arc::new(Shared {
            ui: Mutex::new(UiState::default()),
            cancel: AtomicBool::new(false),
            pause: AtomicBool::new(false),
            hidden: AtomicBool::new(false),
            paused_at: Mutex::new(None),
            paused_total: Mutex::new(std::time::Duration::ZERO),
            cur_size: Mutex::new(0),
            cur_start: Mutex::new(std::time::Instant::now()),
            cleanup: std::sync::Mutex::new(new_cancel_slot()),
            cleaning: AtomicBool::new(false),
            gui,
        })
    }

    fn snapshot(&self) -> UiState {
        self.ui.lock().unwrap().clone()
    }

    /// Применить событие прогресса. Частичные события для больших `.aura`
    /// файлов уже несут накопленный offset; не перезапускаем таймер оценки
    /// на каждом таком событии, иначе процент откатывается к базовому и
    /// медленно «догоняет» до следующего callback.
    fn apply_progress(&self, info: &ProgressInfo) {
        let new_file = {
            let mut ui = self.ui.lock().unwrap();
            let new_file = !info.done && ui.file != info.file;
            ui.stage = info.stage.clone();
            ui.file = if info.done {
                String::new()
            } else {
                info.file.clone()
            };
            ui.bytes_done = info.bytes_done;
            ui.entries_done = info.index;
            ui.done = false;
            new_file
        };

        if info.done {
            *self.cur_size.lock().unwrap() = 0;
        } else {
            if new_file {
                *self.cur_start.lock().unwrap() = std::time::Instant::now();
            }
            *self.cur_size.lock().unwrap() = info.file_size.unwrap_or(0);
        }
    }

    fn percent(&self) -> f32 {
        self.percent_est() as f32
    }

    /// Оценка выполненных байт: реальные байты (на границах файлов) +
    /// плавная оценка внутри текущего файла — полоса заполняется непрерывно,
    /// а не прыгает на границах.
    fn estimate_bytes(&self) -> f64 {
        let snap = self.ui.lock().unwrap();
        let mut est = snap.bytes_done as f64;
        if snap.done {
            return snap.bytes_done.max(snap.bytes_total) as f64;
        }
        let cs = *self.cur_size.lock().unwrap();
        if cs > 0 {
            let dt = self.cur_start.lock().unwrap().elapsed().as_secs_f64();
            // без истории скорости — логистическая кривая, стягивается к 90%
            let frac = (dt / (dt + 3.0)) * 0.9;
            est += cs as f64 * frac.min(0.9);
        }
        let total = if snap.bytes_total > 0 {
            snap.bytes_total as f64
        } else {
            return est;
        };
        est.min(total)
    }

    fn percent_est(&self) -> f64 {
        let total = self.ui.lock().unwrap().bytes_total;
        if total > 0 {
            (self.estimate_bytes() / total as f64 * 100.0).clamp(0.0, 100.0)
        } else {
            let e = self.ui.lock().unwrap().entries_total;
            if e > 0 {
                (self.ui.lock().unwrap().entries_done as f64 / e as f64 * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            }
        }
    }
}

static SHARED: Mutex<Option<Arc<Shared>>> = Mutex::new(None);
static LIVE: Mutex<Option<Arc<Live>>> = Mutex::new(None);
static WINDOW_CANCELLED: AtomicBool = AtomicBool::new(false);

fn set_shared(s: Arc<Shared>) {
    *SHARED.lock().unwrap() = Some(s);
}

fn get_shared() -> Option<Arc<Shared>> {
    SHARED.lock().unwrap().clone()
}

/// Завести Live (таймер «Прошло») для новой операции, если ещё не заведён.
fn set_live() {
    let mut g = LIVE.lock().unwrap();
    if g.is_none() {
        *g = Some(Arc::new(Live {
            start: std::time::Instant::now(),
            bytes: Mutex::new(0),
        }));
    }
}

/// Операция была отменена из GUI-окна прогресса (для сопоставления
/// «поток воркера умер» и «пользователь нажал Отмену»).
pub fn window_cancelled() -> bool {
    WINDOW_CANCELLED.load(Ordering::SeqCst)
}

/// Мягкая отмена для GUI (внутри живого приложения): чистим частичные
/// файлы, но НЕ завершаем процесс.
fn cancel_soft(shared: &Shared) {
    loop {
        if shared
            .cleaning
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            run_slot_cleanup(&shared.cleanup.lock().unwrap().clone());
            shared.cleaning.store(false, Ordering::SeqCst);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    WINDOW_CANCELLED.store(true, Ordering::SeqCst);
}

/// Хук, вызываемый из обработчика прогресса фоновых операций GUI
/// (см. ops::install_progress): обновляет окно, обрабатывает паузу и отмену.
/// Для CLI-операций (gui=false) — нейтрален: их хук свой.
pub fn progress_hook(info: &ProgressInfo) {
    let Some(shared) = get_shared() else { return };
    if !shared.gui {
        return;
    }
    if shared.cancel.load(Ordering::SeqCst) {
        cancel_soft(&shared);
        // Отмена в GUI: работа прерывается развёртыванием паники на
        // границе файлов (RAII-гарды чистят tmp-файлы); окно уже закрыто.
        panic!("AuraArc: операция отменена пользователем");
    }
    // пауза между файлами: ждём возобновления
    if shared.pause.load(Ordering::SeqCst) {
        shared.ui.lock().unwrap().paused = true;
        while shared.pause.load(Ordering::SeqCst) && !shared.cancel.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
        shared.ui.lock().unwrap().paused = false;
        if shared.cancel.load(Ordering::SeqCst) {
            cancel_soft(&shared);
            panic!("AuraArc: операция отменена пользователем");
        }
    }
    shared.apply_progress(info);
    if let Some(live) = LIVE.lock().unwrap().as_ref() {
        live.update(info.bytes_done);
    }
}

/// Итоговые объёмы для GUI-окна (вызывается из ops::install_progress).
pub fn gui_set_totals(bytes_total: Option<u64>, entries_total: Option<u64>) {
    let Some(shared) = get_shared() else { return };
    if !shared.gui {
        return;
    }
    let mut ui = shared.ui.lock().unwrap();
    if let Some(t) = bytes_total {
        ui.bytes_total = t;
    }
    if let Some(t) = entries_total {
        ui.entries_total = t;
    }
}

/// Маркер GUI-окна: поток-воркер (job в ops) работает параллельно,
/// окно-поток только рисует и принимает кнопки.
#[derive(Clone)]
pub struct GuiWindow {
    shared: Arc<Shared>,
}

impl GuiWindow {
    /// Операция завершена: окно показывает «Готово»/ошибку и закрывается
    /// само (по таймеру, как в CLI).
    pub fn finish(&self, err: Option<&str>) {
        if self.shared.cancel.load(Ordering::SeqCst) {
            return; // отменено — окно уже закрывается
        }
        let mut ui = self.shared.ui.lock().unwrap();
        ui.done = true;
        ui.file.clear();
        ui.stage = match err {
            Some(e) => format!("Ошибка: {e}"),
            None => "Готово".to_string(),
        };
    }
}

/// Открыть такое же окно прогресса, как у контекстного меню, но внутри
/// работающего GUI: окно живёт в собственном потоке (со своим циклом
/// сообщений), работа — в потоке операции (ops). Возвращает None, если
/// окно создать не удалось — вызывающий код продолжает с оверлеем.
pub fn gui_open(
    title: &str,
    header: &str,
    subtitle: &str,
    cancel: CancelSlot,
    dark: bool,
) -> Option<GuiWindow> {
    let shared = Shared::new(true);
    WINDOW_CANCELLED.store(false, Ordering::SeqCst);
    set_shared(shared.clone());
    // слот общий с OpHandle операции: воркер заполнит его перед началом
    // работы (снапшот/список частичных файлов), отмена прочитает позже
    *shared.cleanup.lock().unwrap() = cancel;
    *META.lock().unwrap() = Some(Meta {
        header: header.to_string(),
        subtitle: subtitle.to_string(),
        dark,
    });
    set_live();
    let title_w = pw(title);
    let shared2 = shared.clone();
    // сигнал успешного создания окна: window_thread выставляет после
    // CreateWindowExW; если поток упал — gui_open вернёт None и вызывающий
    // код продолжит с оверлеем в главном окне
    let created = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let created2 = created.clone();
    std::thread::spawn(move || window_thread(&title_w, shared2, created2));
    // ждём до 1.5 с: окно либо создалось, либо нет
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(1.5);
    while std::time::Instant::now() < deadline {
        if created.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if created.load(Ordering::SeqCst) {
        Some(GuiWindow { shared })
    } else {
        startup::log("cliwin: окно прогресса не создалось — фолбэк на оверлей");
        None
    }
}

fn ensure_class() -> bool {
    static CLASS_OK: AtomicBool = AtomicBool::new(false);
    if CLASS_OK.load(Ordering::SeqCst) {
        return true;
    }
    let module = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let class_name = pw("AuraArcCliProgress");
    let cursor: HCURSOR =
        unsafe { LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_ARROW) }
            .unwrap_or_default();
    let wc = WNDCLASSW {
        style: windows::Win32::UI::WindowsAndMessaging::WNDCLASS_STYLES(0),
        lpfnWndProc: Some(proc),
        hInstance: module.into(),
        hIcon: HICON::default(),
        hCursor: cursor,
        hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(std::ptr::null_mut()),
        lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
        cbClsExtra: 0,
        cbWndExtra: 0,
        lpszMenuName: PCWSTR::null(),
    };
    let ok = unsafe { RegisterClassW(&wc) != 0 };
    if ok {
        CLASS_OK.store(true, Ordering::SeqCst);
    }
    ok
}

fn create_window_for(title_w: &[u16]) -> HWND {
    let module = unsafe { GetModuleHandleW(None).unwrap_or_default() };
    let class_name = pw("AuraArcCliProgress");
    let k = unsafe { GetDpiForSystem() } as f32 / 96.0;
    let style: WINDOW_STYLE = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
    let ex = WS_EX_DLGMODALFRAME | WS_EX_APPWINDOW;
    let mut wr = RECT {
        left: 0,
        top: 0,
        right: (460.0 * k) as i32,
        bottom: (348.0 * k) as i32,
    };
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::AdjustWindowRectEx(&mut wr, style, false, ex);
    }
    let cw = wr.right - wr.left;
    let ch = wr.bottom - wr.top;
    unsafe {
        CreateWindowExW(
            ex,
            PCWSTR::from_raw(class_name.as_ptr()),
            PCWSTR::from_raw(title_w.as_ptr()),
            style,
            windows::Win32::UI::WindowsAndMessaging::CW_USEDEFAULT,
            windows::Win32::UI::WindowsAndMessaging::CW_USEDEFAULT,
            cw,
            ch,
            None,
            HMENU::default(),
            HINSTANCE(module.0),
            None,
        )
        .unwrap_or_default()
    }
}

/// Поток GUI-окна прогресса: создать окно, качать сообщения до закрытия.
/// Работа (job) идёт в потоке ops — этот поток её не ждёт.
fn window_thread(title_w: &[u16], shared: Arc<Shared>, created: Arc<std::sync::atomic::AtomicBool>) {
    if !ensure_class() {
        startup::log("cliwin: RegisterClassW не удался — работа без окна");
        return;
    }
    let hwnd = create_window_for(title_w);
    if hwnd.is_invalid() {
        startup::log("cliwin: CreateWindowExW не удался — работа без окна");
        return;
    }
    unsafe {
        // тема заголовка — по настройкам (кли: флаг в Meta); раньше всегда
        // тёмная — рассинхрон со светлой темой приложения
        let dark: u32 = META
            .lock()
            .unwrap()
            .as_ref()
            .map(|m| m.dark as u32)
            .unwrap_or(1);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const u32 as *const core::ffi::c_void,
            4,
        );
        let pref: u32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const u32 as *const core::ffi::c_void,
            4,
        );
        SetTimer(hwnd, 7, 100, None);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    // окно живо — говорим gui_open, что фолбэк на оверлей не нужен
    created.store(true, std::sync::atomic::Ordering::SeqCst);
    // Цикл сообщений до закрытия окна
    unsafe {
        loop {
            let mut msg = std::mem::zeroed();
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    // Отмена: чистим частичные файлы (мягко, без exit)
    if shared.cancel.load(Ordering::SeqCst) {
        cancel_soft(&shared);
    }
}

/// Единая точка отмены: чистит частичные файлы и завершает процесс.
/// Вызов безопасен из любого потока: если чистку уже выполняет другой
/// поток — ждём его (он сам завершит процесс), а не рубим exit раньше.
fn cancel_exit(shared: &Shared) {
    // главный поток/хук уже чистит — дожидаемся его выхода
    while shared.cleaning.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if !shared.cleaning.swap(true, Ordering::SeqCst) {
        run_slot_cleanup(&shared.cleanup.lock().unwrap().clone());
    }
    std::process::exit(2);
}

struct Live {
    start: std::time::Instant,
    bytes: Mutex<u64>,
}
impl Live {
    fn update(&self, bytes_done: u64) {
        let mut b = self.bytes.lock().unwrap();
        *b = (*b).max(bytes_done);
    }
}

fn fmt_mb(b: u64) -> String {
    let v = b as f64 / 1_048_576.0;
    let s = if v >= 100.0 {
        format!("{:.0}", v)
    } else {
        format!("{:.1}", v)
    };
    s.replace('.', ",")
}

fn fmt_mmss(secs: u64) -> String {
    let m = secs / 60;
    format!("{}:{:02}", m, secs % 60)
}

/// Установить обработчик прогресса aura-arc → состояние окна.
fn attach_progress_handler(shared: &Arc<Shared>, bytes_total: u64, entries_total: u64) {
    let live = {
        set_live();
        LIVE.lock().unwrap().clone()
    }
    .unwrap();
    {
        let mut ui = shared.ui.lock().unwrap();
        ui.bytes_total = bytes_total;
        ui.entries_total = entries_total;
    }

    let s = shared.clone();
    let handler: ProgressHandler = Arc::new(move |info: &ProgressInfo| {
        if s.cancel.load(Ordering::SeqCst) {
            cancel_exit(&s);
        }
        // пауза между файлами: ждём возобновления
        if s.pause.load(Ordering::SeqCst) {
            s.ui.lock().unwrap().paused = true;
            while s.pause.load(Ordering::SeqCst) && !s.cancel.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            s.ui.lock().unwrap().paused = false;
            if s.cancel.load(Ordering::SeqCst) {
                cancel_exit(&s);
            }
        }
        s.apply_progress(info);
        live.update(info.bytes_done);
    });
    set_progress_handler(Some(handler));
}

/// Запустить работу `work` с окном прогресса.
/// `header` — крупный заголовок («Распаковка архива»), `subtitle` —
/// строка «файл → путь», `title` — текст в заголовке окна.
/// `out_for_cancel` — файлы/папки, удаляемые при отмене (частичные).
pub fn run_with_progress(
    title: &str,
    header: &str,
    subtitle: &str,
    bytes_total: u64,
    entries_total: u64,
    cleanup: CancelCleanup,
    work: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> i32 {
    let shared = Shared::new(false);
    set_shared(shared.clone());
    // снапшот назначения делаем ДО начала работы (CLI: здесь же)
    let plan = match &cleanup {
        CancelCleanup::Dest { dir, .. } => CancelCleanup::Dest {
            dir: dir.clone(),
            keep: Arc::new(snapshot_dest(dir)),
        },
        other => other.clone(),
    };
    let slot = shared.cleanup.lock().unwrap().clone();
    *slot.lock().unwrap() = plan;

    // раунд 54: палитра окна по светлой/тёмной теме (была всегда тёмной)
    set_ui_light(!crate::settings::Settings::load().dark_theme);

    if !ensure_class() {
        startup::log("cliwin: RegisterClassW не удался — работа без окна");
        return match work() {
            Ok(_) => 0,
            Err(e) => {
                startup::fatal("AuraArc", &e);
                1
            }
        };
    }

    // Рабочий поток: обработчик прогресса + работа
    let shared2 = shared.clone();
    let worker = std::thread::spawn(move || {
        attach_progress_handler(&shared2, bytes_total, entries_total);
        let res = work();
        let mut ui = shared2.ui.lock().unwrap();
        ui.done = true;
        match &res {
            Ok(_) => ui.stage = "Готово".to_string(),
            Err(e) => {
                if !shared2.cancel.load(Ordering::SeqCst) {
                    ui.stage = format!("Ошибка: {e}");
                    ui.file = String::new();
                }
            }
        }
        res
    });

    // Окно: клиент 460×348 + рамка/заголовок, масштаб DPI
    let title_w = pw(title);
    let hwnd = create_window_for(&title_w);
    if hwnd.is_invalid() {
        let res = match worker.join() {
        Ok(r) => r,
        // паника воркера — не маскируем под успех (код 0 = «успех» для Проводника)
        Err(_) => {
            startup::fatal("AuraArc", "внутренняя ошибка операции");
            return 1;
        }
    };
        return match res {
            Ok(_) => 0,
            Err(e) => {
                startup::fatal("AuraArc", &e);
                1
            }
        };
    }
    // тема заголовка — по настройкам (CLI: настройки читаются здесь же)
    let dark = crate::settings::Settings::load().dark_theme as u32;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const u32 as *const core::ffi::c_void,
            4,
        );
        let pref: u32 = 2; // DWMWCP_ROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const u32 as *const core::ffi::c_void,
            4,
        );
        SetTimer(hwnd, 7, 100, None);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }

    // Данные для отрисовки
    *META.lock().unwrap() = Some(Meta {
        header: header.to_string(),
        subtitle: subtitle.to_string(),
        dark: dark != 0,
    });

    // Цикл сообщений до закрытия окна
    unsafe {
        loop {
            let mut msg = std::mem::zeroed();
            if GetMessageW(&mut msg, None, 0, 0).0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let cancelled = shared.cancel.load(Ordering::SeqCst);
    if cancelled {
        // частичные файлы чистим сразу (файлы открыты с FILE_SHARE_DELETE)
        // и завершаемся немедленно: отмена обязана быть мгновенной
        cancel_exit(&shared);
    }
    let res = match worker.join() {
        Ok(r) => r,
        // паника воркера — не маскируем под успех (код 0 = «успех» для Проводника)
        Err(_) => {
            startup::log("воркер прерван паникой");
            startup::fatal("AuraArc", "внутренняя ошибка операции");
            return 1;
        }
    };
    let hidden = shared.hidden.load(Ordering::SeqCst);
    if hidden && res.is_ok() {
        unsafe {
            MessageBoxW(
                hwnd,
                PCWSTR::from_raw(pw("Операция успешно завершена").as_ptr()),
                PCWSTR::from_raw(pw("AuraArc").as_ptr()),
                MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
            );
        }
    }
    if let Err(e) = res {
        startup::log(&format!("операция не удалась: {e}"));
        startup::fatal("AuraArc", &e);
        return 1;
    }
    0
}

#[derive(Clone)]
struct Meta {
    header: String,
    subtitle: String,
    /// Тема заголовка окна: true — тёмная (по settings.dark_theme).
    dark: bool,
}
static META: Mutex<Option<Meta>> = Mutex::new(None);
static HOVER: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static LAST_WH: Mutex<(i32, i32)> = Mutex::new((0, 0));

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1), // всё рисуем в WM_PAINT — без мерцания
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let k = GetDpiForSystem() as f32 / 96.0;
            // двойная буферизация: рисуем в памяти, затем один BitBlt —
            // без мерцания при таймере 100 мс
            let mem = windows::Win32::Graphics::Gdi::CreateCompatibleDC(hdc);
            let bmp = windows::Win32::Graphics::Gdi::CreateCompatibleBitmap(hdc, rc.right, rc.bottom);
            let old_bmp: HGDIOBJ = SelectObject(mem, HGDIOBJ(bmp.0));
            paint(&rc, mem, k);
            let _ = windows::Win32::Graphics::Gdi::BitBlt(
                hdc,
                0,
                0,
                rc.right,
                rc.bottom,
                mem,
                0,
                0,
                windows::Win32::Graphics::Gdi::SRCCOPY,
            );
            SelectObject(mem, old_bmp);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = windows::Win32::Graphics::Gdi::DeleteDC(mem);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_TIMER => {
            if wp.0 == 7 {
                let _ = InvalidateRect(hwnd, None, false);
                if let Some(s) = get_shared() {
                    if s.ui.lock().unwrap().done {
                        // операция завершена: окно уничтожаем (раньше оно
                        // навсегда оставалось на экране замороженным —
                        // PostQuitMessage не разрушает HWND)
                        let _ = KillTimer(hwnd, 7);
                        let _ = DestroyWindow(hwnd);
                        PostQuitMessage(0);
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lp.0 & 0xFFFF) as u16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as u16 as i32;
            let k = GetDpiForSystem() as f32 / 96.0;
            let h = hit_button(x, y, k);
            let old = HOVER.swap(h, Ordering::SeqCst);
            if old != h {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lp.0 & 0xFFFF) as u16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as u16 as i32;
            let k = GetDpiForSystem() as f32 / 96.0;
            match hit_button(x, y, k) {
                BTN_CANCEL => {
                    if let Some(s) = get_shared() {
                        s.cancel.store(true, Ordering::SeqCst);
                    }
                    let _ = KillTimer(hwnd, 7);
                    let _ = DestroyWindow(hwnd);
                    PostQuitMessage(0);
                }
                BTN_PAUSE => {
                    if let Some(s) = get_shared() {
                        if !s.ui.lock().unwrap().done {
                            let p = !s.pause.load(Ordering::SeqCst);
                            s.pause.store(p, Ordering::SeqCst);
                            s.set_paused(p);
                            // подпись меняется сразу (фактическая пауза —
                            // на границе файлов в хуке прогресса)
                            s.ui.lock().unwrap().paused = p;
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                BTN_BG => {
                    if let Some(s) = get_shared() {
                        s.hidden.store(true, Ordering::SeqCst);
                    }
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Прямоугольники кнопок (клиентские координаты при k=1).
fn button_rects(w: i32, h: i32, k: f32) -> [(i32, RECT); 3] {
    let bs = |x: f32, y: f32, bw: f32, bh: f32| RECT {
        left: (x * k) as i32,
        top: (y * k) as i32,
        right: ((x + bw) * k) as i32,
        bottom: ((y + bh) * k) as i32,
    };
    let y = h as f32 - 46.0 * k;
    let wf = w as f32;
    [
        (BTN_BG, bs(24.0, y, 180.0, 38.0)),
        (BTN_PAUSE, bs(wf - 24.0 - 100.0 * 2.0 - 10.0, y, 100.0, 38.0)),
        (BTN_CANCEL, bs(wf - 24.0 - 100.0, y, 100.0, 38.0)),
    ]
}

fn hit_button(x: i32, y: i32, k: f32) -> i32 {
    let (w, h) = *LAST_WH.lock().unwrap();
    if w == 0 {
        return 0;
    }
    for (id, r) in button_rects(w, h, k) {
        if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
            return id;
        }
    }
    0
}

fn paint(rc: &RECT, hdc: windows::Win32::Graphics::Gdi::HDC, k: f32) {
    unsafe {
        let Some(shared) = get_shared() else { return };
        let Some(meta) = META.lock().unwrap().clone() else { return };
        let snap = shared.snapshot();
        let percent = shared.percent();
        let w = rc.right as f32;
        let _h = rc.bottom as f32;
        *LAST_WH.lock().unwrap() = (rc.right, rc.bottom);

        // фон
        let bg = CreateSolidBrush(col(c_bg()));
        FillRect(hdc, rc, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));

        // заголовок
        let _ = text(hdc, &meta.header, 24.0 * k, 14.0 * k, w - 48.0 * k, 34.0 * k, c_text(), 17.0, true, DT_LEFT);
        // подзаголовок «файл → путь»
        let _ = text(hdc, &meta.subtitle, 24.0 * k, 44.0 * k, w - 48.0 * k, 20.0 * k, c_faint(), 11.0, false, DT_LEFT);

        // карточка прогресса
        let cx = 24.0 * k;
        let cw = w - 48.0 * k;
        let cy = 70.0 * k;
        let chh = 82.0 * k;
        let card = RECT { left: cx as i32, top: cy as i32, right: (cx + cw) as i32, bottom: (cy + chh) as i32 };
        rr(hdc, &card, 10, c_panel(), Some(c_border()));

        // строка: «Текущий файл: …» и процент
        let file_label = if snap.done {
            snap.stage.clone()
        } else if snap.file.is_empty() {
            "Текущий файл: —".to_string()
        } else {
            format!("Текущий файл: {}", snap.file)
        };
        let _ = text(hdc, &file_label, cx + 14.0 * k, cy + 11.0 * k, cw - 28.0 * k - 68.0 * k, 18.0 * k, c_dim(), 11.0, false, DT_LEFT | DT_END_ELLIPSIS);
        let pct = if snap.done { String::new() } else { format!("{:.0}%", percent) };
        let _ = text(hdc, &pct, cx + cw - 76.0 * k, cy + 10.0 * k, 62.0 * k, 20.0 * k, c_text(), 13.0, true, DT_RIGHT);

        // полоса
        let bx = cx + 14.0 * k;
        let bw = cw - 28.0 * k;
        let by = cy + 40.0 * k;
        let bh = 11.0 * k;
        let track = RECT { left: bx as i32, top: by as i32, right: (bx + bw) as i32, bottom: (by + bh) as i32 };
        rr(hdc, &track, (bh / 2.0) as i32, c_track(), None);
        if percent > 0.0 {
            let fw = bw * (percent / 100.0).clamp(0.0, 1.0);
            gradient_bar(hdc, bx, by, fw, bh, bw, c_cyan(), c_blue());
        }

        // карточки статистики 2×2
        let sy = cy + chh + 10.0 * k;
        let sw = (cw - 10.0 * k) / 2.0;
        let sh = 60.0 * k;
        let gap = 10.0 * k;
        let est = shared.estimate_bytes();
        let el_np = {
            let mut e = LIVE
                .lock()
                .unwrap()
                .as_ref()
                .map(|l| l.start.elapsed())
                .unwrap_or_default();
            if let Some(t) = &*shared.paused_at.lock().unwrap() {
                e -= t.elapsed();
            }
            (e - *shared.paused_total.lock().unwrap()).as_secs_f64()
        };
        let speed = if el_np > 0.5 { est / 1_048_576.0 / el_np } else { 0.0 };

        let mut v_done = if snap.bytes_total > 0 {
            format!("{} / {} МБ", fmt_mb(est as u64), fmt_mb(snap.bytes_total))
        } else if snap.entries_total > 0 {
            format!("{} / {} файлов", snap.entries_done, snap.entries_total)
        } else {
            "—".to_string()
        };
        if snap.done {
            v_done = if snap.bytes_total > 0 {
                format!("{} МБ", fmt_mb(snap.bytes_total))
            } else if snap.entries_total > 0 {
                format!("{} файлов", snap.entries_total)
            } else {
                v_done
            };
        }
        let v_speed = if snap.done || speed <= 0.0 {
            "—".to_string()
        } else {
            format!("{} МБ/с", fmt_speed(speed))
        };
        let v_elapsed = fmt_mmss(shared.elapsed_secs());
        let v_eta = if snap.done {
            "—".to_string()
        } else if speed > 0.0 && percent > 0.0 && percent < 100.0 && snap.bytes_total > 0 {
            let remain = (snap.bytes_total as f64 - est).max(0.0);
            let eta = (remain / (speed * 1_048_576.0)).ceil() as u64;
            format!("~{}", fmt_mmss(eta))
        } else {
            "—".to_string()
        };

        stat_card(hdc, cx, sy, sw, sh, k, "Обработано", &v_done);
        stat_card(hdc, cx + sw + gap, sy, sw, sh, k, "Скорость", &v_speed);
        stat_card(hdc, cx, sy + sh + gap, sw, sh, k, "Прошло", &v_elapsed);
        stat_card(hdc, cx + sw + gap, sy + sh + gap, sw, sh, k, "Осталось", &v_eta);

        // кнопки
        let paused = snap.paused;
        for (id, r) in button_rects(rc.right, rc.bottom, k) {
            let hover = HOVER.load(Ordering::SeqCst) == id && !snap.done;
            let (label, fill) = match id {
                BTN_BG => ("В фоновый режим", if hover { c_hover() } else { c_panel() }),
                BTN_PAUSE => {
                    if snap.done {
                        continue;
                    }
                    (
                        if paused { "Продолжить" } else { "Пауза" },
                        if paused || hover { c_hover() } else { c_panel() },
                    )
                }
                BTN_CANCEL => ("Отмена", if hover { c_hover() } else { c_panel() }),
                _ => continue,
            };
            rr(hdc, &r, 8, fill, Some(c_border()));
            let _ = text(
                hdc,
                label,
                r.left as f32,
                r.top as f32,
                (r.right - r.left) as f32,
                (r.bottom - r.top) as f32,
                c_text(),
                12.0,
                false,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
    }
}

fn fmt_speed(mbps: f64) -> String {
    let s = if mbps >= 100.0 {
        format!("{:.0}", mbps)
    } else {
        format!("{:.1}", mbps)
    };
    s.replace('.', ",")
}

fn stat_card(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    k: f32,
    label: &str,
    value: &str,
) {
    {
        let r = RECT {
            left: x as i32,
            top: y as i32,
            right: (x + w) as i32,
            bottom: (y + h) as i32,
        };
        rr(hdc, &r, 10, c_field(), Some(c_border()));
        let _ = text(hdc, label, x + 12.0 * k, y + 8.0 * k, w - 24.0 * k, 18.0 * k, c_faint(), 10.5, false, DT_LEFT);
        let _ = text(hdc, value, x + 12.0 * k, y + 24.0 * k, w - 24.0 * k, 28.0 * k, c_text(), 14.0, true, DT_LEFT | DT_END_ELLIPSIS);
    }
}

/// Градиентная полоса: слева направо from → to. Заливка обрезается
/// скруглённым регионом всего трека — раньше квадратная заливка торчала
/// из скруглённой дорожки (визуально «дешёвый» тестовый вид).
fn gradient_bar(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    track_w: f32,
    from: u32,
    to: u32,
) {
    unsafe {
        use windows::Win32::Graphics::Gdi::{CreateRoundRectRgn, SelectClipRgn, HRGN};
        // скруглённый клип по всей дорожке (радиус = половина высоты)
        let rgn: HRGN = CreateRoundRectRgn(
            x as i32,
            y as i32,
            (x + track_w) as i32,
            (y + h) as i32,
            h as i32,
            h as i32,
        );
        if !rgn.is_invalid() {
            let _ = SelectClipRgn(hdc, rgn);
        }
        let steps = 48.max((w / 4.0) as i32);
        let step_w = w / steps as f32;
        for i in 0..steps {
            let t = i as f32 / (steps - 1).max(1) as f32;
            let mix = |a: u32, b: u32| -> u32 {
                let (ar, ag, ab) = (a >> 16, (a >> 8) & 0xFF, a & 0xFF);
                let (br, bg_, bb) = (b >> 16, (b >> 8) & 0xFF, b & 0xFF);
                let m = |av: u32, bv: u32| (av as f32 * (1.0 - t) + bv as f32 * t) as u32;
                (m(ar, br) << 16) | (m(ag, bg_) << 8) | m(ab, bb)
            };
            let brush = CreateSolidBrush(col(mix(from, to)));
            let r = RECT {
                left: (x + step_w * i as f32) as i32,
                top: y as i32,
                right: (x + step_w * (i as f32 + 1.0)) as i32,
                bottom: (y + h) as i32,
            };
            FillRect(hdc, &r, brush);
            let _ = DeleteObject(HGDIOBJ(brush.0));
        }
        if !rgn.is_invalid() {
            // сброс клипа и освобождение региона
            let _ = SelectClipRgn(hdc, None);
            let _ = DeleteObject(HGDIOBJ(rgn.0));
        }
    }
}

/// Скруглённый прямоугольник с заливкой и рамкой.
pub(crate) fn rr(hdc: windows::Win32::Graphics::Gdi::HDC, r: &RECT, radius: i32, fill: u32, border: Option<u32>) {
    unsafe {
        use windows::Win32::Graphics::Gdi::RoundRect;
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
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn text(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    s: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    color: u32,
    size: f32,
    bold: bool,
    fmt: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
) -> i32 {
    unsafe {
        let height = -(size * (GetDpiForSystem() as f32 / 96.0) * 96.0 / 72.0) as i32;
        let weight = if bold { FW_BOLD.0 as i32 } else { FW_NORMAL.0 as i32 };
        let font = CreateFontW(
            height,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            PCWSTR::from_raw(pw("Segoe UI").as_ptr()),
        );
        let old: HGDIOBJ = SelectObject(hdc, HGDIOBJ(font.0));
        SetTextColor(hdc, col(color));
        SetBkMode(hdc, TRANSPARENT);
        let mut w16 = pw(s);
        let mut r = RECT {
            left: x as i32,
            top: y as i32,
            right: (x + w) as i32,
            bottom: (y + h) as i32,
        };
        let n = DrawTextW(hdc, &mut w16, &mut r, fmt | DT_NOPREFIX | DT_END_ELLIPSIS);
        SelectObject(hdc, old);
        let _ = DeleteObject(HGDIOBJ(font.0));
        n
    }
}

// ---------------------------------------------------------------------------
// Раунд 55: запрос пароля для CLI-потока (контекстное меню «Извлечь здесь»
// на зашифрованном архиве). Окно в теме настроек: подпись + EDIT (ES_PASSWORD)
// + «ОК»/«Отмена». Enter/кнопка «ОК» — подтверждение, Esc — отмена.
// ---------------------------------------------------------------------------

const PW_ID_EDIT: i32 = 301;
const PW_ID_OK: i32 = 302;
const PW_ID_CANCEL: i32 = 303;

unsafe extern "system" fn pw_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    const WM_COMMAND: u32 = 0x0111;
    const WM_CTLCOLOREDIT: u32 = 0x0133;
    match msg {
        WM_PAINT => unsafe {
            use windows::Win32::Graphics::Gdi::*;
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let bgb = CreateSolidBrush(col(c_bg()));
            FillRect(hdc, &rc, bgb);
            let _ = DeleteObject(HGDIOBJ(bgb.0));
            // подпись над полем
            let label = PW_LABEL.lock().unwrap().clone();
            if !label.is_empty() {
                text(
                    hdc,
                    &label,
                    20.0,
                    20.0,
                    340.0,
                    40.0,
                    c_dim(),
                    11.0,
                    false,
                    DT_LEFT | DT_END_ELLIPSIS,
                );
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        },
        WM_CTLCOLOREDIT => unsafe {
            use windows::Win32::Graphics::Gdi::{SetBkColor, SetTextColor};
            let hdc = windows::Win32::Graphics::Gdi::HDC(wp.0 as *mut core::ffi::c_void);
            SetTextColor(hdc, col(c_text()));
            SetBkColor(hdc, col(c_field()));
            let brush = CreateSolidBrush(col(c_field()));
            LRESULT(brush.0 as isize)
        },
        WM_COMMAND => {
            let id = (wp.0 & 0xFFFF) as i32;
            if id == PW_ID_OK || id == PW_ID_CANCEL {
                unsafe { pw_finish(hwnd, id == PW_ID_OK) };
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PW_DONE.store(true, Ordering::SeqCst);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// Прочитать поле пароля и закрыть окно (ok — «ОК»/Enter).
unsafe fn pw_finish(hwnd: HWND, ok: bool) {
    if ok {
        // HWND поля ищем по идентификатору
        let edit = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(hwnd, PW_ID_EDIT)
            .unwrap_or_default();
        if !edit.is_invalid() {
            let len = GetWindowTextLengthW(edit);
            let mut buf = vec![0u16; len as usize + 1];
            GetWindowTextW(edit, &mut buf);
            *PW_TEXT.lock().unwrap() = Some(String::from_utf16_lossy(&buf[..len as usize]));
        }
        PW_OK.store(true, Ordering::SeqCst);
    }
    let _ = DestroyWindow(hwnd);
    PostQuitMessage(0);
}

static PW_DONE: AtomicBool = AtomicBool::new(false);
static PW_OK: AtomicBool = AtomicBool::new(false);
static PW_TEXT: Mutex<Option<String>> = Mutex::new(None);
static PW_LABEL: Mutex<String> = Mutex::new(String::new());

/// Спросить пароль (модально). Some — «ОК», None — отмена/Esc.
pub fn prompt_password(title: &str, label: &str) -> Option<String> {
    set_ui_light(!crate::settings::Settings::load().dark_theme);
    PW_DONE.store(false, Ordering::SeqCst);
    PW_OK.store(false, Ordering::SeqCst);
    *PW_TEXT.lock().unwrap() = None;
    *PW_LABEL.lock().unwrap() = label.to_string();

    let module = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }
        .unwrap_or_default();
    let class_name = pw("AuraArcPwPrompt");
    let cursor: HCURSOR = unsafe {
        LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_ARROW)
    }
    .unwrap_or_default();
    let wc = WNDCLASSW {
        style: windows::Win32::UI::WindowsAndMessaging::WNDCLASS_STYLES(0),
        lpfnWndProc: Some(pw_proc),
        hInstance: module.into(),
        hIcon: HICON::default(),
        hCursor: cursor,
        hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(std::ptr::null_mut()),
        lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
        cbClsExtra: 0,
        cbWndExtra: 0,
        lpszMenuName: PCWSTR::null(),
    };
    let _ = unsafe { RegisterClassW(&wc) };

    let k = unsafe { GetDpiForSystem() } as f32 / 96.0;
    let style: WINDOW_STYLE = WS_CAPTION | WS_SYSMENU;
    let ex = WINDOW_EX_STYLE(WS_EX_DLGMODALFRAME.0);
    let mut wr = RECT {
        left: 0,
        top: 0,
        right: (380.0 * k) as i32,
        bottom: (150.0 * k) as i32,
    };
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::AdjustWindowRectEx(
            &mut wr, style, false, ex,
        );
    }
    let title_w = pw(title);
    let hwnd = unsafe {
        CreateWindowExW(
            ex,
            PCWSTR::from_raw(class_name.as_ptr()),
            PCWSTR::from_raw(title_w.as_ptr()),
            style,
            windows::Win32::UI::WindowsAndMessaging::CW_USEDEFAULT,
            windows::Win32::UI::WindowsAndMessaging::CW_USEDEFAULT,
            wr.right - wr.left,
            wr.bottom - wr.top,
            None,
            HMENU::default(),
            windows::Win32::Foundation::HINSTANCE(module.0),
            None,
        )
        .unwrap_or_default()
    };
    if hwnd.is_invalid() {
        return None;
    }
    unsafe {
        // EDIT пароля (themed через WM_CTLCOLOREDIT)
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE(WS_EX_CLIENTEDGE.0),
            PCWSTR::from_raw(pw("EDIT\0").as_ptr()),
            PCWSTR::null(),
            WINDOW_STYLE(
                windows::Win32::UI::WindowsAndMessaging::WS_CHILD.0
                    | windows::Win32::UI::WindowsAndMessaging::WS_VISIBLE.0
                    | windows::Win32::UI::WindowsAndMessaging::WS_TABSTOP.0
                    | windows::Win32::UI::WindowsAndMessaging::ES_PASSWORD as u32
                    | windows::Win32::UI::WindowsAndMessaging::ES_AUTOHSCROLL as u32,
            ),
            (20.0 * k) as i32,
            (58.0 * k) as i32,
            (340.0 * k) as i32,
            (28.0 * k) as i32,
            hwnd,
            HMENU(PW_ID_EDIT as *mut core::ffi::c_void),
            windows::Win32::Foundation::HINSTANCE(module.0),
            None,
        )
        .unwrap_or_default();
        let stock = windows::Win32::Graphics::Gdi::GetStockObject(
            windows::Win32::Graphics::Gdi::DEFAULT_GUI_FONT,
        );
        let _ = SendMessageW(
            edit,
            windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
            WPARAM(stock.0 as usize),
            LPARAM(0),
        );
        // кнопки: native BUTTON — Enter (дефолт) и Esc работают из коробки
        let mk = |label: &str, x: f32, w: f32, id: i32, default: bool| {
            let _ = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR::from_raw(pw("BUTTON\0").as_ptr()),
                PCWSTR::from_raw(pw(&format!("{label}\0")).as_ptr()),
                WINDOW_STYLE(
                    windows::Win32::UI::WindowsAndMessaging::WS_CHILD.0
                        | windows::Win32::UI::WindowsAndMessaging::WS_VISIBLE.0
                        | windows::Win32::UI::WindowsAndMessaging::WS_TABSTOP.0
                        | if default {
                            windows::Win32::UI::WindowsAndMessaging::BS_DEFPUSHBUTTON as u32
                        } else {
                            windows::Win32::UI::WindowsAndMessaging::BS_PUSHBUTTON as u32
                        },
                ),
                (x * k) as i32,
                (100.0 * k) as i32,
                (w * k) as i32,
                (30.0 * k) as i32,
                hwnd,
                HMENU(id as *mut core::ffi::c_void),
                windows::Win32::Foundation::HINSTANCE(module.0),
                None,
            );
        };
        mk("Отмена", 20.0, 100.0, PW_ID_CANCEL, false);
        mk("ОК", 260.0, 100.0, PW_ID_OK, true);
        let _ = SendMessageW(edit, windows::Win32::UI::WindowsAndMessaging::WM_SETFONT, WPARAM(stock.0 as usize), LPARAM(0));
        // фокус в поле
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(edit);

        let dark: u32 = !ui_is_light() as u32;
        let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const u32 as *const core::ffi::c_void,
            4,
        );
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        // IsDialogMessage: Tab/Enter/Esc работают как в диалоге
        loop {
            let mut msg = std::mem::zeroed();
            let got = GetMessageW(&mut msg, None, 0, 0);
            if got.0 <= 0 {
                break;
            }
            if windows::Win32::UI::WindowsAndMessaging::IsDialogMessageW(hwnd, &msg).as_bool() {
                continue;
            }
            let _ = TranslateMessage(&msg);
            let _ = DispatchMessageW(&msg);
        }
    }
    if PW_OK.load(Ordering::SeqCst) {
        PW_TEXT.lock().unwrap().take()
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Тесты политики очистки при отмене (раунд 51: P0 — отмена удаляла папку
// назначения целиком вместе с архивом и прежними файлами пользователя)
// ---------------------------------------------------------------------------
#[cfg(test)]
mod cancel_cleanup_tests {
    use super::*;
    use std::collections::HashSet;

    fn tmp(tag: &str) -> PathBuf {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let d = std::env::temp_dir().join(format!("AuraArcCancelTest-{tag}-{}-{ms}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn cleanup_keeps_preexisting_and_deletes_created() {
        let d = tmp("keep");
        // «прежние» файлы пользователя (архив рядом с распаковкой и пр.)
        std::fs::write(d.join("my.aura"), b"archive").unwrap();
        std::fs::write(d.join("user.txt"), b"important").unwrap();
        std::fs::create_dir_all(d.join("old/nested")).unwrap();
        std::fs::write(d.join("old/nested/data.bin"), b"old").unwrap();

        let keep: HashSet<PathBuf> = snapshot_dest(&d);
        // my.aura, user.txt, old, old/nested, old/nested/data.bin
        assert_eq!(keep.len(), 5, "снапшот: 3 файла + 2 каталога");

        // «операция» создала новые файлы и каталоги
        std::fs::create_dir_all(d.join("new/sub")).unwrap();
        std::fs::write(d.join("new/sub/partial.bin"), b"partial").unwrap();
        std::fs::write(d.join("partial2.bin"), b"x").unwrap();

        let plan = CancelCleanup::Dest {
            dir: d.clone(),
            keep: Arc::new(keep),
        };
        run_cleanup(&plan);

        // прежнее — на месте, созданное — удалено
        assert!(d.join("my.aura").exists(), "архив должен уцелеть");
        assert!(d.join("user.txt").exists(), "файлы пользователя должны уцелеть");
        assert!(d.join("old/nested/data.bin").exists(), "вложенное прежнее должно уцелеть");
        assert!(!d.join("partial2.bin").exists(), "созданный файл должен быть удалён");
        assert!(!d.join("new").exists(), "созданный каталог должен быть удалён");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cleanup_deletes_partial_overwrite_inside_kept_dir() {
        let d = tmp("partial_dir");
        std::fs::create_dir_all(d.join("docs")).unwrap();
        std::fs::write(d.join("docs/note.txt"), b"keep me").unwrap();

        let keep: HashSet<PathBuf> = snapshot_dest(&d);
        // операция создала новый файл внутри существующего каталога
        std::fs::write(d.join("docs/extracted.txt"), b"new").unwrap();

        run_cleanup(&CancelCleanup::Dest {
            dir: d.clone(),
            keep: Arc::new(keep),
        });

        assert!(d.join("docs/note.txt").exists(), "каталог из снапшота не должен удаляться");
        assert!(!d.join("docs/extracted.txt").exists(), "созданное в существующем каталоге удаляется");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn files_plan_removes_partial_output() {
        let d = tmp("files");
        let out = d.join("out.aura");
        std::fs::write(&out, b"partial").unwrap();
        run_cleanup(&CancelCleanup::Files(vec![out.clone()]));
        assert!(!out.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn none_plan_is_noop() {
        let d = tmp("noop");
        std::fs::write(d.join("x.txt"), b"y").unwrap();
        run_cleanup(&CancelCleanup::None);
        assert!(d.join("x.txt").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod progress_estimate_tests {
    use super::*;
    use std::time::Duration;

    fn progress(file: &str, bytes_done: u64, file_size: u64, done: bool) -> ProgressInfo {
        ProgressInfo {
            file: file.into(),
            stage: "Упаковка".into(),
            index: 0,
            bytes_done,
            file_size: Some(file_size),
            done,
        }
    }

    #[test]
    fn partial_updates_for_same_file_keep_estimation_clock() {
        let shared = Shared::new(true);
        shared.ui.lock().unwrap().bytes_total = 64 * 1024 * 1024;

        shared.apply_progress(&progress("Game.ucas", 0, 4 * 1024 * 1024, false));
        let anchor = std::time::Instant::now() - Duration::from_secs(2);
        *shared.cur_start.lock().unwrap() = anchor;
        let before = shared.estimate_bytes();

        // HYBR emits cumulative partial offsets as `.ucas` is read. An update
        // must not restart the per-file interpolation at zero every few MiB.
        shared.apply_progress(&progress("Game.ucas", 0, 8 * 1024 * 1024, false));

        assert_eq!(*shared.cur_start.lock().unwrap(), anchor);
        assert!(
            shared.estimate_bytes() >= before,
            "same-file partial progress regressed"
        );
    }

    #[test]
    fn new_file_starts_a_fresh_estimation_clock_after_completed_bytes() {
        let shared = Shared::new(true);
        shared.ui.lock().unwrap().bytes_total = 64 * 1024 * 1024;

        shared.apply_progress(&progress("Game.ucas", 0, 8 * 1024 * 1024, false));
        let old_anchor = std::time::Instant::now() - Duration::from_secs(10);
        *shared.cur_start.lock().unwrap() = old_anchor;
        shared.apply_progress(&progress(
            "Game.ucas",
            8 * 1024 * 1024,
            8 * 1024 * 1024,
            true,
        ));
        shared.apply_progress(&progress(
            "Game.pak",
            8 * 1024 * 1024,
            4 * 1024 * 1024,
            false,
        ));

        assert!(*shared.cur_start.lock().unwrap() > old_anchor);
        assert!(shared.estimate_bytes() >= (8 * 1024 * 1024) as f64);
    }
}
