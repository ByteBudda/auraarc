//! Статус и системные операции для прогресса архивации.
//! Окна операций приложения и контекстного меню используют GPUI-view из
//! `progress_window.rs`; старое Win32-окно оставлено только как fallback.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{
    px, size, App, AppContext as _, Bounds, Context, Entity, Window, WindowBounds,
    WindowDecorations, WindowOptions,
};
use gpui_component::init as init_ui;
use gpui_kit_assets::AllAssets;
use gpui_platform::application;
#[cfg(windows)]
use windows::core::PCWSTR;
#[cfg(windows)]
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
#[cfg(windows)]
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
};
#[cfg(windows)]
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
    FillRect, InvalidateRect, SelectObject, SetBkMode, SetTextColor, DT_CENTER, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FW_BOLD, FW_NORMAL, HGDIOBJ,
    PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
#[cfg(windows)]
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
#[cfg(windows)]
use windows::Win32::UI::HiDpi::GetDpiForSystem;
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowTextLengthW, GetWindowTextW, KillTimer, LoadCursorW, MessageBoxW, PostQuitMessage,
    RegisterClassW, SendMessageW, SetForegroundWindow, SetTimer, ShowWindow, TranslateMessage,
    HCURSOR, HICON, HMENU, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND,
    MB_YESNO, SW_HIDE, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_TIMER, WNDCLASSW, WS_CAPTION, WS_EX_APPWINDOW,
    WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_MINIMIZEBOX, WS_SYSMENU,
};

use aura_arc::progress::{ProgressHandler, ProgressInfo};

use crate::progress_window::ProgressView;
use crate::startup;

// Палитра (как в SFX-установщике). Раунд 54: светлая тема — цвета
// выбираются функциями по настройке (UI_LIGHT ставится перед созданием
// окна: Win32-окна сжатия/распаковки больше не игнорируют светлую тему).
#[cfg(windows)]
static UI_LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Выбрать тему Win32-окон: true — светлая (settings.dark_theme == false).
#[cfg(windows)]
pub(crate) fn set_ui_light(light: bool) {
    UI_LIGHT.store(light, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(windows)]
pub(crate) fn ui_is_light() -> bool {
    UI_LIGHT.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(windows)]
pub(crate) fn c_bg() -> u32 {
    if ui_is_light() {
        0xEFF3FA
    } else {
        0x0A1120
    }
}
#[cfg(windows)]
pub(crate) fn c_panel() -> u32 {
    if ui_is_light() {
        0xFFFFFF
    } else {
        0x101B30
    }
}
#[cfg(windows)]
pub(crate) fn c_field() -> u32 {
    if ui_is_light() {
        0xF7F9FD
    } else {
        0x0D1729
    }
}
/// Раунд 58 (73), аудит: отравленный мьютекс не должен ронять
/// операцию — данные после паники держателя обычно целы, продолжаем
/// с реальным содержимым (unwrap_or_else into_inner).
pub(crate) trait LockRecover {
    type Guard<'a>
    where
        Self: 'a;
    fn lock_recover(&self) -> Self::Guard<'_>;
}

impl<T> LockRecover for std::sync::Mutex<T> {
    type Guard<'a>
        = std::sync::MutexGuard<'a, T>
    where
        T: 'a;
    fn lock_recover(&self) -> Self::Guard<'_> {
        self.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(windows)]
pub(crate) fn c_hover() -> u32 {
    if ui_is_light() {
        0xDCE6F4
    } else {
        0x1A2745
    }
}
#[cfg(windows)]
pub(crate) fn c_border() -> u32 {
    if ui_is_light() {
        0xC7D3E6
    } else {
        0x223452
    }
}
#[cfg(windows)]
pub(crate) fn c_text() -> u32 {
    if ui_is_light() {
        0x1A2438
    } else {
        0xECF3FF
    }
}
#[cfg(windows)]
pub(crate) fn c_dim() -> u32 {
    if ui_is_light() {
        0x3D4C6E
    } else {
        0xB9C6E0
    }
}
#[cfg(windows)]
pub(crate) fn c_faint() -> u32 {
    if ui_is_light() {
        0x556180
    } else {
        0x8291B5
    }
}
#[cfg(windows)]
pub(crate) fn c_cyan() -> u32 {
    if ui_is_light() {
        0x0A6E97
    } else {
        0x38C8F8
    }
}
#[cfg(windows)]
pub(crate) fn c_blue() -> u32 {
    if ui_is_light() {
        0x1D5FBF
    } else {
        0x2E7CF6
    }
}
#[cfg(windows)]
pub(crate) fn c_track() -> u32 {
    if ui_is_light() {
        0xD3DCE9
    } else {
        0x1B2743
    }
}

#[cfg(windows)]
pub(crate) fn col(c: u32) -> COLORREF {
    COLORREF(((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF))
}

#[cfg(windows)]
pub(crate) fn pw(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// Кнопки (клиентские координаты, масштаб применяется при отрисовке)
#[cfg(windows)]
const BTN_BG: i32 = 103; // «В фоновый режим»
#[cfg(windows)]
const BTN_PAUSE: i32 = 102;
#[cfg(windows)]
const BTN_CANCEL: i32 = 101;

/// Снимок для отрисовки.
#[derive(Clone, Default)]
pub(crate) struct UiState {
    pub(crate) stage: String,
    pub(crate) file: String,
    pub(crate) bytes_done: u64,
    pub(crate) bytes_total: u64,
    pub(crate) file_size: Option<u64>,
    pub(crate) file_bytes_done: u64,
    pub(crate) file_done: bool,
    pub(crate) entries_done: u64,
    pub(crate) entries_total: u64,
    /// Вся операция завершилась, не только текущая запись.
    pub(crate) done: bool,
    pub(crate) paused: bool,
}

/// Политика очистки при отмене операции.
///
/// Раунд 51: раньше все потоки извлечения передавали сам каталог
/// назначения, и отмена делала remove_dir_all — сносила папку вместе с
/// самим архивом и прежними файлами пользователя. Теперь извлечение
/// передаёт снапшот существовавших путей: удаляются только файлы и
/// каталоги, СОЗДАННЫЕ операцией (см. delete_untracked).
#[derive(Clone)]
pub struct FileReplacement {
    pub target: PathBuf,
    pub backup: PathBuf,
    pub had_original: bool,
}

#[derive(Clone)]
pub enum CancelCleanup {
    /// Ничего не удалять (например, проверка во временном каталоге).
    None,
    /// Явный список частичных файлов/папок.
    Files(Vec<PathBuf>),
    /// Файлы, созданные рядом с результатом; при отмене удаляются, а
    /// исходные файлы из backup восстанавливаются.
    ReplaceFiles {
        temporary: Vec<PathBuf>,
        replacements: Vec<FileReplacement>,
    },
    /// Извлечение: каталог назначения; `keep` — пути, существовавшие
    /// до операции (относительные), они не удаляются никогда;
    /// `targets` — целевые пути операции относительно `dir`: очистка при
    /// отмене ограничена ими (и их каталогами-предками), чужие деревья в
    /// `dir` не обходятся и не трогаются. Пустой `targets` — прежний
    /// журнальный режим (CLI с пустым свежим каталогом).
    /// `journal` — имена записей, которые ОПЕРАЦИЯ фактически писала
    /// (из обработчика прогресса): при отмене удаляются только
    /// неизменянные И созданные нами — файлы параллельных операций
    /// (аудит A-1) не удаляются.
    Dest {
        dir: PathBuf,
        keep: Arc<std::collections::HashSet<PathBuf>>,
        targets: Arc<std::collections::HashSet<PathBuf>>,
        journal: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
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
    // Раунд 58 (43): аудит A-2 — junction/symlink НЕ разворачиваются
    // (symlink_metadata + reparse-атрибут, is_symlink() не ловит junction),
    // глубина ограничена — junction-петля (Steam-библиотеки) роняла
    // приложение переполнением стека до начала распаковки.
    const SNAP_MAX_DEPTH: u32 = 64;
    fn walk(base: &Path, cur: &Path, depth: u32, out: &mut std::collections::HashSet<PathBuf>) {
        if depth > SNAP_MAX_DEPTH {
            return;
        }
        let Ok(rd) = std::fs::read_dir(cur) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(rel) = p.strip_prefix(base) else {
                continue;
            };
            out.insert(rel.to_path_buf());
            if !crate::ops::is_reparse(&p) && p.is_dir() {
                walk(base, &p, depth + 1, out);
            }
        }
    }
    walk(dir, dir, 0, &mut out);
    out
}

/// Точечный `keep` для Dest-очистки: существовавшие до операции целевые
/// пути извлечения и их каталоги-предки. Заменяет полный обход дерева
/// назначения (`snapshot_dest`): стоимость O(целевые пути) со статом на
/// компонент, а не O(всё дерево). Семантика очистки та же: журнал
/// операции содержит ровно целевые пути, а нецелевые существующие файлы
/// журнал не совпадает и при отмене не трогается в обоих вариантах.
pub fn dest_keep(dir: &Path, targets: &[PathBuf]) -> std::collections::HashSet<PathBuf> {
    let mut out = std::collections::HashSet::new();
    for rel in targets {
        let mut cur = PathBuf::new();
        for comp in rel.components() {
            cur.push(comp.as_os_str());
            if std::fs::symlink_metadata(dir.join(&cur)).is_ok() {
                out.insert(cur.clone());
            }
        }
    }
    out
}

/// Раунд 58 (43): аудит A-1 — журнал записей операции: индекс по полному
/// имени (win-нормализованному) и по листу имени (плоский режим).
struct JournalIndex {
    paths: std::collections::HashSet<String>,
    leaves: std::collections::HashSet<String>,
    /// журнал не пуст → правило «удалять только созданные нами» активно
    active: bool,
}

impl JournalIndex {
    fn build(journal: &std::collections::HashSet<String>) -> Self {
        let mut leaves = std::collections::HashSet::new();
        for e in journal {
            if let Some(l) = e.rsplit(['/', '\\']).next() {
                if !l.is_empty() {
                    leaves.insert(l.to_string());
                }
            }
        }
        Self {
            paths: journal.clone(),
            leaves,
            active: !journal.is_empty(),
        }
    }

    fn contains(&self, rel: &std::path::Path, is_file: bool) -> bool {
        let norm = rel.to_string_lossy().replace('/', "\\");
        if self.paths.contains(&norm) {
            return true;
        }
        // плоский режим: на диске записывается лист имени архива;
        // сравнение по листу только для файлов, чтобы не зацепить каталоги
        is_file
            && rel
                .file_name()
                .map(|l| self.leaves.contains(&*l.to_string_lossy()))
                .unwrap_or(false)
    }
}

/// Индекс целевых путей операции: сами пути и их каталоги-предки.
/// Активен, только если список целей непуст; тогда очистка ограничена
/// целями — посторонние поддеревья каталога назначения не трогаются
/// (точечный `keep` их не покрывает, а совпадение листа журнала могло бы
/// задеть одноимённые чужие файлы).
struct TargetIndex {
    paths: std::collections::HashSet<PathBuf>,
    ancestors: std::collections::HashSet<PathBuf>,
    active: bool,
}

impl TargetIndex {
    fn build(targets: &std::collections::HashSet<PathBuf>) -> Self {
        let mut ancestors = std::collections::HashSet::new();
        for t in targets {
            let mut cur = PathBuf::new();
            let comps: Vec<&std::ffi::OsStr> = t.components().map(|c| c.as_os_str()).collect();
            for comp in comps.iter().take(comps.len().saturating_sub(1)) {
                cur.push(comp);
                ancestors.insert(cur.clone());
            }
        }
        Self {
            paths: targets.clone(),
            ancestors,
            active: !targets.is_empty(),
        }
    }

    fn in_scope(&self, rel: &Path) -> bool {
        self.paths.contains(rel) || self.ancestors.contains(rel)
    }
}

/// Удалить в каталоге только то, чего не было в снапшоте (созданное
/// операцией). Каталоги удаляются снизу вверх и только пустые.
/// Раунд 58 (43): аудит A-1 — при активном журнале удаляются ТОЛЬКО файлы
/// из журнала (созданные нами); файлы параллельных операций не трогаем.
/// Пустой журнал = «ничего не писали» → файлы не удаляются вовсе.
fn delete_untracked(
    base: &Path,
    dir: &Path,
    depth: u32,
    keep: &std::collections::HashSet<PathBuf>,
    journal: &JournalIndex,
    targets: &TargetIndex,
) {
    // Раунд 58 (43): аудит A-2 — junction/symlink удаляются как записи
    // (remove_file/remove_dir на самой точке), внутрь не заходим;
    // глубина ограничена.
    const DEL_MAX_DEPTH: u32 = 64;
    if depth > DEL_MAX_DEPTH {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(rel) = p.strip_prefix(base) else {
            continue;
        };
        let reparse = crate::ops::is_reparse(&p);
        if keep.contains(rel) {
            // прежний каталог не удаляем, но обходим вглубь: внутри могли
            // появиться созданные операцией файлы
            if !reparse && p.is_dir() {
                delete_untracked(base, &p, depth + 1, keep, journal, targets);
            }
            continue;
        }
        if reparse {
            // junction/symlink: снести саму точку, содержимое не трогать.
            // При активных целях — только свои целевые пути: чужую точку
            // точечный keep не покрывает, а снос был бы потерей данных.
            if targets.active && !(targets.paths.contains(rel) && journal.contains(rel, false)) {
                continue;
            }
            let _ = if p.is_dir() {
                std::fs::remove_dir(&p)
            } else {
                std::fs::remove_file(&p)
            };
        } else if p.is_dir() {
            // Каталог вне области операции не обходим и не удаляем: внутри
            // могут лежать одноимённые чужие файлы (совпадение листа
            // журнала при плоском режиме).
            if targets.active && !targets.in_scope(rel) {
                continue;
            }
            delete_untracked(base, &p, depth + 1, keep, journal, targets);
            let _ = std::fs::remove_dir(&p);
        } else if !journal.active
            || !(if targets.active {
                targets.paths.contains(rel) && journal.contains(rel, true)
            } else {
                journal.contains(rel, true)
            })
        {
            // Раунд 58 (43): аудит A-1 — файл не из журнала операции:
            // либо журнал пуст (ничего не писали), либо это файл
            // параллельной операции — не трогаем
            continue;
        } else {
            let _ = std::fs::remove_file(&p);
        }
    }
}

fn remove_owned_path(path: &Path) {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return;
    };
    if metadata.file_type().is_dir() {
        let _ = std::fs::remove_dir_all(path);
    } else {
        let _ = std::fs::remove_file(path);
    }
}

/// Выполнить политику очистки.
fn run_cleanup(plan: &CancelCleanup) {
    match plan {
        CancelCleanup::None => {}
        CancelCleanup::Files(files) => {
            for path in files {
                remove_owned_path(path);
            }
        }
        CancelCleanup::ReplaceFiles {
            temporary,
            replacements,
        } => {
            for replacement in replacements.iter().rev() {
                if replacement.backup.exists() {
                    remove_owned_path(&replacement.target);
                    let _ = std::fs::rename(&replacement.backup, &replacement.target);
                } else if !replacement.had_original {
                    remove_owned_path(&replacement.target);
                }
            }
            for path in temporary {
                remove_owned_path(path);
            }
        }
        CancelCleanup::Dest {
            dir,
            keep,
            targets,
            journal,
        } => {
            let index = JournalIndex::build(&journal.lock_recover());
            let target_index = TargetIndex::build(targets);
            delete_untracked(dir, dir, 0, keep, &index, &target_index)
        }
    }
}

/// Прочитать слот и выполнить очистку (идемпотентно).
pub fn run_slot_cleanup(slot: &CancelSlot) {
    let plan = slot.lock_recover().clone();
    run_cleanup(&plan);
}

#[allow(dead_code)] // hover/last_wh читает только Win32-окно прогресса
pub(crate) struct Shared {
    ui: Mutex<UiState>,
    cancel: crate::ops::CancelToken,
    pause: crate::ops::PauseToken,
    hidden: AtomicBool,
    // CLI worker's completion claim is set before publishing the final UI state.
    completion_claimed: AtomicBool,
    paused_at: Mutex<Option<std::time::Instant>>,
    paused_total: Mutex<std::time::Duration>,
    // Время начала текущего файла используется только для старых форматов,
    // которые не отчитываются о байтах внутри записи.
    cur_size: Mutex<u64>,
    cur_file_bytes: Mutex<u64>,
    cur_start: Mutex<std::time::Instant>,
    started: std::time::Instant,
    cleanup: std::sync::Mutex<CancelSlot>,
    gui: bool,
    hover: std::sync::atomic::AtomicI32,
    last_wh: Mutex<(i32, i32)>,
    finished_at: Mutex<Option<std::time::Instant>>,
    /// Время последнего события прогресса: тишина ядра превращается в
    // «Работает…» с пульсом, а не в замерший экран.
    last_event_at: Mutex<Option<std::time::Instant>>,
    // Раунд 58 (43): журнал записей текущей операции Dest (аудит A-1);
    // заполняется обработчиком прогресса, читается очисткой отмены.
    journal: std::sync::Mutex<Arc<std::sync::Mutex<std::collections::HashSet<String>>>>,
}

impl Shared {
    /// Время работы без периодов паузы.
    pub(crate) fn elapsed(&self) -> std::time::Duration {
        let mut elapsed = if self.gui {
            self.started.elapsed()
        } else {
            LIVE.lock_recover()
                .as_ref()
                .map(|live| live.start.elapsed())
                .unwrap_or_default()
        };
        if let Some(paused_at) = &*self.paused_at.lock_recover() {
            elapsed = elapsed.saturating_sub(paused_at.elapsed());
        }
        elapsed.saturating_sub(*self.paused_total.lock_recover())
    }

    pub(crate) fn elapsed_secs(&self) -> u64 {
        self.elapsed().as_secs()
    }

    fn set_paused(&self, paused: bool) {
        let mut at = self.paused_at.lock_recover();
        if paused {
            *at = Some(std::time::Instant::now());
        } else if let Some(started) = at.take() {
            *self.paused_total.lock_recover() += started.elapsed();
        }
    }

    fn with_tokens(
        gui: bool,
        cancel: crate::ops::CancelToken,
        pause: crate::ops::PauseToken,
    ) -> Arc<Self> {
        Arc::new(Self {
            ui: Mutex::new(UiState::default()),
            cancel,
            pause,
            hidden: AtomicBool::new(false),
            completion_claimed: AtomicBool::new(false),
            paused_at: Mutex::new(None),
            paused_total: Mutex::new(std::time::Duration::ZERO),
            cur_size: Mutex::new(0),
            cur_file_bytes: Mutex::new(0),
            cur_start: Mutex::new(std::time::Instant::now()),
            started: std::time::Instant::now(),
            journal: std::sync::Mutex::new(Arc::new(std::sync::Mutex::new(
                std::collections::HashSet::new(),
            ))),
            cleanup: std::sync::Mutex::new(new_cancel_slot()),
            gui,
            hover: std::sync::atomic::AtomicI32::new(0),
            last_wh: Mutex::new((0, 0)),
            finished_at: Mutex::new(None),
            // Операция стартует без события: через QUIET_AFTER это должно
            // выглядеть как «Работает…», а не как вечное «Прошло».
            last_event_at: Mutex::new(Some(std::time::Instant::now())),
        })
    }

    fn new(gui: bool) -> Arc<Self> {
        Self::with_tokens(
            gui,
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        )
    }

    pub(crate) fn snapshot(&self) -> UiState {
        self.ui.lock_recover().clone()
    }

    /// Тишина ядра: сколько прошло с последнего события прогресса.
    /// После завершения операции тишина не важна — возвращается ноль.
    pub(crate) fn quiet(&self) -> std::time::Duration {
        if self.snapshot().done {
            return std::time::Duration::ZERO;
        }
        self.last_event_at
            .lock_recover()
            .map(|at| at.elapsed())
            .unwrap_or_default()
    }

    /// Честный статус операции для любого представления: этап + прогресс +
    /// тишина ядра. Чистый расчёт — см. [`crate::op_status`].
    pub(crate) fn status(&self) -> crate::op_status::OperationStatus {
        let snapshot = self.snapshot();
        let input = crate::op_status::StatusInput {
            stage: &snapshot.stage,
            file: &snapshot.file,
            file_bytes_done: snapshot.file_bytes_done,
            file_size: snapshot.file_size,
            file_done: snapshot.file_done,
            entries_done: snapshot.entries_done,
            entries_total: snapshot.entries_total,
            bytes_done: snapshot.bytes_done,
            bytes_total: snapshot.bytes_total,
            done: snapshot.done,
            cancelling: self.cancel.load(Ordering::SeqCst),
            paused: snapshot.paused || self.pause.load(Ordering::SeqCst),
            quiet: if snapshot.done {
                std::time::Duration::ZERO
            } else {
                self.quiet()
            },
        };
        crate::op_status::OperationStatus::evaluate(&input)
    }

    /// Раунд 58 (43): подменить журнал операции (из плана очистки Dest).
    pub(crate) fn set_journal(&self, j: Arc<std::sync::Mutex<std::collections::HashSet<String>>>) {
        *self.journal.lock_recover() = j;
    }

    /// Записать имя записи в журнал операции (win-нормализация).
    fn journal_entry(&self, file: &str) {
        if !file.is_empty() {
            self.journal
                .lock_recover()
                .lock_recover()
                .insert(file.replace('/', "\\"));
        }
    }

    /// Применить независимое событие прогресса текущей операции.
    fn apply_progress(&self, info: &ProgressInfo) {
        let new_file = {
            let mut ui = self.ui.lock_recover();
            let new_file = ui.file != info.file;
            ui.stage = info.stage.clone();
            ui.file = info.file.clone();
            ui.bytes_done = info.bytes_done;
            ui.file_size = info.file_size;
            ui.file_bytes_done = info.file_bytes_done;
            ui.file_done = info.done;
            ui.entries_done = info.index;
            new_file
        };
        if new_file {
            *self.cur_start.lock_recover() = std::time::Instant::now();
        }
        *self.cur_size.lock_recover() = info.file_size.unwrap_or(0);
        *self.cur_file_bytes.lock_recover() = info.file_bytes_done;
        *self.last_event_at.lock_recover() = Some(std::time::Instant::now());
    }

    fn apply_message(&self, message: &crate::ops::ProgressMsg) {
        self.apply_progress(&ProgressInfo {
            file: message.file.clone(),
            stage: message.stage.clone(),
            index: message.index,
            bytes_done: message.bytes_done,
            file_size: message.file_size,
            file_bytes_done: message.file_bytes_done,
            done: message.done,
        });
        let mut ui = self.ui.lock_recover();
        if let Some(total) = message.bytes_total {
            ui.bytes_total = total;
        }
        if let Some(total) = message.entries_total {
            ui.entries_total = total;
        }
    }

    /// Оценка общего объёма: завершённые файлы плюс фактически обработанная
    /// часть текущего. Остаток интерполируется лишь для форматов без offset.
    pub(crate) fn estimate_bytes(&self) -> f64 {
        let snap = self.snapshot();
        if snap.done {
            return snap.bytes_done.max(snap.bytes_total) as f64;
        }
        let mut estimate = snap.bytes_done as f64;
        if !snap.file_done {
            let size = snap.file_size.unwrap_or(*self.cur_size.lock_recover());
            if size > 0 {
                let actual = snap.file_bytes_done.min(size);
                let missing = size.saturating_sub(actual);
                let elapsed = self.cur_start.lock_recover().elapsed().as_secs_f64();
                let fallback = (elapsed / (elapsed + 3.0)) * 0.8;
                estimate += actual as f64 + missing as f64 * fallback;
            }
        }
        if snap.bytes_total > 0 {
            estimate.min(snap.bytes_total as f64 * 0.99)
        } else {
            estimate
        }
    }

    /// Доля общей шкалы 0..=100. Во время записи архива, сброса на диск и
    /// замены файла честной доли нет — такие фазы рисуются как indeterminate
    /// (`OperationStatus::overall`), и здесь возвращается 0.
    #[cfg_attr(not(windows), allow(dead_code))] // читает только Win32-paint
    pub(crate) fn percent(&self) -> f32 {
        match self.status().overall {
            crate::op_status::BarMode::Fill(value) => value.clamp(0.0, 100.0),
            crate::op_status::BarMode::Indeterminate => 0.0,
        }
    }

    pub(crate) fn can_close(&self) -> bool {
        if !self.snapshot().done {
            return false;
        }
        // Раунд 58 (79), жалоба: «сохранение в разы дольше других
        // архиваторов». Окно CLI-операций (контекстное меню) держало
        // «Готово» ровно 3 секунды ПОСЛЕ конца работы (42 мс на мелких
        // файлах) — выглядело как медленное сохранение. CLI закрываем
        // сразу; 3-секундная пауза остаётся только для окон, открытых
        // из GUI (там пользователь реально смотрит на результат).
        if !self.gui {
            return true;
        }
        self.finished_at
            .lock_recover()
            .map(|finished| finished.elapsed() >= std::time::Duration::from_secs(3))
            .unwrap_or(true)
    }

    pub(crate) fn is_done(&self) -> bool {
        self.snapshot().done
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.pause.load(Ordering::SeqCst)
    }

    pub(crate) fn is_cancelling(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    pub(crate) fn request_cancel(&self) {
        let mut ui = self.ui.lock_recover();
        // Serialize close/cancel against worker completion. If completion won,
        // closing the finished window must not report a spurious cancellation.
        if ui.done || self.completion_claimed.load(Ordering::SeqCst) {
            return;
        }
        self.cancel.store(true, Ordering::SeqCst);
        self.pause.store(false, Ordering::SeqCst);
        ui.paused = false;
        ui.stage = "Отмена…".to_string();
    }

    /// Synchronous CLI worker claims completion unless close/cancel won first.
    fn try_claim_completion(&self) -> bool {
        let _ui = self.ui.lock_recover();
        if self.cancel.load(Ordering::SeqCst) {
            return false;
        }
        self.completion_claimed.store(true, Ordering::SeqCst);
        true
    }

    pub(crate) fn mark_hidden(&self) {
        if !self.gui {
            self.hidden.store(true, Ordering::SeqCst);
        }
    }

    pub(crate) fn set_paused_state(&self, paused: bool) {
        self.pause.store(paused, Ordering::SeqCst);
        self.set_paused(paused);
        self.ui.lock_recover().paused = paused;
    }
}

static SHARED: Mutex<Option<Arc<Shared>>> = Mutex::new(None);
static LIVE: Mutex<Option<Arc<Live>>> = Mutex::new(None);
fn set_shared(shared: Arc<Shared>) {
    *SHARED.lock_recover() = Some(shared);
}

#[cfg(windows)]
fn get_shared() -> Option<Arc<Shared>> {
    SHARED.lock_recover().clone()
}

/// The Win32 CLI loop owns at most one operation per process.
#[cfg(windows)]
fn shared_for(_hwnd: HWND) -> Option<Arc<Shared>> {
    get_shared()
}

/// Завести Live (таймер «Прошло») для CLI-операции, если ещё не заведён;
/// возвращает существующий или только что созданный экземпляр.
fn set_live() -> Arc<Live> {
    let mut live = LIVE.lock_recover();
    if live.is_none() {
        *live = Some(Arc::new(Live {
            start: std::time::Instant::now(),
            bytes: Mutex::new(0),
        }));
    }
    match live.as_ref() {
        Some(live) => Arc::clone(live),
        None => Arc::new(Live {
            start: std::time::Instant::now(),
            bytes: Mutex::new(0),
        }),
    }
}

/// GPUI-окно прогресса: модель и view принадлежат одной операции.
#[derive(Clone)]
pub struct GuiWindow {
    shared: Arc<Shared>,
    view: Entity<ProgressView>,
}

impl GuiWindow {
    pub fn update(
        &self,
        message: &crate::ops::ProgressMsg,
        cx: &mut Context<crate::state::AuraApp>,
    ) {
        self.shared.apply_message(message);
        self.view.update(cx, |_, cx| cx.notify());
    }

    /// Живой тик представления из общего 100-мс цикла операции: двигает
    /// пульс и «Прошло», пока операция активна. После завершения ничего не
    /// делает — итог рисует [`GuiWindow::finish`].
    pub fn tick(&self, cx: &mut Context<crate::state::AuraApp>) {
        if crate::op_status::tick_action(&self.shared.status())
            == crate::op_status::TickAction::Repaint
        {
            self.view.update(cx, |_, cx| cx.notify());
        }
    }

    /// Отмена только устанавливает токен; очистку и остановку выполняет
    /// worker на ближайшем безопасном callback, не блокируя окно/UI.
    pub fn request_cancel(&self, cx: &mut Context<crate::state::AuraApp>) {
        self.shared.request_cancel();
        self.view.update(cx, |_, cx| cx.notify());
    }

    /// Синхронизировать паузу операции и обновить её представление.
    pub fn set_paused(&self, paused: bool, cx: &mut Context<crate::state::AuraApp>) {
        self.shared.set_paused_state(paused);
        self.view.update(cx, |_, cx| cx.notify());
    }

    /// Показать результат ещё несколько секунд, затем окно закроет таймер.
    pub fn finish(&self, err: Option<&str>, cx: &mut Context<crate::state::AuraApp>) {
        let mut ui = self.shared.ui.lock_recover();
        ui.done = true;
        ui.file_done = true;
        ui.file_bytes_done = ui.file_size.unwrap_or(ui.file_bytes_done);
        ui.stage = match err {
            Some("Операция отменена") => "Отменено".to_string(),
            Some(error) => format!("Ошибка: {error}"),
            None => "Готово".to_string(),
        };
        ui.file.clear();
        drop(ui);
        *self.shared.finished_at.lock_recover() = Some(std::time::Instant::now());
        self.view.update(cx, |_, cx| cx.notify());
    }
}

/// Открыть каталог результата программой по умолчанию (Проводник/open/xdg-open).
pub(crate) fn open_folder(path: &Path) {
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

/// Не-Windows: MessageBox недоступен — итог только в журнал
/// (в GUI результат и так показывает окно прогресса).
#[cfg(not(windows))]
pub fn show_operation_completion(
    result: std::result::Result<String, String>,
    _result_folder: Option<PathBuf>,
) {
    match &result {
        Ok(message) => startup::log(&format!("Операция завершена: {message}")),
        Err(error) => startup::log(&format!("Операция не выполнена: {error}")),
    }
}

/// Открыть отдельное окно прогресса для одной операции GUI.
/// Показать явный итог операции, не блокируя UI-поток. При наличии
/// каталога результата предлагает открыть его в Проводнике.
#[cfg(windows)]
pub fn show_operation_completion(
    result: std::result::Result<String, String>,
    result_folder: Option<PathBuf>,
) {
    std::thread::spawn(move || {
        let title = pw("AuraArc");
        match result {
            Ok(message) if message == "Операция отменена" => {
                let body = pw("Операция отменена");
                unsafe {
                    let _ = MessageBoxW(
                        HWND::default(),
                        PCWSTR::from_raw(body.as_ptr()),
                        PCWSTR::from_raw(title.as_ptr()),
                        MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
                    );
                }
            }
            Ok(message) => {
                let (body, flags) = if result_folder.is_some() {
                    (
                        format!("{message}\n\nГотово! Открыть папку с файлами?"),
                        MB_YESNO | MB_ICONINFORMATION | MB_SETFOREGROUND,
                    )
                } else {
                    (
                        format!("Готово!\n{message}"),
                        MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
                    )
                };
                let body = pw(&body);
                let answer = unsafe {
                    MessageBoxW(
                        HWND::default(),
                        PCWSTR::from_raw(body.as_ptr()),
                        PCWSTR::from_raw(title.as_ptr()),
                        flags,
                    )
                };
                if answer.0 == IDYES.0 {
                    if let Some(folder) = result_folder {
                        open_folder(&folder);
                    }
                }
            }
            Err(error) => {
                let body = pw(&format!("Операция не выполнена.\n\n{error}"));
                unsafe {
                    let _ = MessageBoxW(
                        HWND::default(),
                        PCWSTR::from_raw(body.as_ptr()),
                        PCWSTR::from_raw(title.as_ptr()),
                        MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
                    );
                }
            }
        }
    });
}

pub fn gui_open(
    title: &str,
    header: &str,
    subtitle: &str,
    cancel_slot: CancelSlot,
    cancel: crate::ops::CancelToken,
    pause: crate::ops::PauseToken,
    dark: bool,
    cx: &mut Context<crate::state::AuraApp>,
) -> Option<GuiWindow> {
    let shared = Shared::with_tokens(true, cancel, pause);
    *shared.cleanup.lock_recover() = cancel_slot;
    auraarc_ui::theme::apply_theme(dark, cx);

    let view =
        cx.new(|_| ProgressView::new(shared.clone(), header.to_string(), subtitle.to_string()));
    let root_view = view.clone();
    let close_view = view.clone();
    let close_shared = shared.clone();
    let title = title.to_string();
    let bounds = Bounds::centered(None, size(px(520.0), px(310.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(440.0), px(260.0))),
        is_resizable: true,
        is_minimizable: true,
        titlebar: None,
        window_decorations: Some(WindowDecorations::Client),
        ..WindowOptions::default()
    };
    let window = match cx.open_window(options, move |window, app| {
        window.set_window_title(&title);
        window.on_window_should_close(app, move |_, app| {
            if !close_shared.is_done() {
                close_shared.request_cancel();
                close_view.update(app, |_, cx| cx.notify());
            }
            // Cancellation continues on the operation worker after the window
            // is removed; never retain a busy progress window as a modal UI.
            true
        });
        root_view
    }) {
        Ok(window) => window,
        Err(error) => {
            startup::log(&format!(
                "cliwin: не удалось открыть GPUI-окно прогресса: {error}"
            ));
            startup::log("cliwin: используется оверлей в главном окне");
            return None;
        }
    };

    // Обновлять прошедшее время и закрыть окно через три секунды после итога.
    let refresh_shared = shared.clone();
    let refresh_view = view.clone();
    let task = cx.spawn(async move |_, cx| loop {
        cx.background_executor()
            .timer(std::time::Duration::from_millis(200))
            .await;
        // Закрываем только по can_close() (done от воркера): при отмене
        // окно остаётся видимым на время очистки («Отмена…»), а не исчезает мгновенно.
        let close = refresh_shared.can_close();
        cx.update(|app| {
            refresh_view.update(app, |_, cx| cx.notify());
            if close {
                let _ = window.update(app, |_, window, _| window.remove_window());
            }
        });
        if close {
            break;
        }
    });
    task.detach();

    Some(GuiWindow { shared, view })
}

#[cfg(windows)]
fn ensure_class() -> bool {
    static CLASS_OK: AtomicBool = AtomicBool::new(false);
    static CLASS_LOCK: Mutex<()> = Mutex::new(());
    let _lock = CLASS_LOCK.lock_recover();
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

#[cfg(windows)]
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
        let _ =
            windows::Win32::UI::WindowsAndMessaging::AdjustWindowRectEx(&mut wr, style, false, ex);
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

struct Live {
    start: std::time::Instant,
    bytes: Mutex<u64>,
}
impl Live {
    fn update(&self, bytes_done: u64) {
        let mut b = self.bytes.lock_recover();
        *b = (*b).max(bytes_done);
    }
}

#[cfg(windows)]
fn fmt_mb(b: u64) -> String {
    let v = b as f64 / 1_048_576.0;
    let s = if v >= 100.0 {
        format!("{:.0}", v)
    } else {
        format!("{:.1}", v)
    };
    s.replace('.', ",")
}

#[cfg(windows)]
fn fmt_mmss(secs: u64) -> String {
    let m = secs / 60;
    format!("{}:{:02}", m, secs % 60)
}

/// Установить обработчик прогресса aura-arc → состояние окна.
/// Раунд 58 (46): аудит A-3 — вместо глобального обработчика с паникой
/// устанавливается scoped-сессия с cancel_check: читатели aura-arc
/// прерываются честной io::Error при отмене, ядро .aura — через
/// ProgressReporter::is_cancelled. Возвращает страж сессии (держать до
/// конца работы).
fn attach_progress_handler(
    shared: &Arc<Shared>,
    bytes_total: u64,
    entries_total: u64,
) -> aura_arc::progress::ProgressScope {
    let live = set_live();
    {
        let mut ui = shared.ui.lock_recover();
        ui.bytes_total = bytes_total;
        ui.entries_total = entries_total;
    }

    let s = shared.clone();
    let s_cancel = shared.clone();
    let handler: ProgressHandler = Arc::new(move |info: &ProgressInfo| {
        // пауза между файлами: ждём возобновления (без паники — читатель
        // сам прервётся на следующем cancel_check)
        if s.pause.load(Ordering::SeqCst) {
            s.ui.lock_recover().paused = true;
            while s.pause.load(Ordering::SeqCst) && !s.cancel.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            s.ui.lock_recover().paused = false;
        }
        // Раунд 58 (43): аудит A-1 — журналируем запись операции (имя
        // архива-относительное), очистка отмены удаляет только её
        s.journal_entry(&info.file);
        s.apply_progress(info);
        live.update(info.bytes_done);
    });
    let cancel_check: aura_arc::progress::CancelCheck = Arc::new(move || {
        // пауза читателя — как в ops.rs install_progress
        while s_cancel.pause.load(Ordering::SeqCst) {
            if s_cancel.cancel.load(Ordering::SeqCst) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
        s_cancel.cancel.load(Ordering::SeqCst)
    });
    aura_arc::progress::ProgressSession::with_cancel_check(handler, Some(cancel_check)).enter()
}

/// Запустить контекстную операцию с тем же GPUI-окном прогресса, что и GUI.
/// Если GPUI не может открыть окно, используем старое Win32-окно как fallback.
pub fn run_with_progress(
    title: &str,
    header: &str,
    subtitle: &str,
    bytes_total: u64,
    entries_total: u64,
    cleanup: CancelCleanup,
    work: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> i32 {
    let work: Box<dyn FnOnce() -> Result<(), String> + Send + 'static> = Box::new(work);
    let work_slot = Arc::new(Mutex::new(Some(work)));
    let t_gpui = std::time::Instant::now();
    if let Some(code) = run_with_progress_gpui(
        title,
        header,
        subtitle,
        bytes_total,
        entries_total,
        cleanup.clone(),
        work_slot.clone(),
    ) {
        crate::startup::log(&format!(
            "cliwin: GPUI-окно всего {} мс",
            t_gpui.elapsed().as_millis()
        ));
        return code;
    }

    startup::log("cliwin: GPUI-окно недоступно — используется Win32 fallback");
    let work = work_slot.lock_recover().take();
    match work {
        Some(work) => run_with_progress_win32(
            title,
            header,
            subtitle,
            bytes_total,
            entries_total,
            cleanup,
            work,
        ),
        None => {
            startup::fatal("AuraArc", "не удалось запустить окно операции");
            1
        }
    }
}

fn run_with_progress_gpui(
    title: &str,
    header: &str,
    subtitle: &str,
    bytes_total: u64,
    entries_total: u64,
    cleanup: CancelCleanup,
    work_slot: Arc<Mutex<Option<Box<dyn FnOnce() -> Result<(), String> + Send>>>>,
) -> Option<i32> {
    if let Err(error) = startup::preflight() {
        startup::log("cliwin: предпусковая проверка GPUI не пройдена; используем Win32 fallback");
        startup::log(&error);
        return None;
    }

    let shared = Shared::new(false);
    // План очистки берём как есть: вызывающий уже посчитал keep по целевым
    // путям (ops) или по пустому свежему каталогу назначения (CLI) —
    // полный обход дерева здесь больше не нужен.
    let plan = cleanup.clone();
    // журнал передаётся обработчику прогресса через Shared (раунд 58 (43))
    if let CancelCleanup::Dest { journal, .. } = &plan {
        shared.set_journal(journal.clone());
    }
    let slot = shared.cleanup.lock_recover().clone();
    *slot.lock_recover() = plan;
    shared.ui.lock_recover().stage = "Подготовка…".to_string();

    let dark = crate::settings::Settings::load().dark_theme;
    let opened = Arc::new(AtomicBool::new(false));
    let opened_in_app = opened.clone();
    let (result_tx, result_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let shared_in_app = shared.clone();
    let work_in_app = work_slot.clone();
    let title = title.to_string();
    let header = header.to_string();
    let subtitle = subtitle.to_string();

    application()
        .with_assets(AllAssets)
        .run(move |cx: &mut App| {
            init_ui(cx);
            auraarc_ui::theme::apply_theme(dark, cx);

            let bounds = Bounds::centered(None, size(px(520.0), px(310.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(440.0), px(260.0))),
                is_resizable: true,
                is_minimizable: true,
                titlebar: None,
                window_decorations: Some(WindowDecorations::Client),
                ..WindowOptions::default()
            };
            let view_shared = shared_in_app.clone();
            let view_header = header.clone();
            let view_subtitle = subtitle.clone();
            let view = cx.new(move |_| ProgressView::new(view_shared, view_header, view_subtitle));
            let root_view = view.clone();
            let close_shared = shared_in_app.clone();
            let window_title = title;
            let window = match cx.open_window(options, move |window, app| {
                window.set_window_title(&window_title);
                window.on_window_should_close(app, move |_, _| {
                    match progress_close_action(false, close_shared.is_done()) {
                        ProgressCloseAction::Close => true,
                        ProgressCloseAction::CancelAndClose => {
                            close_shared.request_cancel();
                            true
                        }
                    }
                });
                root_view
            }) {
                Ok(window) => window,
                Err(error) => {
                    startup::log(&format!(
                        "cliwin: не удалось открыть GPUI-окно контекстной операции: {error}"
                    ));
                    return;
                }
            };
            opened_in_app.store(true, Ordering::SeqCst);

            let Some(work) = work_in_app.lock_recover().take() else {
                return;
            };
            let worker_shared = shared_in_app.clone();
            let worker = std::thread::spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    // страж сессии держит scoped-обработчик до конца работы
                    let _progress_scope =
                        attach_progress_handler(&worker_shared, bytes_total, entries_total);
                    work()
                }))
                .unwrap_or_else(|_| Err("внутренняя ошибка операции".to_string()));
                let result = if worker_shared.try_claim_completion() {
                    result
                } else {
                    // The progress window has already closed. Abort/clean on this
                    // worker thread, then notify the caller that cancellation is done.
                    let cleanup = worker_shared.cleanup.lock_recover().clone();
                    run_slot_cleanup(&cleanup);
                    Err("Операция отменена".to_string())
                };

                let mut ui = worker_shared.ui.lock_recover();
                ui.done = true;
                ui.file_done = true;
                match &result {
                    Ok(()) => ui.stage = "Готово".to_string(),
                    Err(_) if worker_shared.cancel.load(Ordering::SeqCst) => {
                        ui.stage = "Отменено".to_string();
                        ui.file.clear();
                    }
                    Err(error) => {
                        ui.stage = format!("Ошибка: {error}");
                        ui.file.clear();
                    }
                }
                drop(ui);
                *worker_shared.finished_at.lock_recover() = Some(std::time::Instant::now());
                let _ = result_tx.send(result);
            });
            drop(worker);

            let refresh_shared = shared_in_app.clone();
            let refresh_view = view.clone();
            let task = cx.spawn(async move |cx| {
                // После завершения окно держит «Готово» без постоянных
                // перерисовок, но сам переход в Done нужно показать один раз:
                // иначе быстрая операция могла закрыться, так и не нарисовав
                // итог, а медленная — три секунды показывать старый этап.
                let mut was_done = false;
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(200))
                        .await;
                    // Закрываем только по can_close() (done от воркера): при отмене
                    // окно остаётся видимым на время очистки («Отмена…»), а не исчезает мгновенно.
                    let close = refresh_shared.can_close();
                    let status = refresh_shared.status();
                    let live = crate::op_status::tick_action(&status)
                        == crate::op_status::TickAction::Repaint;
                    let done = status.phase == crate::op_status::OpPhase::Done;
                    let just_finished = done && !was_done;
                    was_done = done;
                    cx.update(|app| {
                        if live || just_finished {
                            refresh_view.update(app, |_, cx| cx.notify());
                        }
                        if close {
                            let _ = window.update(app, |_, window, _| window.remove_window());
                        }
                    });
                    if close {
                        break;
                    }
                }
            });
            task.detach();
        });

    if !opened.load(Ordering::SeqCst) {
        return None;
    }
    let result = result_rx
        .recv()
        .unwrap_or_else(|_| Err("поток операции завершился аварийно".into()));
    if shared.cancel.load(Ordering::SeqCst) {
        // Очистка завершилась в worker-е до отправки result; окно уже закрыто.
        return Some(2);
    }
    #[cfg(windows)]
    if shared.hidden.load(Ordering::SeqCst) && result.is_ok() {
        let body = pw("Операция успешно завершена");
        let title = pw("AuraArc");
        unsafe {
            MessageBoxW(
                HWND::default(),
                PCWSTR::from_raw(body.as_ptr()),
                PCWSTR::from_raw(title.as_ptr()),
                MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
            );
        }
    }
    #[cfg(not(windows))]
    if shared.hidden.load(Ordering::SeqCst) && result.is_ok() {
        startup::log("Операция успешно завершена");
    }
    match result {
        Ok(()) => Some(0),
        Err(error) => {
            startup::log(&format!("операция не удалась: {error}"));
            startup::fatal("AuraArc", &error);
            Some(1)
        }
    }
}

/// Раунд 58 (42): операция сжатия, собранная после подтверждения диалога.
pub(crate) struct CompressOpSpec {
    pub header: String,
    pub subtitle: String,
    pub bytes_total: u64,
    pub entries_total: u64,
    pub cleanup: CancelCleanup,
    pub work: Box<dyn FnOnce() -> Result<(), String> + Send>,
}

/// Раунд 58 (42): диалог формата и окно прогресса — ОДНО GPUI-окно со сменой
/// контента. Второе application().run() в процессе не поднимает окно (окно
/// прогресса после диалога исчезало, сжатие выглядело мгновенно оборванным —
/// регрессия раундов 55+), поэтому прогресс живёт в том же приложении:
/// по «Сжать» корень окна заменяется ProgressView, окно ресайзится, воркер
/// стартует в фоне. Отмена в диалоге — выход с кодом 0.
pub(crate) fn run_compress_dialog(
    defaults: (auraarc_core::archives::Format, u32),
    make_op: Box<dyn FnOnce(&crate::fmtchooser::Choice) -> CompressOpSpec + Send>,
) -> i32 {
    if let Err(error) = startup::preflight() {
        startup::log("cliwin: предпусковая проверка GPUI не пройдена");
        startup::log(&error);
        startup::fatal("AuraArc", &error);
        return 1;
    }

    let shared = Shared::new(false);
    let (result_tx, result_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    // фаза: false = диалог, true = прогресс (воркер запущен)
    let started = Arc::new(AtomicBool::new(false));
    let shared_for_confirm = shared.clone();
    let started_for_confirm = started.clone();
    let result_tx_for_confirm = result_tx.clone();
    let make_op = std::sync::Mutex::new(Some(make_op));
    let make_op_for_confirm = Arc::new(make_op);
    let window_handle: Arc<std::sync::Mutex<Option<gpui::AnyWindowHandle>>> = Default::default();
    let window_handle_confirm = window_handle.clone();

    let dark = crate::settings::Settings::load().dark_theme;

    let started_at = std::time::Instant::now();
    application()
        .with_assets(AllAssets)
        .run(move |cx: &mut App| {
            init_ui(cx);
            crate::fmtchooser::apply_dialog_theme(cx);
            auraarc_ui::theme::apply_theme(dark, cx);
            crate::startup::log(&format!(
                "cli: диалог GPUI готов через {} мс (инициализация приложения)",
                started_at.elapsed().as_millis()
            ));

            let (w, h) = crate::fmtchooser::CHOOSER_SIZE;
            let bounds = Bounds::centered(None, size(px(w), px(h)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(500.0), px(390.0))),
                is_resizable: false,
                is_minimizable: false,
                titlebar: None,
                window_decorations: Some(WindowDecorations::Client),
                ..WindowOptions::default()
            };
            let confirm_shared = shared_for_confirm.clone();
            let confirm_started = started_for_confirm.clone();
            let confirm_tx = result_tx_for_confirm.clone();
            let confirm_make = make_op_for_confirm.clone();
            let confirm_handle = window_handle_confirm.clone();
            match cx.open_window(options, move |window, cx| {
                let close_shared = confirm_shared.clone();
                window.on_window_should_close(cx, move |_, _| {
                    // в фазе диалога воркера ещё нет — закрытие = отмена;
                    // в фазе прогресса — как в run_with_progress_gpui
                    match progress_close_action(false, close_shared.is_done()) {
                        ProgressCloseAction::Close => true,
                        ProgressCloseAction::CancelAndClose => {
                            close_shared.request_cancel();
                            true
                        }
                    }
                });
                let handle_confirm = confirm_handle.clone();
                cx.new(move |cx| {
                    let on_confirm = Arc::new(
                        move |choice: crate::fmtchooser::Choice,
                              window: &mut Window,
                              cx: &mut App| {
                            let Some(make) = confirm_make.lock_recover().take() else {
                                return;
                            };
                            let op = make(&choice);
                            let confirm_shared2 = confirm_shared.clone();
                            let confirm_tx2 = confirm_tx.clone();
                            let bytes_total = op.bytes_total;
                            let entries_total = op.entries_total;
                            let work = op.work;
                            let header = op.header;
                            let subtitle = op.subtitle;
                            // план очистки — как в run_with_progress_gpui:
                            // keep уже посчитан вызывающим, без обхода дерева
                            let plan = op.cleanup.clone();
                            if let CancelCleanup::Dest { journal, .. } = &plan {
                                confirm_shared2.set_journal(journal.clone());
                            }
                            let slot = confirm_shared2.cleanup.lock_recover().clone();
                            *slot.lock_recover() = plan;
                            confirm_shared2.ui.lock_recover().stage = "Подготовка…".to_string();
                            let _ = op; // move завершился выше
                                        // смена контента: диалог → прогресс
                            let view = cx.new(|_| {
                                crate::progress_window::ProgressView::new(
                                    confirm_shared2.clone(),
                                    header.clone(),
                                    subtitle.clone(),
                                )
                            });
                            window.set_window_title("AuraArc — Сжатие");
                            window.resize(size(px(520.0), px(310.0)));
                            window.replace_root(cx, |_, _| {
                                crate::progress_window::ProgressView::new(
                                    confirm_shared2.clone(),
                                    header,
                                    subtitle,
                                )
                            });
                            confirm_started.store(true, Ordering::SeqCst);
                            crate::startup::log(&format!(
                                "cli: «Сжать» подтверждено через {} мс от старта процесса",
                                started_at.elapsed().as_millis()
                            ));
                            // воркер — тот же контракт, что в run_with_progress_gpui
                            let worker_shared = confirm_shared2.clone();
                            let result_tx = confirm_tx2;
                            std::thread::spawn(move || {
                                let result =
                                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                        let _progress_scope = attach_progress_handler(
                                            &worker_shared,
                                            bytes_total,
                                            entries_total,
                                        );
                                        work()
                                    }))
                                    .unwrap_or_else(|_| {
                                        Err("внутренняя ошибка операции".to_string())
                                    });
                                let result = if worker_shared.try_claim_completion() {
                                    result
                                } else {
                                    let cleanup = worker_shared.cleanup.lock_recover().clone();
                                    run_slot_cleanup(&cleanup);
                                    Err("Операция отменена".to_string())
                                };
                                let mut ui = worker_shared.ui.lock_recover();
                                ui.done = true;
                                ui.file_done = true;
                                match &result {
                                    Ok(()) => ui.stage = "Готово".to_string(),
                                    Err(_) if worker_shared.cancel.load(Ordering::SeqCst) => {
                                        ui.stage = "Отменено".to_string();
                                        ui.file.clear();
                                    }
                                    Err(error) => {
                                        ui.stage = format!("Ошибка: {error}");
                                        ui.file.clear();
                                    }
                                }
                                drop(ui);
                                *worker_shared.finished_at.lock_recover() =
                                    Some(std::time::Instant::now());
                                let _ = result_tx.send(result);
                            });
                            // цикл обновления/закрытия — как в run_with_progress_gpui
                            let refresh_shared = confirm_shared2.clone();
                            let refresh_view = view.clone();
                            let refresh_handle = handle_confirm.clone();
                            let task = cx.spawn(async move |cx| loop {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_millis(200))
                                    .await;
                                let close = refresh_shared.can_close();
                                cx.update(|app| {
                                    refresh_view.update(app, |_, cx| cx.notify());
                                    if close {
                                        if let Some(handle) = *refresh_handle.lock_recover() {
                                            let _ = handle
                                                .update(app, |_, window, _| window.remove_window());
                                        }
                                    }
                                });
                                if close {
                                    break;
                                }
                            });
                            task.detach();
                        },
                    );
                    crate::fmtchooser::FormatChooser::new(
                        defaults.0, defaults.1, window, on_confirm, cx,
                    )
                })
            }) {
                Ok(handle) => {
                    *window_handle_confirm.lock_recover() = Some(handle.into());
                    cx.activate(true);
                }
                Err(error) => {
                    startup::log(&format!(
                        "cliwin: не удалось открыть окно диалога сжатия: {error}"
                    ));
                }
            };
        });

    // окно не открылось — диалог не показывался, воркера нет
    if window_handle.lock_recover().is_none() {
        startup::fatal("AuraArc", "Не удалось открыть окно выбора формата архива.");
        return 1;
    }
    // отмена в диалоге (без воркера) — код 0
    if !started.load(Ordering::SeqCst) {
        return 0;
    }
    let result = result_rx
        .recv()
        .unwrap_or_else(|_| Err("поток операции завершился аварийно".into()));
    if shared.cancel.load(Ordering::SeqCst) {
        return 2;
    }
    #[cfg(windows)]
    if shared.hidden.load(Ordering::SeqCst) && result.is_ok() {
        let body = pw("Операция успешно завершена");
        let title = pw("AuraArc");
        unsafe {
            MessageBoxW(
                HWND::default(),
                PCWSTR::from_raw(body.as_ptr()),
                PCWSTR::from_raw(title.as_ptr()),
                MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
            );
        }
    }
    #[cfg(not(windows))]
    if shared.hidden.load(Ordering::SeqCst) && result.is_ok() {
        startup::log("Операция успешно завершена");
    }
    match result {
        Ok(()) => 0,
        Err(error) => {
            startup::log(&format!("операция не удалась: {error}"));
            startup::fatal("AuraArc", &error);
            1
        }
    }
}

/// Legacy Win32-окно используется только если GPUI не смогло открыть окно.
/// Не-Windows fallback вместо Win32-окна: план очистки и прогресс-обработчик
/// те же, работа выполняется без окна на текущем потоке.
#[cfg(not(windows))]
fn run_with_progress_win32(
    _title: &str,
    _header: &str,
    _subtitle: &str,
    bytes_total: u64,
    entries_total: u64,
    cleanup: CancelCleanup,
    work: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> i32 {
    let shared = Shared::new(false);
    set_shared(shared.clone());
    let plan = cleanup.clone();
    if let CancelCleanup::Dest { journal, .. } = &plan {
        shared.set_journal(journal.clone());
    }
    let slot = shared.cleanup.lock_recover().clone();
    *slot.lock_recover() = plan;
    let _progress_scope = attach_progress_handler(&shared, bytes_total, entries_total);
    match work() {
        Ok(()) => 0,
        Err(e) => {
            startup::log(&format!("cliwin: операция завершена с ошибкой: {e}"));
            1
        }
    }
}

#[cfg(windows)]
fn run_with_progress_win32(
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
    // План очистки берём как есть от вызывающего (см. run_with_progress_gpui):
    // keep уже посчитан по целевым путям, обход дерева назначения не нужен.
    let plan = cleanup.clone();
    if let CancelCleanup::Dest { journal, .. } = &plan {
        shared.set_journal(journal.clone());
    }
    let slot = shared.cleanup.lock_recover().clone();
    *slot.lock_recover() = plan;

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
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _progress_scope = attach_progress_handler(&shared2, bytes_total, entries_total);
            work()
        }))
        .unwrap_or_else(|_| Err("внутренняя ошибка операции".to_string()));
        let res = if shared2.try_claim_completion() {
            res
        } else {
            let cleanup = shared2.cleanup.lock_recover().clone();
            run_slot_cleanup(&cleanup);
            Err("Операция отменена".to_string())
        };
        let mut ui = shared2.ui.lock_recover();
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
    *META.lock_recover() = Some(Meta {
        header: header.to_string(),
        subtitle: subtitle.to_string(),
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

    // The window is already gone. Cancellation and cleanup run on `worker`;
    // joining here only keeps this synchronous CLI command alive until cleanup
    // has completed, without blocking any visible progress UI.
    let res = match worker.join() {
        Ok(r) => r,
        // паника воркера — не маскируем под успех (код 0 = «успех» для Проводника)
        Err(_) => {
            startup::log("воркер прерван паникой");
            startup::fatal("AuraArc", "внутренняя ошибка операции");
            return 1;
        }
    };
    if shared.cancel.load(Ordering::SeqCst) {
        return 2;
    }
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
#[cfg(windows)]
struct Meta {
    header: String,
    subtitle: String,
}
#[cfg(windows)]
static META: Mutex<Option<Meta>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProgressCloseAction {
    Close,
    CancelAndClose,
}

fn progress_close_action(_gui: bool, done: bool) -> ProgressCloseAction {
    if done {
        ProgressCloseAction::Close
    } else {
        ProgressCloseAction::CancelAndClose
    }
}

/// В CLI-контексте крестик равен отмене: не оставляем worker без окна.
#[cfg(windows)]
fn close_cli_progress_window(hwnd: HWND) {
    unsafe {
        let _ = KillTimer(hwnd, 7);
        let _ = DestroyWindow(hwnd);
        PostQuitMessage(0);
    }
}

#[cfg(windows)]
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let k = GetDpiForSystem() as f32 / 96.0;
            let mem = windows::Win32::Graphics::Gdi::CreateCompatibleDC(hdc);
            let bmp =
                windows::Win32::Graphics::Gdi::CreateCompatibleBitmap(hdc, rc.right, rc.bottom);
            let old_bmp: HGDIOBJ = SelectObject(mem, HGDIOBJ(bmp.0));
            paint(hwnd, &rc, mem, k);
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
                if shared_for(hwnd).is_some_and(|shared| shared.can_close()) {
                    let _ = KillTimer(hwnd, 7);
                    let _ = DestroyWindow(hwnd);
                    PostQuitMessage(0);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lp.0 & 0xFFFF) as u16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as u16 as i32;
            let k = GetDpiForSystem() as f32 / 96.0;
            let hit = hit_button(hwnd, x, y, k);
            if let Some(shared) = shared_for(hwnd) {
                let old = shared.hover.swap(hit, Ordering::SeqCst);
                if old != hit {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lp.0 & 0xFFFF) as u16 as i32;
            let y = ((lp.0 >> 16) & 0xFFFF) as u16 as i32;
            let k = GetDpiForSystem() as f32 / 96.0;
            let hit = hit_button(hwnd, x, y, k);
            if let Some(shared) = shared_for(hwnd) {
                match hit {
                    BTN_CANCEL => {
                        shared.request_cancel();
                        close_cli_progress_window(hwnd);
                    }
                    BTN_PAUSE => {
                        if !shared.ui.lock_recover().done {
                            let paused = !shared.pause.load(Ordering::SeqCst);
                            shared.pause.store(paused, Ordering::SeqCst);
                            shared.set_paused(paused);
                            shared.ui.lock_recover().paused = paused;
                        }
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    BTN_BG => {
                        shared.hidden.store(true, Ordering::SeqCst);
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            if let Some(shared) = shared_for(hwnd) {
                match progress_close_action(shared.gui, shared.is_done()) {
                    ProgressCloseAction::CancelAndClose => {
                        shared.request_cancel();
                        close_cli_progress_window(hwnd);
                        return LRESULT(0);
                    }
                    ProgressCloseAction::Close => {}
                }
            }
            let _ = DestroyWindow(hwnd);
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
#[cfg(windows)]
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
        (
            BTN_PAUSE,
            bs(wf - 24.0 - 100.0 * 2.0 - 10.0, y, 100.0, 38.0),
        ),
        (BTN_CANCEL, bs(wf - 24.0 - 100.0, y, 100.0, 38.0)),
    ]
}

#[cfg(windows)]
fn hit_button(hwnd: HWND, x: i32, y: i32, k: f32) -> i32 {
    let Some(shared) = shared_for(hwnd) else {
        return 0;
    };
    let (w, h) = *shared.last_wh.lock_recover();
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

#[cfg(windows)]
fn paint(hwnd: HWND, rc: &RECT, hdc: windows::Win32::Graphics::Gdi::HDC, k: f32) {
    unsafe {
        let Some(shared) = shared_for(hwnd) else {
            return;
        };
        let meta = META.lock_recover().clone();
        let Some(meta) = meta else { return };
        let snap = shared.snapshot();
        // Один честный статус на все представления (см. op_status).
        let status = shared.status();
        let finalizing = matches!(
            status.phase,
            crate::op_status::OpPhase::Writing
                | crate::op_status::OpPhase::Syncing
                | crate::op_status::OpPhase::Splitting
                | crate::op_status::OpPhase::Committing
                | crate::op_status::OpPhase::Linking
        );
        let animation_elapsed = shared.elapsed().as_secs_f32();
        let overall_percent = shared.percent();
        let w = rc.right as f32;
        *shared.last_wh.lock_recover() = (rc.right, rc.bottom);

        let bg = CreateSolidBrush(col(c_bg()));
        FillRect(hdc, rc, bg);
        let _ = DeleteObject(HGDIOBJ(bg.0));

        let _ = text(
            hdc,
            &meta.header,
            24.0 * k,
            14.0 * k,
            w - 48.0 * k,
            34.0 * k,
            c_text(),
            17.0,
            true,
            DT_LEFT,
        );
        let _ = text(
            hdc,
            &meta.subtitle,
            24.0 * k,
            44.0 * k,
            w - 48.0 * k,
            20.0 * k,
            c_faint(),
            11.0,
            false,
            DT_LEFT,
        );

        // Общая карточка для распаковки и сжатия: отдельная шкала текущего
        // файла и отдельная шкала всей операции.
        let cx = 24.0 * k;
        let cw = w - 48.0 * k;
        let cy = 70.0 * k;
        let chh = 94.0 * k;
        let card = RECT {
            left: cx as i32,
            top: cy as i32,
            right: (cx + cw) as i32,
            bottom: (cy + chh) as i32,
        };
        rr(hdc, &card, 10, c_panel(), Some(c_border()));

        let current_label = if snap.done {
            snap.stage.clone()
        } else if let Some(_detail) = status.detail {
            let caption = if status.detail_caption.is_empty() {
                status.headline.clone()
            } else {
                status.detail_caption.clone()
            };
            if snap.file.is_empty() {
                caption
            } else {
                format!("{caption}: {}", snap.file)
            }
        } else if status.quiet {
            format!("{} · работает…", status.headline)
        } else if snap.file.is_empty() {
            status.headline.clone()
        } else {
            format!("{}: {}", status.headline, snap.file)
        };
        // Только известные ядру величины: проценты записи или её байты.
        let current_pct = match (status.detail, status.phase) {
            (Some(crate::op_status::BarMode::Fill(_)), _) => status.detail_label.clone(),
            (Some(crate::op_status::BarMode::Indeterminate), _) => status.detail_label.clone(),
            (None, crate::op_status::OpPhase::Writing) => String::new(),
            (None, _) if status.quiet => "…".to_string(),
            (None, _) => String::new(),
        };
        let _ = text(
            hdc,
            &current_label,
            cx + 14.0 * k,
            cy + 8.0 * k,
            cw - 28.0 * k - 68.0 * k,
            18.0 * k,
            c_dim(),
            11.0,
            false,
            DT_LEFT | DT_END_ELLIPSIS,
        );
        let _ = text(
            hdc,
            &current_pct,
            cx + cw - 76.0 * k,
            cy + 7.0 * k,
            62.0 * k,
            20.0 * k,
            c_text(),
            12.0,
            true,
            DT_RIGHT,
        );
        let bx = cx + 14.0 * k;
        let bw = cw - 28.0 * k;
        let current_y = cy + 29.0 * k;
        let current_h = 7.0 * k;
        let current_track = RECT {
            left: bx as i32,
            top: current_y as i32,
            right: (bx + bw) as i32,
            bottom: (current_y + current_h) as i32,
        };
        rr(
            hdc,
            &current_track,
            (current_h / 2.0) as i32,
            c_track(),
            None,
        );
        match status.detail {
            Some(crate::op_status::BarMode::Indeterminate) => {
                indeterminate_bar(hdc, bx, current_y, bw, current_h, animation_elapsed);
            }
            Some(crate::op_status::BarMode::Fill(percent)) if percent > 0.0 => {
                gradient_bar(
                    hdc,
                    bx,
                    current_y,
                    bw * percent / 100.0,
                    current_h,
                    bw,
                    c_cyan(),
                    c_blue(),
                );
            }
            _ => {}
        }

        let overall_label = if finalizing || snap.done {
            status.headline.clone()
        } else if snap.entries_total > 0 {
            format!(
                "{} · {} / {} файлов",
                status.headline,
                snap.entries_done.min(snap.entries_total),
                snap.entries_total
            )
        } else {
            status.headline.clone()
        };
        // В тишине ядра шкала не замирает на старом проценте: она
        // становится бегущей, а проценты заменяются на «…».
        let overall_mode = if status.quiet {
            crate::op_status::BarMode::Indeterminate
        } else {
            status.overall
        };
        let overall_pct = match overall_mode {
            crate::op_status::BarMode::Fill(percent) => format!("{percent:.0}%"),
            crate::op_status::BarMode::Indeterminate => "…".to_string(),
        };
        let _ = text(
            hdc,
            &overall_label,
            cx + 14.0 * k,
            cy + 42.0 * k,
            cw - 28.0 * k - 68.0 * k,
            18.0 * k,
            c_dim(),
            10.5,
            false,
            DT_LEFT | DT_END_ELLIPSIS,
        );
        let _ = text(
            hdc,
            &overall_pct,
            cx + cw - 76.0 * k,
            cy + 41.0 * k,
            62.0 * k,
            20.0 * k,
            c_text(),
            12.0,
            true,
            DT_RIGHT,
        );
        let overall_y = cy + 64.0 * k;
        let overall_h = 9.0 * k;
        let overall_track = RECT {
            left: bx as i32,
            top: overall_y as i32,
            right: (bx + bw) as i32,
            bottom: (overall_y + overall_h) as i32,
        };
        rr(
            hdc,
            &overall_track,
            (overall_h / 2.0) as i32,
            c_track(),
            None,
        );
        match overall_mode {
            crate::op_status::BarMode::Indeterminate => {
                indeterminate_bar(hdc, bx, overall_y, bw, overall_h, animation_elapsed);
            }
            crate::op_status::BarMode::Fill(percent) if percent > 0.0 => {
                gradient_bar(
                    hdc,
                    bx,
                    overall_y,
                    bw * percent / 100.0,
                    overall_h,
                    bw,
                    c_cyan(),
                    c_blue(),
                );
            }
            _ => {}
        }

        let sy = cy + chh + 8.0 * k;
        let sw = (cw - 8.0 * k) / 2.0;
        let sh = 52.0 * k;
        let gap = 8.0 * k;
        let estimate = shared.estimate_bytes();
        let elapsed = shared.elapsed().as_secs_f64();
        let speed = if elapsed > 0.5
            && matches!(status.overall, crate::op_status::BarMode::Fill(_))
            && !status.quiet
            && !status.paused
        {
            estimate / 1_048_576.0 / elapsed
        } else {
            0.0
        };

        let mut v_done = if finalizing {
            format!("{} МБ", fmt_mb(snap.file_bytes_done))
        } else if snap.bytes_total > 0 {
            format!(
                "{} / {} МБ",
                fmt_mb(estimate as u64),
                fmt_mb(snap.bytes_total)
            )
        } else if snap.entries_total > 0 {
            format!(
                "{} / {} файлов",
                snap.entries_done.min(snap.entries_total),
                snap.entries_total
            )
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
        let v_speed = if finalizing || snap.done || speed <= 0.0 {
            "—".to_string()
        } else {
            format!("{} МБ/с", fmt_speed(speed))
        };
        let v_elapsed = fmt_mmss(shared.elapsed_secs());
        let v_eta = if finalizing || snap.done || status.quiet {
            "—".to_string()
        } else if speed > 0.0
            && overall_percent > 0.0
            && overall_percent < 100.0
            && snap.bytes_total > 0
        {
            let remain = (snap.bytes_total as f64 - estimate).max(0.0);
            let eta = (remain / (speed * 1_048_576.0)).ceil() as u64;
            format!("~{}", fmt_mmss(eta))
        } else {
            "—".to_string()
        };
        // Пока ядро молчит, вместо остановившегося ETA — честный статус.
        let (tail_label, tail_value) = if status.quiet {
            ("Статус", "Работает…".to_string())
        } else {
            ("Осталось", v_eta)
        };

        stat_card(
            hdc,
            cx,
            sy,
            sw,
            sh,
            k,
            if finalizing {
                "Записано"
            } else {
                "Обработано"
            },
            &v_done,
        );
        stat_card(hdc, cx + sw + gap, sy, sw, sh, k, "Скорость", &v_speed);
        stat_card(hdc, cx, sy + sh + gap, sw, sh, k, "Прошло", &v_elapsed);
        stat_card(
            hdc,
            cx + sw + gap,
            sy + sh + gap,
            sw,
            sh,
            k,
            tail_label,
            &tail_value,
        );

        let paused = snap.paused;
        let cancelling = shared.cancel.load(Ordering::SeqCst);
        for (id, rect) in button_rects(rc.right, rc.bottom, k) {
            let hover = shared.hover.load(Ordering::SeqCst) == id && !snap.done && !cancelling;
            let (label, fill) = match id {
                BTN_BG => ("В фоновый режим", if hover { c_hover() } else { c_panel() }),
                BTN_PAUSE => {
                    if snap.done || cancelling {
                        continue;
                    }
                    (
                        if paused {
                            "Продолжить"
                        } else {
                            "Пауза"
                        },
                        if paused || hover {
                            c_hover()
                        } else {
                            c_panel()
                        },
                    )
                }
                BTN_CANCEL => (
                    if cancelling {
                        "Отмена…"
                    } else {
                        "Отмена"
                    },
                    if hover { c_hover() } else { c_panel() },
                ),
                _ => continue,
            };
            rr(hdc, &rect, 8, fill, Some(c_border()));
            let _ = text(
                hdc,
                label,
                rect.left as f32,
                rect.top as f32,
                (rect.right - rect.left) as f32,
                (rect.bottom - rect.top) as f32,
                c_text(),
                12.0,
                false,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
    }
}

#[cfg(windows)]
fn fmt_speed(mbps: f64) -> String {
    let s = if mbps >= 100.0 {
        format!("{:.0}", mbps)
    } else {
        format!("{:.1}", mbps)
    };
    s.replace('.', ",")
}

#[cfg(windows)]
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
        let _ = text(
            hdc,
            label,
            x + 12.0 * k,
            y + 8.0 * k,
            w - 24.0 * k,
            18.0 * k,
            c_faint(),
            10.5,
            false,
            DT_LEFT,
        );
        let _ = text(
            hdc,
            value,
            x + 12.0 * k,
            y + 24.0 * k,
            w - 24.0 * k,
            28.0 * k,
            c_text(),
            14.0,
            true,
            DT_LEFT | DT_END_ELLIPSIS,
        );
    }
}

/// Градиентная полоса: слева направо from → to. Заливка обрезается
/// скруглённым регионом всего трека — раньше квадратная заливка торчала
/// из скруглённой дорожки (визуально «дешёвый» тестовый вид).
#[cfg(windows)]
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

#[cfg(windows)]
fn indeterminate_bar(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    x: f32,
    y: f32,
    track_w: f32,
    height: f32,
    elapsed_secs: f32,
) {
    let segment_w = (track_w * 0.28).max(height * 2.0);
    let cycle = elapsed_secs.rem_euclid(1.6) / 1.6;
    let sweep = if cycle < 0.5 {
        cycle * 2.0
    } else {
        (1.0 - cycle) * 2.0
    };
    let left = x + (track_w - segment_w).max(0.0) * sweep;
    let segment = RECT {
        left: left as i32,
        top: y as i32,
        right: (left + segment_w.min(track_w)) as i32,
        bottom: (y + height) as i32,
    };
    rr(
        hdc,
        &segment,
        (height / 2.0).max(1.0) as i32,
        c_cyan(),
        None,
    );
}

/// Скруглённый прямоугольник с заливкой и рамкой.
#[cfg(windows)]
pub(crate) fn rr(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    r: &RECT,
    radius: i32,
    fill: u32,
    border: Option<u32>,
) {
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
#[cfg(windows)]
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
        let weight = if bold {
            FW_BOLD.0 as i32
        } else {
            FW_NORMAL.0 as i32
        };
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

#[cfg(windows)]
const PW_ID_EDIT: i32 = 301;
#[cfg(windows)]
const PW_ID_OK: i32 = 302;
#[cfg(windows)]
const PW_ID_CANCEL: i32 = 303;

#[cfg(windows)]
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
            let label = PW_LABEL.lock_recover().clone();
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
#[cfg(windows)]
unsafe fn pw_finish(hwnd: HWND, ok: bool) {
    if ok {
        // HWND поля ищем по идентификатору
        let edit = windows::Win32::UI::WindowsAndMessaging::GetDlgItem(hwnd, PW_ID_EDIT)
            .unwrap_or_default();
        if !edit.is_invalid() {
            let len = GetWindowTextLengthW(edit);
            let mut buf = vec![0u16; len as usize + 1];
            GetWindowTextW(edit, &mut buf);
            *PW_TEXT.lock_recover() = Some(String::from_utf16_lossy(&buf[..len as usize]));
        }
        PW_OK.store(true, Ordering::SeqCst);
    }
    let _ = DestroyWindow(hwnd);
    PostQuitMessage(0);
}

#[cfg(windows)]
static PW_DONE: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static PW_OK: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static PW_TEXT: Mutex<Option<String>> = Mutex::new(None);
#[cfg(windows)]
static PW_LABEL: Mutex<String> = Mutex::new(String::new());

/// Спросить пароль (модально). Some — «ОК», None — отмена/Esc.
/// Не-Windows: Win32-диалог ввода пароля недоступен (в GUI пароль вводится
/// оверлеем приложения; CLI-подсказка остаётся Windows-фичей).
#[cfg(not(windows))]
pub fn prompt_password(_title: &str, _label: &str) -> Option<String> {
    None
}

#[cfg(windows)]
pub fn prompt_password(title: &str, label: &str) -> Option<String> {
    set_ui_light(!crate::settings::Settings::load().dark_theme);
    PW_DONE.store(false, Ordering::SeqCst);
    PW_OK.store(false, Ordering::SeqCst);
    *PW_TEXT.lock_recover() = None;
    *PW_LABEL.lock_recover() = label.to_string();

    let module = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None) }
        .unwrap_or_default();
    let class_name = pw("AuraArcPwPrompt");
    let cursor: HCURSOR =
        unsafe { LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_ARROW) }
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
        let _ =
            windows::Win32::UI::WindowsAndMessaging::AdjustWindowRectEx(&mut wr, style, false, ex);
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
        let _ = SendMessageW(
            edit,
            windows::Win32::UI::WindowsAndMessaging::WM_SETFONT,
            WPARAM(stock.0 as usize),
            LPARAM(0),
        );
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
        PW_TEXT.lock_recover().take()
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Любое закрытие активного окна прогресса просит отмену и закрывает окно;
// работа и очистка продолжаются на worker-потоке.
#[cfg(test)]
mod progress_close_policy_tests {
    use super::{progress_close_action, ProgressCloseAction, Shared};
    use std::sync::Arc;

    #[test]
    fn cli_close_and_worker_completion_are_linearized() {
        let completed = Shared::new(false);
        assert!(completed.try_claim_completion());
        completed.request_cancel();
        assert!(!completed.is_cancelling());

        let cancelled = Shared::new(false);
        cancelled.request_cancel();
        assert!(cancelled.is_cancelling());
        assert!(!cancelled.try_claim_completion());
        assert!(!cancelled.is_done());
    }

    #[test]
    fn simultaneous_cli_close_and_completion_have_a_single_winner() {
        for _ in 0..8 {
            let shared = Shared::new(false);
            let start = Arc::new(std::sync::Barrier::new(3));

            let cancel_shared = shared.clone();
            let cancel_start = start.clone();
            let cancel_thread = std::thread::spawn(move || {
                cancel_start.wait();
                cancel_shared.request_cancel();
            });

            let complete_shared = shared.clone();
            let complete_start = start.clone();
            let complete_thread = std::thread::spawn(move || {
                complete_start.wait();
                complete_shared.try_claim_completion()
            });

            start.wait();
            cancel_thread.join().unwrap();
            let claimed = complete_thread.join().unwrap();
            assert_eq!(claimed, !shared.is_cancelling());
        }
    }

    #[test]
    fn busy_close_requests_cancel_and_closes_immediately() {
        assert_eq!(
            progress_close_action(true, false),
            ProgressCloseAction::CancelAndClose
        );
        assert_eq!(
            progress_close_action(false, false),
            ProgressCloseAction::CancelAndClose
        );
        assert_eq!(
            progress_close_action(true, true),
            ProgressCloseAction::Close
        );
        assert_eq!(
            progress_close_action(false, true),
            ProgressCloseAction::Close
        );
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
        let d = std::env::temp_dir().join(format!(
            "AuraArcCancelTest-{tag}-{}-{ms}",
            std::process::id()
        ));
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
            targets: Arc::new(HashSet::new()),
            // журнал операции: созданные НАМИ записи (win-нормализованные)
            journal: Arc::new(std::sync::Mutex::new(
                [
                    "partial2.bin".to_string(),
                    "new\\sub\\partial.bin".to_string(),
                ]
                .into_iter()
                .collect(),
            )),
        };
        run_cleanup(&plan);

        // прежнее — на месте, созданное — удалено
        assert!(d.join("my.aura").exists(), "архив должен уцелеть");
        assert!(
            d.join("user.txt").exists(),
            "файлы пользователя должны уцелеть"
        );
        assert!(
            d.join("old/nested/data.bin").exists(),
            "вложенное прежнее должно уцелеть"
        );
        assert!(
            !d.join("partial2.bin").exists(),
            "созданный файл должен быть удалён"
        );
        assert!(
            !d.join("new").exists(),
            "созданный каталог должен быть удалён"
        );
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
            targets: Arc::new(HashSet::new()),
            // Раунд 58 (43): аудит A-1 — без журнала (файл не писался
            // операцией) ничего не удаляется: защита параллельных операций
            journal: Arc::new(std::sync::Mutex::new(Default::default())),
        });

        assert!(
            d.join("docs/note.txt").exists(),
            "каталог из снапшота не должен удаляться"
        );
        assert!(
            d.join("docs/extracted.txt").exists(),
            "файл параллельной операции (не в журнале) не удаляется"
        );
        // а с журналом — удаляется
        run_cleanup(&CancelCleanup::Dest {
            dir: d.clone(),
            keep: Arc::new(Default::default()),
            targets: Arc::new(HashSet::new()),
            journal: Arc::new(std::sync::Mutex::new(
                ["docs\\extracted.txt".to_string()].into_iter().collect(),
            )),
        });
        assert!(
            !d.join("docs/extracted.txt").exists(),
            "созданное в существующем каталоге удаляется по журналу"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn targeted_cleanup_scoped_to_targets() {
        let d = tmp("targeted_scope");
        // чужие предсуществующие: одноимённый файл в чужой подпапке и
        // пустой чужой каталог — точечный keep их не покрывает
        std::fs::create_dir_all(d.join("other")).unwrap();
        std::fs::write(d.join("other/note.txt"), b"user").unwrap();
        std::fs::create_dir(d.join("empty_user")).unwrap();
        // предсуществующие цель и каталог цели (как dest_keep по листингу)
        std::fs::create_dir(d.join("docs")).unwrap();
        std::fs::write(d.join("note.txt"), b"overwritten").unwrap();
        // созданная операция цель внутри существующего каталога
        std::fs::write(d.join("docs/new.txt"), b"new").unwrap();

        run_cleanup(&CancelCleanup::Dest {
            dir: d.clone(),
            keep: Arc::new(
                [PathBuf::from("note.txt"), PathBuf::from("docs")]
                    .into_iter()
                    .collect(),
            ),
            targets: Arc::new(
                [
                    PathBuf::from("note.txt"),
                    PathBuf::from("docs"),
                    PathBuf::from("docs/new.txt"),
                ]
                .into_iter()
                .collect(),
            ),
            journal: Arc::new(std::sync::Mutex::new(
                ["note.txt".to_string(), "docs\\new.txt".to_string()]
                    .into_iter()
                    .collect(),
            )),
        });

        assert!(
            d.join("other/note.txt").exists(),
            "одноимённый чужой файл вне целей не удаляется"
        );
        assert!(
            d.join("empty_user").exists(),
            "пустой чужой каталог вне целей не удаляется"
        );
        assert!(
            d.join("note.txt").exists(),
            "предсуществующая цель из keep не удаляется"
        );
        assert!(
            !d.join("docs/new.txt").exists(),
            "созданная цель по журналу удаляется"
        );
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
    fn replacement_cleanup_restores_old_and_removes_new_outputs() {
        let d = tmp("replace");
        let old = d.join("archive.aura");
        let backup = d.join("archive.aura.backup");
        let new_output = d.join("archive-2.aura");
        let partial = d.join("partial.tmp");
        std::fs::write(&backup, b"old archive").unwrap();
        std::fs::write(&old, b"new archive").unwrap();
        std::fs::write(&new_output, b"new second volume").unwrap();
        std::fs::write(&partial, b"unfinished").unwrap();

        run_cleanup(&CancelCleanup::ReplaceFiles {
            temporary: vec![partial.clone()],
            replacements: vec![
                FileReplacement {
                    target: old.clone(),
                    backup: backup.clone(),
                    had_original: true,
                },
                FileReplacement {
                    target: new_output.clone(),
                    backup: d.join("unused.backup"),
                    had_original: false,
                },
            ],
        });

        assert_eq!(std::fs::read(&old).unwrap(), b"old archive");
        assert!(!backup.exists());
        assert!(!new_output.exists());
        assert!(!partial.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn replacement_cleanup_keeps_original_when_backup_was_not_moved() {
        let d = tmp("replace_before_move");
        let target = d.join("archive.aura");
        std::fs::write(&target, b"untouched").unwrap();
        run_cleanup(&CancelCleanup::ReplaceFiles {
            temporary: Vec::new(),
            replacements: vec![FileReplacement {
                target: target.clone(),
                backup: d.join("missing.backup"),
                had_original: true,
            }],
        });
        assert_eq!(std::fs::read(&target).unwrap(), b"untouched");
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
            file_bytes_done: if done { file_size } else { 0 },
            done,
        }
    }

    #[test]
    fn partial_updates_for_same_file_keep_estimation_clock() {
        let shared = Shared::new(true);
        shared.ui.lock_recover().bytes_total = 64 * 1024 * 1024;

        shared.apply_progress(&progress("Game.ucas", 0, 4 * 1024 * 1024, false));
        let anchor = std::time::Instant::now() - Duration::from_secs(2);
        *shared.cur_start.lock_recover() = anchor;
        let before = shared.estimate_bytes();

        // HYBR emits cumulative partial offsets as `.ucas` is read. An update
        // must not restart the per-file interpolation at zero every few MiB.
        shared.apply_progress(&progress("Game.ucas", 0, 8 * 1024 * 1024, false));

        assert_eq!(*shared.cur_start.lock_recover(), anchor);
        assert!(
            shared.estimate_bytes() >= before,
            "same-file partial progress regressed"
        );
    }

    #[test]
    fn new_file_starts_a_fresh_estimation_clock_after_completed_bytes() {
        let shared = Shared::new(true);
        shared.ui.lock_recover().bytes_total = 64 * 1024 * 1024;

        shared.apply_progress(&progress("Game.ucas", 0, 8 * 1024 * 1024, false));
        let old_anchor = std::time::Instant::now() - Duration::from_secs(10);
        *shared.cur_start.lock_recover() = old_anchor;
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

        assert!(*shared.cur_start.lock_recover() > old_anchor);
        assert!(shared.estimate_bytes() >= (8 * 1024 * 1024) as f64);
    }

    #[test]
    fn final_archive_write_is_indeterminate_until_done() {
        let shared = Shared::new(true);
        {
            let mut ui = shared.ui.lock_recover();
            ui.stage = "Синхронизация с диском".into();
            ui.file = "archive.aura".into();
            ui.bytes_total = 100;
            ui.bytes_done = 100;
            ui.file_bytes_done = 42;
        }

        let status = shared.status();
        assert_eq!(status.phase, crate::op_status::OpPhase::Syncing);
        assert_eq!(status.overall, crate::op_status::BarMode::Indeterminate);
        assert_eq!(status.headline, "Сброс на диск");
        // Честной доли здесь нет: 99% выглядели бы как застывший прогресс.
        assert_eq!(shared.percent(), 0.0);

        // Сохранение архива: байты записи растут, но 100% ещё рано.
        {
            let mut ui = shared.ui.lock_recover();
            ui.stage = "Сохранение архива".into();
            ui.file_done = true;
        }
        let status = shared.status();
        assert_eq!(status.phase, crate::op_status::OpPhase::Writing);
        assert!(status.overall_label.starts_with("Записано"));
        assert_eq!(shared.percent(), 0.0);

        // Завершение приходит отдельным событием — только тогда 100%.
        {
            let mut ui = shared.ui.lock_recover();
            ui.done = true;
            ui.stage = "Готово".into();
        }
        assert_eq!(shared.percent(), 100.0);
        assert!(shared.can_close());
    }

    #[test]
    fn silent_core_switches_the_cli_window_to_working_state() {
        let shared = Shared::new(true);
        {
            let mut ui = shared.ui.lock_recover();
            ui.stage = "Сохранение архива".into();
            ui.file = "archive.aura".into();
            ui.bytes_total = 4096;
            ui.bytes_done = 4096;
        }
        // Событий давно не было: ядро пишет футер/сбрасывает на диск.
        *shared.last_event_at.lock_recover() =
            Some(std::time::Instant::now() - crate::op_status::QUIET_AFTER * 2);
        let status = shared.status();
        assert!(status.quiet);
        assert!(status
            .activity_text(Duration::from_secs(7))
            .starts_with("Работает…"));
        assert_eq!(
            crate::op_status::tick_action(&status),
            crate::op_status::TickAction::Repaint
        );
    }
}
