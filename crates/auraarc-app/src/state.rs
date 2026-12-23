//! Состояние приложения AuraArc и все действия пользователя.

use auraarc_core::archives::{
    list_entries_with_secret, ArchiveEntry, AuraAuth, CompressMethod, CompressOptions, Format,
};
use gpui::{App, AppContext as _, AsyncWindowContext, Context, Entity, Global, WeakEntity, Window};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::notification::Notification;
use gpui_component::searchable_list::{SearchableListDelegate, SearchableListItem};
use gpui_component::select::{SelectEvent, SelectState};
use gpui_component::slider::{SliderEvent, SliderState};
use gpui_component::WindowExt;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

use crate::assoc;
use crate::dialog;
use crate::ops::{self, OpEvent, OpHandle};
use crate::rewrite;
use crate::settings::Settings;
use auraarc_core::signer::{SignAlg, Signer, SoftwareSigner};
use auraarc_ui::i18n::tr;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Раунд 58 (66): отложенное действие — хранилище было заблокировано,
/// после разблокировки действие выполняется само.
#[derive(Clone, Debug)]
pub enum PendingUnlock {
    /// Открыть архив (open_archive сам пройдёт гейт).
    Open(PathBuf),
    /// Извлечь KEM-архив в dir.
    Extract {
        path: PathBuf,
        dir: PathBuf,
        selected: Option<Vec<u32>>,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct RecentArchiveInfo {
    pub size: Option<u64>,
    pub needs_unlock: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Home,
    Browse,
    Create,
    Sfx,
    Settings,
    Keys,
}

// Чистая логика «Обзора» (фильтр/сортировка/история) живёт в browse_state;
// реэкспорт сохраняет прежние пути crate::state::{Filter, SortKey, ...}.
pub use crate::browse_state::{compute_browse_view, BrowseState, Filter, SortKey};

// Действия браузера архива (клавиатура + контекстное меню) и модальных
// оверлеев: Esc закрывает оверлей пароля либо конфликт файлов.
gpui::actions!(
    auraarc,
    [
        BrowseEnter,
        BrowseBack,
        BrowseForward,
        BrowseUpLevel,
        BrowseSelectAll,
        BrowsePreview,
        BrowseExtractSel,
        BrowseDelete,
        BrowseCursorUp,
        BrowseCursorDown,
        BrowseCursorUpExtend,
        BrowseCursorDownExtend,
        BrowseHome,
        BrowseEnd,
        BrowsePageUp,
        BrowsePageDown,
        BrowseRename,
        OverlayCancel,
        OverlayFocusNext,
        OverlayFocusPrev
    ]
);

/// Штамп файла архива (размер, время изменения) для watcher'а внешних
/// изменений: расхождение с сохранённым при открытии/перечитывании
/// означает, что архив изменили извне (другой программой).
fn archive_stamp(path: &std::path::Path) -> Option<(u64, Option<std::time::SystemTime>)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

/// Открыть файл программой по умолчанию для превью. Платформенная
/// точка расширения мультиплатформенной сборки: Windows — ShellExecuteW
/// (строку не интерпретирует, в отличие от прежнего `cmd /C start`),
/// macOS — `open`, остальные — `xdg-open`.
fn open_default_app(path: &std::path::Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        use windows::core::PCWSTR;
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let rc = unsafe {
            ShellExecuteW(
                windows::Win32::Foundation::HWND::default(),
                PCWSTR::null(),
                PCWSTR::from_raw(wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if rc.0 as isize <= 32 {
            crate::startup::log(&format!(
                "открыть {}: ShellExecuteW код {}",
                path.display(),
                rc.0 as isize
            ));
            return Err(format!("код {}", rc.0 as isize));
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        match std::process::Command::new("open").arg(path).status() {
            Ok(st) if st.success() => Ok(()),
            Ok(st) => Err(format!("«open» завершился с {st}")),
            Err(e) => Err(format!("не удалось запустить «open»: {e}")),
        }
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        match std::process::Command::new("xdg-open").arg(path).status() {
            Ok(st) if st.success() => Ok(()),
            Ok(st) => Err(format!("«xdg-open» завершился с {st}")),
            Err(e) => Err(format!("не удалось запустить «xdg-open»: {e}")),
        }
    }
}

/// Уникальный временный каталог для превью файлов из архива.
/// Имя со случайным суффиксом (tempfile) вместо предсказуемого
/// pid-ms-seq: локальный процесс не может заранее подложить симлинк.
/// Префикс с pid главного процесса сохраняет работу cleanup по маске.
fn preview_dir() -> Result<PathBuf, String> {
    let prefix = format!("AuraArcPreview-{}-", std::process::id());
    let dir = tempfile::Builder::new()
        .prefix(&prefix)
        .tempdir()
        .map_err(|e| format!("Не удалось создать временный каталог превью: {e}"))?;
    // keep(): каталог НЕ удаляем при drop — внешняя программа ещё
    // читает файл; уборка — cleanup_previews/cleanup_own_previews.
    Ok(dir.keep())
}

/// Проверка нового имени листа записи при переименовании: один компонент
/// пути, без запрещённых в Windows символов, зарезервированных имён
/// устройств и хвостовых точки/пробела (их обрежет ФС молча).
fn validate_rename_leaf(name: &str) -> Result<String, String> {
    let t = name.trim();
    if t.is_empty() {
        return Err("Имя не может быть пустым".into());
    }
    if t == "." || t == ".." {
        return Err("Недопустимое имя".into());
    }
    if t.chars().any(|c| {
        matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || (c as u32) < 32
    }) {
        return Err("Недопустимые символы в имени: / \\ : * ? \" < > |".into());
    }
    if t.ends_with('.') || t.ends_with(' ') {
        return Err("Имя не должно заканчиваться точкой или пробелом".into());
    }
    let stem = t
        .split('.')
        .next()
        .unwrap_or(t)
        .trim_end_matches(['.', ' '])
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        return Err("Зарезервированное имя Windows".into());
    }
    Ok(t.to_string())
}

/// Расширения, открытие которых во внешней программе исполняет код:
/// превью таких файлов требует явного подтверждения пользователя.
fn is_executable_entry(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or("").to_lowercase();
    matches!(
        ext.as_str(),
        "exe"
            | "scr"
            | "bat"
            | "cmd"
            | "com"
            | "msi"
            | "ps1"
            | "vbs"
            | "vbe"
            | "js"
            | "jse"
            | "wsf"
            | "wsh"
            | "jar"
            | "lnk"
    )
}

/// Диалог конфликта файлов при извлечении в непустой каталог.
#[derive(Clone)]
pub struct OverwritePrompt {
    pub path: PathBuf,
    pub dir: PathBuf,
    pub selected: Option<Vec<u32>>,
    /// Сколько распаковываемых файлов уже существуют в каталоге.
    pub conflicts: usize,
    /// Сколько файлов всего распаковывается.
    pub total: usize,
    /// Индексы записей-конфликтов (файлы, которые будут перезаписаны).
    pub conflict_files: Vec<u32>,
}

/// Подсчёт конфликтов: файлы архива, которые уже есть в каталоге назначения.
/// pw — пароль зашифрованного архива (для открыых — None).
/// Возвращает (число конфликтов, их индексы, всего файлов).
fn overwrite_conflicts(
    path: &std::path::Path,
    dir: &std::path::Path,
    selected: Option<&Vec<u32>>,
    pw: Option<&str>,
) -> (usize, Vec<u32>, usize) {
    overwrite_conflicts_secret(
        path,
        dir,
        selected,
        pw.map(|p| auraarc_core::aura::AuraSecret::Password(p.to_string()))
            .as_ref(),
    )
}

/// Раунд 58 (66): подсчёт конфликтов с явным секретом — KEM-архив
/// запечатан, список читается только с ключом.
fn overwrite_conflicts_secret(
    path: &std::path::Path,
    dir: &std::path::Path,
    selected: Option<&Vec<u32>>,
    secret: Option<&auraarc_core::aura::AuraSecret>,
) -> (usize, Vec<u32>, usize) {
    let entries = match auraarc_core::archives::list_entries_with_secret(path, secret) {
        Ok(e) => e,
        Err(_) => return (0, Vec::new(), 0),
    };
    count_overwrite_conflicts(&entries, dir, selected)
}

/// Подсчёт конфликтов по уже загруженному списку записей (без перечитывания
/// архива с диска — «Обзор» держит полный список открытого архива).
fn count_overwrite_conflicts(
    entries: &[ArchiveEntry],
    dir: &std::path::Path,
    selected: Option<&Vec<u32>>,
) -> (usize, Vec<u32>, usize) {
    let mut conflicts = 0usize;
    let mut conflict_files = Vec::new();
    let mut total = 0usize;
    for e in entries {
        if e.is_dir {
            continue;
        }
        if let Some(sel) = selected {
            if !sel.contains(&e.index) {
                continue;
            }
        }
        total += 1;
        if dir.join(&e.path).exists() {
            conflicts += 1;
            conflict_files.push(e.index);
        }
    }
    (conflicts, conflict_files, total)
}

pub struct RunningOp {
    pub id: u64,
    pub label: String,
    pub started: Instant,
    // Живой прогресс (обновляется событиями Progress).
    pub stage: String,
    pub file: String,
    pub index: u64,
    pub bytes_done: u64,
    pub file_size: Option<u64>,
    pub file_bytes_done: u64,
    /// Текущая запись завершена; не означает завершение всей операции.
    pub done: bool,
    pub bytes_total: Option<u64>,
    pub entries_total: Option<u64>,
    pub cancel: ops::CancelToken,
    pub pause: ops::PauseToken,
    /// Папка результата: после успеха предложить открыть её.
    pub result_folder: Option<PathBuf>,
    /// Успешное изменение текущего архива требует перечитать список.
    pub reload_on_success: bool,
    /// Упаковка может продолжаться в отдельном окне после закрытия главного.
    pub allow_main_close: bool,
    /// Отдельное окно прогресса; None — использовать оверлей GPUI.
    pub window: Option<crate::cliwin::GuiWindow>,
    /// Время последнего события прогресса: тишина ядра в оверлее главного
    /// окна означает «Работает…», а не зависание.
    pub last_event_at: Instant,
}

impl RunningOp {
    /// Этап для статуса: до первого события ядра — читаемая подпись
    /// операции («Сжатие», «Извлечение»), без многоточия.
    pub fn stage_for_status(&self) -> &str {
        if self.stage.is_empty() {
            self.label.trim_end_matches('…')
        } else {
            &self.stage
        }
    }

    /// Тишина ядра для этой операции.
    ///
    /// `done` здесь означает лишь конец текущей записи, а не всей
    /// операции: после последнего файла ещё идут сжатие, запись футера,
    /// fsync и замена файла. Поэтому тишину считаем всегда по последнему
    /// событию, иначе финальная пауза снова выглядела бы зависшей.
    pub fn quiet(&self) -> std::time::Duration {
        self.last_event_at.elapsed()
    }

    /// Честный статус для оверлея/строки состояния (см. `op_status`).
    pub fn status(&self) -> crate::op_status::OperationStatus {
        let stage = self.stage_for_status();
        let input = crate::op_status::StatusInput {
            stage,
            file: &self.file,
            file_bytes_done: self.file_bytes_done,
            file_size: self.file_size,
            file_done: self.done,
            entries_done: self.index,
            entries_total: self.entries_total.unwrap_or(0),
            bytes_done: self.bytes_done,
            bytes_total: self.bytes_total.unwrap_or(0),
            // `RunningOp.done` — «текущая запись прочитана»; вся операция
            // завершается удалением из списка, поэтому здесь она активна.
            done: false,
            cancelling: self.cancel.load(std::sync::atomic::Ordering::SeqCst),
            paused: self.pause.load(std::sync::atomic::Ordering::SeqCst),
            quiet: self.quiet(),
        };
        crate::op_status::OperationStatus::evaluate(&input)
    }
}

/// Режим операции, для которой запрошен пароль.
#[derive(Clone, Copy, PartialEq)]
pub enum PwMode {
    Extract,
    Test,
    /// Открыть запароленный архив для просмотра.
    Browse,
    /// Удалить выбранные записи (indices в selected).
    Delete,
    /// Добавить файлы (пути в extra).
    Add,
    /// Раунд 58 (41): GC tombstones — физическая перепаковка.
    Gc,
    /// Переименование записи (пара старого/нового имени — в PwPrompt::rename).
    Rename,
}

/// Данные оверлея ввода пароля.
#[derive(Clone)]
pub struct PwPrompt {
    pub path: PathBuf,
    pub dir: PathBuf,
    pub selected: Option<Vec<u32>>,
    /// Дополнительные данные режима (файлы для добавления).
    pub extra: Vec<PathBuf>,
    /// Режим Rename: (старое полное имя записи, новое полное имя).
    pub rename: Option<(String, String)>,
    pub mode: PwMode,
}

/// Слабая ссылка на состояние приложения для колбэков без доступа к Entity.
pub struct AppRef(pub WeakEntity<AuraApp>);
impl Global for AppRef {}

/// Удерживает модель приложения, пока упаковка живёт после закрытия главного окна.
pub struct AppRetainer {
    /// Само хранение Entity в глобальном состоянии и есть удержание:
    /// поле не читается, поэтому глушим dead_code (снимать нельзя —
    /// тогда приложение умрёт вместе с главным окном).
    #[allow(dead_code)]
    pub app: Option<Entity<AuraApp>>,
    pub main_window_closed: bool,
}
impl Global for AppRetainer {}

/// Запись готового .aura в конструкторе (раунд 59, дополнение):
/// путь внутри архива («/»-разделители) — ключ свойств файла
/// (ярлык/запуск), размер и признак каталога — для списка содержимого.
#[derive(Clone, Debug)]
pub struct SfxAuraEntryInfo {
    pub rel_path: String,
    pub size: u64,
    pub is_dir: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SfxFileProperties {
    /// Запустить этот файл после установки.
    pub run_after_install: bool,
    pub desktop_shortcut: bool,
    pub startmenu_shortcut: bool,
    pub shortcut_name: String,
    pub arguments: String,
}

/// Рассчитать имена корней по тем же правилам коллизий, что и
/// auraarc-core::aura::collect_entries. Индекс сохраняет первый совпавший
/// корень, если пользователь добавил пересекающиеся пути.
fn sfx_archive_roots(sources: &[PathBuf]) -> HashMap<PathBuf, (usize, String)> {
    let mut roots = HashMap::new();
    let mut used = HashSet::new();
    for (index, source) in sources.iter().enumerate() {
        let Some(base) = source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            continue;
        };
        let mut name = base.clone();
        let mut suffix = 1u32;
        while used.contains(&name.to_lowercase()) {
            name = match base.rfind('.') {
                Some(pos) if pos > 0 && base.len() - pos <= 6 => {
                    format!("{} ({suffix}){}", &base[..pos], &base[pos..])
                }
                _ => format!("{base} ({suffix})"),
            };
            suffix += 1;
        }
        used.insert(name.to_lowercase());

        if !sfx_is_reparse(source) {
            roots.entry(source.clone()).or_insert((index, name));
        }
    }
    roots
}

/// Найти путь файла в архиве по корням за O(глубины пути), а не
/// O(числа выбранных файлов × числа корней источников).
fn sfx_archive_target(
    roots: &HashMap<PathBuf, (usize, String)>,
    file: &std::path::Path,
) -> Option<String> {
    let mut matched: Option<(usize, &std::path::Path, &str)> = None;
    let mut current = Some(file);
    while let Some(path) = current {
        if let Some((index, name)) = roots.get(path) {
            let is_first_root = matched
                .as_ref()
                .is_none_or(|(matched_index, _, _)| index < matched_index);
            if is_first_root {
                matched = Some((*index, path, name));
            }
        }
        current = path.parent();
    }

    let (_, root, name) = matched?;
    if root == file {
        Some(name.to_string())
    } else {
        Some(
            std::path::Path::new(name)
                .join(file.strip_prefix(root).ok()?)
                .to_string_lossy()
                .into_owned(),
        )
    }
}

/// Раунд 59 (10.4a, дополнение): содержимое готового .aura одним чтением
/// индекса (пароль — из поля конструктора; без пароля запечатанный архив
/// честно даёт ошибку, которую показывает страница SFX).
fn sfx_aura_listing(
    path: &std::path::Path,
    password: Option<&str>,
) -> Result<Vec<SfxAuraEntryInfo>, String> {
    let secret = password.map(|p| auraarc_core::aura::AuraSecret::Password(p.to_string()));
    let entries = list_entries_with_secret(path, secret.as_ref())?;
    Ok(entries
        .into_iter()
        .map(|e| SfxAuraEntryInfo {
            rel_path: e.path.trim_end_matches('/').to_string(),
            size: e.size,
            is_dir: e.is_dir,
        })
        .collect())
}

/// Превратить свойства одного файла payload (относительный путь уже с
/// «\») в записи RunProgram и ShortcutSpec. Общая логика сборки из файлов
/// и из готового .aura (раунд 59, дополнение).
fn sfx_apply_file_properties(
    properties: &SfxFileProperties,
    relative: &str,
    ico_b64: &str,
    run_programs: &mut Vec<String>,
    shortcuts: &mut Vec<auraarc_core::sfx::ShortcutSpec>,
) {
    let target = format!("%TARGET%\\{relative}");
    let args = properties.arguments.trim().to_string();
    if properties.run_after_install {
        let mut command = format!("\"{target}\"");
        if !args.is_empty() {
            command.push(' ');
            command.push_str(&args);
        }
        run_programs.push(command);
    }
    if properties.desktop_shortcut || properties.startmenu_shortcut {
        let name = if properties.shortcut_name.trim().is_empty() {
            // Относительный путь здесь строковый с «\» на любой платформе:
            // имя файла режется по обоим разделителям, а не через Path
            // (на Linux «\» — не разделитель, тест это ловил).
            let file_name = relative
                .split(|c| c == '\\' || c == '/')
                .last()
                .unwrap_or(relative);
            let stem = match file_name.rfind('.') {
                Some(pos) if pos > 0 => &file_name[..pos],
                _ => file_name,
            };
            if stem.is_empty() {
                relative.to_string()
            } else {
                stem.to_string()
            }
        } else {
            properties.shortcut_name.trim().to_string()
        };
        let icon = if ico_b64.is_empty() {
            String::new()
        } else {
            target.clone()
        };
        if properties.desktop_shortcut {
            shortcuts.push(auraarc_core::sfx::ShortcutSpec {
                loc: "desktop".into(),
                name: name.clone(),
                target: target.clone(),
                args: args.clone(),
                icon: icon.clone(),
            });
        }
        if properties.startmenu_shortcut {
            shortcuts.push(auraarc_core::sfx::ShortcutSpec {
                loc: "startmenu".into(),
                name,
                target,
                args,
                icon,
            });
        }
    }
}

pub(crate) fn sfx_is_reparse(path: &std::path::Path) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return true;
    };
    sfx_metadata_is_reparse(&metadata)
}

pub(crate) fn sfx_is_real_dir(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|metadata| metadata.is_dir() && !sfx_metadata_is_reparse(&metadata))
        .unwrap_or(false)
}

fn sfx_metadata_is_reparse(metadata: &std::fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

pub struct AuraApp {
    pub page: Page,
    pub dropping: bool,

    // Обзор архива
    pub entries: Vec<ArchiveEntry>,
    pub arc_path: Option<PathBuf>,
    pub arc_title: String,
    pub arc_method: String,
    /// Состояние вида/навигации «Обзора» (папка, история, фильтр, поиск,
    /// выделение, курсор, кэш списка, поколение листинга).
    pub browse: BrowseState,
    /// Фокус-хэндл контейнера «Обзора» (track_focus + key_context
    /// "Browse"): клавиатурные действия работают только внутри страницы.
    pub browse_focus: gpui::FocusHandle,
    /// При входе на «Обзор» фокус ставится один раз в render.
    pub browse_focus_pending: bool,
    /// Подтверждение удаления: индексы записей, ждущие решения пользователя.
    pub delete_confirm: Option<Vec<u32>>,
    /// «Извлечь» из «Недавних»: извлечь архив сразу после его открытия
    /// (в т.ч. после ввода пароля / фоновой загрузки списка).
    pub pending_extract: Option<PathBuf>,
    /// Открытая карточка свойств записи (индекс записи в entries).
    pub entry_props: Option<u32>,
    /// Подтверждение открытия исполняемого файла из архива (индексы вызова).
    pub preview_confirm: Option<Vec<u32>>,
    /// Открыт оверлей переименования записи (индекс записи в entries).
    pub rename_entry: Option<u32>,
    /// Поле нового имени в оверлее переименования.
    pub rename_input: Entity<InputState>,
    /// Штамп открытого архива (размер, время изменения) для watcher'а
    /// внешних изменений: список перечитывается при расхождении.
    pub arc_stamp: Option<(u64, Option<std::time::SystemTime>)>,
    /// Троттлинг проверки watcher'а (не чаще раза в 2 секунды).
    pub arc_watch_at: Instant,
    /// Кэш классификации открытого архива для drag-out (ML-KEM / парольный):
    /// без файловых проб на каждый mousedown по строке.
    pub arc_is_kem: bool,
    pub arc_password_required: bool,
    /// Раунд 67: метаданные открытого архива (включая статус подписи .aura).
    pub arc_meta: Option<auraarc_core::archives::ArchiveMeta>,
    /// Drag-out заблокирован отсутствием KEM-ключа (тост — после update).
    pub drag_kem_missing: bool,
    pub search: Entity<InputState>,

    // Создание архива
    pub sources: Vec<PathBuf>,
    pub fmt: Format,
    pub out: Entity<InputState>,
    pub level: Entity<SliderState>,
    pub level_value: u32,
    /// Раунд 58 (54), аудит K-12: СВОЙ слайдер для SFX с фиксированной
    /// шкалой .aura 0–22 (общий слайдер зажимается форматом страницы
    /// «Создать»: 7z/zip → 9, и уровень 10–22 был недостижим).
    pub sfx_level: Entity<SliderState>,
    pub sfx_level_value: u32,
    /// Метод сжатия (только .aura): Авто = best-of zstd+LZMA2 на чанк.
    pub compress_method: CompressMethod,
    /// Раунд 58 (51): правка готового SFX — путь установщика и его
    /// исходный конфиг (база для обновления). None — обычная сборка.
    pub sfx_edit_path: Option<std::path::PathBuf>,
    pub sfx_edit_cfg: Option<auraarc_core::sfx::SfxConfig>,
    /// Раунд 58 (53): правка содержимого payload — список записей и
    /// отложенные изменения (замены/добавления/удаления).
    pub sfx_payload_files: Vec<(String, u64)>,
    /// Раунд 58 (64): payload установщика запечатан (зашифрован) —
    /// список появится после ввода пароля в поле SFX (Enter перечитает)
    pub sfx_payload_locked: bool,
    pub sfx_replace: Vec<(String, std::path::PathBuf)>,
    pub sfx_add: Vec<std::path::PathBuf>,
    pub sfx_remove: Vec<String>,
    /// Этап 6: дедупликация FastCDC (только для .aura).
    pub dedup: bool,
    /// Раунд 58 (47): шифрование ML-KEM вместо пароля (только .aura,
    /// ключ из настроек).
    pub encrypt_ml_kem: bool,
    /// Раунд 58 (52), аудит K-3: выбранный ключ — по ПУТИ файла (индекс
    /// сбивался при активации/удалении ключей из контейнера).
    pub create_kem_pick: Option<String>,
    /// Раунд 58 (57), аудит K-8: выбранный ЧУЖОЙ публичный ключ (отпечаток
    /// записи хранилища без файла) — архив для получателя.
    pub create_kem_pub_fp: Option<String>,
    /// Раунд 54: размер тома многотомного .aura в МиБ (0 = однотомный).
    pub volume_mib: u64,
    /// Раунд 55: слайдер томов 0..8 ГиБ (МиБ).
    pub volume: Entity<SliderState>,

    // SFX-установщик
    pub sfx_title: Entity<InputState>,
    pub sfx_begin: Entity<InputState>,
    pub sfx_path: Entity<InputState>,
    pub sfx_file_args: Entity<InputState>,
    pub sfx_shortcut_name: Entity<InputState>,
    pub sfx_selected_file: Option<PathBuf>,
    pub sfx_file_properties: HashMap<PathBuf, SfxFileProperties>,
    pub sfx_expanded_dirs: HashSet<PathBuf>,
    pub sfx_dir_children: HashMap<PathBuf, Vec<PathBuf>>,
    pub sfx_file_run_after_install: bool,
    pub sfx_file_desktop_shortcut: bool,
    pub sfx_file_startmenu_shortcut: bool,
    pub sfx_fin: Entity<InputState>,
    pub sfx_out: Entity<InputState>,
    pub sfx_image: Entity<InputState>,
    /// Раунд 57 (10.2): иконка установщика (.ico) — exe, окна и ярлыки.
    pub sfx_ico: Entity<InputState>,
    pub sfx_readme: Entity<InputState>,
    pub sfx_license: Entity<InputState>,
    /// Раунд 56: пароль payload (шифрование .aura) и лицензионные ключи.
    pub sfx_pw: Entity<InputState>,
    pub sfx_keys: Entity<InputState>,
    pub run_wait: bool,
    pub auto_start: bool,
    pub silent: bool,
    pub elevation: bool,
    pub uninstall: bool,
    /// Обычный SFX — только распаковка (без шагов установки).
    pub plain_sfx: bool,
    /// SFX-модуль карточек установщика: "glass" | "classic".
    pub sfx_module: String,
    /// Раунд 59 (10.4a): источник payload конструктора: "files" | "aura".
    pub sfx_source_mode: String,
    /// Выбранный готовый .aura (любой том набора — остальные найдутся рядом).
    pub sfx_aura_path: Option<PathBuf>,
    /// Раунд 59 (10.4a): подпись выбранного .aura (число томов, размер).
    pub sfx_aura_info: String,
    /// Раунд 59 (10.4a, дополнение): содержимое готового .aura списком —
    /// без него нельзя выбрать файл для ярлыка/запуска после установки.
    pub sfx_aura_entries: Vec<SfxAuraEntryInfo>,
    /// Ошибка чтения содержимого готового .aura (пусто — список актуален
    /// или ещё не читался); пароль берётся из поля пароля конструктора.
    pub sfx_aura_entries_error: String,
    /// Раунд 59 (10.4a): размещение payload — "embedded" | "external".
    /// Многотомник при "embedded" по определению собирается «первый том
    /// внутри, остальные рядом» — отдельного режима для этого нет.
    pub sfx_placement: String,
    /// Раунд 59 (10.5): многотомная сборка из файлов включена.
    pub sfx_multi_volume: bool,
    /// Раунд 59 (10.5): размер тома в МиБ (текст; парсится при сборке).
    pub sfx_volume_mb: Entity<InputState>,
    /// Раунд 59 (10.4a): выпадающий список шаблонов каталога установки.
    pub sfx_path_select: Entity<SelectState<PathTemplatesDelegate>>,
    /// Значение шаблона из Select, применяемое в ближайшем render
    /// (подписка SelectEvent не имеет Window — как pw_focus_pending).
    pub sfx_path_template_pending: Option<String>,
    /// SFX подписчик: "none" | "software" | "pkcs11".
    pub sfx_signer_mode: String,
    /// CN для самоподписанного сертификата (software режим).
    pub sfx_signer_cn: Entity<InputState>,
    /// Алгоритм подписи (software режим).
    pub sfx_signer_alg: String,
    /// Путь к PKCS#11 библиотеке (pkcs11 режим).
    pub sfx_signer_pkcs11_lib: Entity<InputState>,
    /// Слот PKCS#11 (pkcs11 режим).
    pub sfx_signer_pkcs11_slot: Entity<InputState>,
    /// PIN код PKCS#11 (pkcs11 режим).
    pub sfx_signer_pkcs11_pin: Entity<InputState>,
    /// Отпечаток сертификата (pkcs11 режим).
    pub sfx_signer_cert_fp: Entity<InputState>,

    // Настройки и операции
    pub settings: Settings,
    /// Все активные операции; каждое задание имеет свой канал, токены и окно.
    pub operations: HashMap<u64, RunningOp>,
    /// ID операции, детали которой показываются в GPUI-оверлее.
    pub op_details_open: Option<u64>,
    op_seq: u64,
    /// Когда представление прогресса перерисовывалось последний раз:
    /// heartbeat идёт с периодом `op_status::TICK_PERIOD`, а не 10 Гц.
    heartbeat_at: Instant,

    /// Метаданные недавних архивов загружаются в фоновом потоке.
    pub recent_archive_info: HashMap<String, RecentArchiveInfo>,
    /// Раунд 58 (66): действие, прерванное блокировкой хранилища —
    /// после ввода мастер-пароля выполняется автоматически.
    pub pending_unlock: Option<PendingUnlock>,
    recent_info_generation: u64,

    /// Оверлей ввода пароля (извлечение/проверка зашифрованного архива).
    pub pw: Option<PwPrompt>,
    /// Диалог конфликта файлов при извлечении (заменить/пропустить/отмена).
    pub ow: Option<OverwritePrompt>,
    /// Последний запрос пароля — для повторного показа при ошибке.
    pub last_pw: Option<PwPrompt>,
    /// Последний успешно введённый пароль архива — для правки
    /// (удаление/добавление) защищённых архивов.
    pub last_password: Option<String>,
    /// Раунд 58 (39): кэш ML-KEM-ключа из файла настроек (кем-архивы).
    pub kem_key: Option<auraarc_core::kem::MlKemSecretKey>,
    /// Путь файла, из которого загружен kem_key (для инвалидации).
    pub kem_key_from: Option<String>,
    /// Раунд 58 (50): менеджер ключей — поиск по контейнеру.
    pub key_search: Entity<InputState>,
    pub key_search_text: String,
    /// Раунд 58 (50): переименование ключа (человекочитаемое имя):
    /// (путь файла ключа, поле ввода).
    pub key_rename: Option<(String, Entity<InputState>)>,
    /// Раунд 58 (50): кэш отпечатков blake3(pk)[..16] по пути файла ключа.
    pub kem_fingerprints: std::collections::HashMap<String, String>,

    // --- Раунд 58 (56), UX-4/UX-5/UX-7: зашифрованное хранилище ---
    /// Расшифрованное хранилище; None = заблокировано (или ещё не
    /// создано — тогда менеджер предлагает установить мастер-пароль).
    pub keystore: Option<auraarc_core::vault::Vault>,
    /// Мастер-пароль (в памяти, пока разблокировано — нужен для
    /// перезаписи хранилища после каждой привязки/переименования).
    pub keystore_pw: Option<zeroize::Zeroizing<String>>,
    /// Поле ввода мастер-пароля в оверлее разблокировки.
    pub keystore_unlock_input: Entity<InputState>,
    /// Галочка «Не требовать пароль при входе» (в оверлее).
    pub keystore_no_ask_toggle: bool,
    /// Открытая вкладка менеджера: 0 — ключи, 1 — сохранённые пароли.
    pub keys_tab: usize,
    /// Текст ошибки разблокировки (отображается в оверлее).
    pub keystore_error: String,
    /// Файл хранилища ещё не создан — мастер-пароль устанавливается
    /// первым вводом.
    pub keystore_missing: bool,
    /// Раунд 58 (56), UX-6: кандидаты для оверлея пароля (метка,
    /// значение «p:<текст>» — пароль, «k:<keyfile>» — ключ).
    pub pw_candidates: Vec<(String, String)>,
    /// Список кандидатов развёрнут.
    pub pw_list_open: bool,
    /// Пароль на странице «Создать» (7z/zip; пусто — без шифрования).
    pub pw_field: Entity<InputState>,
    /// ОТДЕЛЬНОЕ поле пароля оверлея (аудит: переиспользование pw_field
    /// страницы «Создать» утекало секрет между контекстами).
    pub pw_entry: Entity<InputState>,
    /// Идёт фоновая проверка пароля (повторное «Открыть» заблокировано).
    pub pw_busy: bool,
    /// Новому оверлею пароля нужен первичный фокус в поле ввода:
    /// выставляется при открытии и гасится один раз в render.
    pub pw_focus_pending: bool,

    // Кэш состояния ассоциаций (запрос в реестр на каждый кадр — расточительно)
    pub assoc_list: Vec<(String, bool)>,

    // Кэш состояния команд контекстного меню Проводника (раунд 9)
    pub menu_compress: bool,
    pub menu_extract: bool,

    /// Начатое (но не подтверждённое) перетаскивание записи в Проводник:
    /// мышь нажата на строке — ждём смещения >8px в on_mouse_move.
    pub drag_pending: Option<DragPending>,
    /// Перетаскивание только что закончилось — следующий on_click игнорировать.
    pub drag_just_done: bool,
}

/// Данные для перетаскивания выделенных записей в Проводник.
/// Секрет (пароль/ML-KEM-ключ) сюда НЕ кладём на mousedown: он резолвится
/// один раз при фактическом старте drag (смещение >8px) — без файловых
/// проб и без побочных переходов на другие страницы при обычном клике.
pub struct DragPending {
    pub archive: PathBuf,
    pub indices: Vec<u32>,
    pub paths: Vec<String>,
    /// Открытый архив — ML-KEM: при старте drag нужен ключ.
    pub need_kem: bool,
    /// Позиция мыши в координатах окна (gpui) при нажатии.
    pub start_x: f32,
    pub start_y: f32,
}

/// Раунд 59 (10.4a): элемент выпадающего списка шаблонов путей SFX.
#[derive(Clone)]
pub struct PathTemplateItem(pub String);

impl SearchableListItem for PathTemplateItem {
    type Value = String;

    fn title(&self) -> gpui::SharedString {
        gpui::SharedString::from(self.0.clone())
    }

    fn value(&self) -> &String {
        &self.0
    }
}

/// Раунд 59 (10.4a): делегат списка шаблонов каталога установки.
pub struct PathTemplatesDelegate {
    pub items: Vec<PathTemplateItem>,
}

impl SearchableListDelegate for PathTemplatesDelegate {
    type Item = PathTemplateItem;

    fn items_count(&self, _section: usize) -> usize {
        self.items.len()
    }

    fn item(&self, ix: gpui_component::IndexPath) -> Option<&Self::Item> {
        self.items.get(ix.row)
    }

    fn position<V>(&self, value: &V) -> Option<gpui_component::IndexPath>
    where
        Self::Item: SearchableListItem<Value = V>,
        V: PartialEq,
    {
        self.items
            .iter()
            .position(|item| item.value() == value)
            .map(gpui_component::IndexPath::new)
    }
}

/// Раунд 59 (10.4a): встроенные шаблоны каталога (Full + Lite) и
/// пользовательские из настроек — одним списком для Select без дублей.
pub fn sfx_path_template_items(custom: &[String]) -> Vec<PathTemplateItem> {
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for t in [
        "%ProgramFiles%\\AuraArc",
        "%LOCALAPPDATA%\\AuraArc",
        "%LocalAppData%\\AuraArc*",
        "%TEMP%\\AuraArc",
        ".\\AuraArc-Extracted",
        "%USERPROFILE%\\Downloads",
    ]
    .into_iter()
    .chain(custom.iter().map(|s| s.as_str()))
    {
        if !seen.iter().any(|v| v == t) {
            seen.push(t.to_string());
            out.push(PathTemplateItem(t.to_string()));
        }
    }
    out
}

/// Раунд 59 (10.4a): подпись выбранного готового .aura для конструктора:
/// «3 тома · 1,2 ГиБ» или текст ошибки набора (неполный набор и т.п.).
pub fn sfx_aura_info_for(path: &std::path::Path) -> String {
    match auraarc_core::volumes::aura_source_volumes(path) {
        Ok(vols) => {
            let total: u64 = vols
                .iter()
                .map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
                .sum();
            if vols.len() > 1 {
                format!("{} тома · {}", vols.len(), auraarc_ui::fmt::fmt_size(total))
            } else {
                auraarc_ui::fmt::fmt_size(total)
            }
        }
        Err(e) => e,
    }
}

impl AuraApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(settings: Settings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Поиск…")
                .clean_on_escape()
        });
        cx.subscribe(&search, |this, _, ev: &InputEvent, cx| {
            if let InputEvent::Change = ev {
                this.browse.search_text = this.search.read(cx).value().to_string();
                this.browse.anchor = None;
                this.browse.cursor = None;
                this.recompute_browse_view();
                cx.notify();
            }
        })
        .detach();

        let fmt_default = Format::from_label(&settings.default_format);
        let out = cx.new(|cx| {
            let def = default_save_dir(&settings);
            InputState::new(window, cx).placeholder(format!("{}\\Архив.{}", def, fmt_default.ext()))
        });
        // Enter в поле пути Create = «Создать» (кнопка «Создать архив» без мыши)
        cx.subscribe(&out, |_this, _, ev: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                cx.spawn(async move |this, cx| {
                    if let Some(entity) = this.upgrade() {
                        cx.update(|app| {
                            let Some(window) = app.active_window() else {
                                return;
                            };
                            let _ = window.update(app, |_, window, app| {
                                entity.update(app, |this, cx| this.start_create(window, cx));
                            });
                        });
                    }
                })
                .detach();
            }
        })
        .detach();

        let pw_field = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("без шифрования")
                .masked(true)
        });
        let pw_entry = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("пароль архива")
                .masked(true)
        });
        // Раунд 58 (50): поиск по менеджеру ключей
        let key_search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Поиск по ключам…")
                .clean_on_escape()
        });
        cx.subscribe(&key_search, |this, _, ev: &InputEvent, cx| {
            if let InputEvent::Change = ev {
                this.key_search_text = this.key_search.read(cx).value().to_string();
                cx.notify();
            }
        })
        .detach();
        // Раунд 58 (49): аудит M8 — Enter в оверлее пароля подтверждает ввод
        cx.subscribe(&pw_entry, |this, _, ev: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.password_submit(cx);
            }
        })
        .detach();
        // Поле переименования записи: Enter = подтвердить (нужно окно
        // для тостов/открытия прогресса — как подписка поля «Создать»).
        let rename_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Новое имя")
                .clean_on_escape()
        });
        cx.subscribe(&rename_input, |_this, _, ev: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                cx.spawn(async move |this, cx| {
                    if let Some(entity) = this.upgrade() {
                        cx.update(|app| {
                            let Some(window) = app.active_window() else {
                                return;
                            };
                            let _ = window.update(app, |_, window, app| {
                                entity.update(app, |this, cx| this.rename_submit(window, cx));
                            });
                        });
                    }
                })
                .detach();
            }
        })
        .detach();

        let level_value = settings
            .default_level
            .min(auraarc_ui::fmt::max_level_for(fmt_default));
        let level = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(auraarc_ui::fmt::max_level_for(fmt_default) as f32)
                .step(1.0)
                .default_value(level_value as f32)
        });
        cx.subscribe(&level, |this, _, ev: &SliderEvent, cx| {
            this.on_level_release(ev, cx);
        })
        .detach();
        // Раунд 58 (54), аудит K-12: свой слайдер SFX, шкала всегда 0–22
        let sfx_level_value = settings.default_level.min(22);
        let sfx_level = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(22.0)
                .step(1.0)
                .default_value(sfx_level_value as f32)
        });
        cx.subscribe(&sfx_level, |this, _, ev: &SliderEvent, cx| {
            if let SliderEvent::Release(v) = ev {
                this.sfx_level_value = v.start().round() as u32;
                cx.notify();
            }
        })
        .detach();
        // Раунд 55: слайдер томов (.aura) 0..8 ГиБ шагом 32 МиБ.
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(8192.0)
                .step(32.0)
                .default_value(0.0)
        });
        cx.subscribe(&volume, |this, _, ev: &SliderEvent, cx| {
            this.on_volume_release(ev, cx);
        })
        .detach();

        let sfx_title =
            cx.new(|cx| InputState::new(window, cx).default_value("AuraArc Установщик"));
        let sfx_begin =
            cx.new(|cx| InputState::new(window, cx).default_value("Установить приложение?"));
        let sfx_path =
            cx.new(|cx| InputState::new(window, cx).default_value("%LocalAppData%\\AuraArc*"));
        let sfx_file_args =
            cx.new(|cx| InputState::new(window, cx).placeholder("--start --silent"));
        let sfx_shortcut_name = cx.new(|cx| InputState::new(window, cx).placeholder("Имя ярлыка"));
        let sfx_fin = cx.new(|cx| InputState::new(window, cx).placeholder("Установка завершена!"));
        let sfx_out = cx.new(|cx| {
            let def = default_save_dir(&settings);
            InputState::new(window, cx).placeholder(format!("{}\\Installer.exe", def))
        });
        let sfx_image =
            cx.new(|cx| InputState::new(window, cx).placeholder("PNG или JPG для фона карточек"));
        let sfx_ico = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("app.ico — иконка exe, окон и ярлыков установщика")
        });
        let sfx_readme = cx.new(|cx| {
            InputState::new(window, cx).placeholder("README.txt — показывается после установки")
        });
        let sfx_license = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("LICENSE.txt — «Принимаю/Отмена» перед установкой")
        });
        let sfx_pw =
            cx.new(|cx| InputState::new(window, cx).placeholder("Пароль payload (опционально)"));
        // Раунд 58 (64): Enter в поле пароля SFX перечитывает список
        // payload запечатанного установщика. Раунд 59 (10.4a, дополнение):
        // пока содержимое готового .aura не прочитано (нужен пароль),
        // каждый ввод перечитывает его — список появится сразу после
        // верного пароля, без отдельной кнопки.
        cx.subscribe(&sfx_pw, |this, _, ev: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                this.sfx_payload_reload(cx);
                if this.sfx_source_mode == "aura" && this.sfx_aura_path.is_some() {
                    this.refresh_sfx_aura_entries(cx);
                }
            } else if let InputEvent::Change = ev {
                if this.sfx_source_mode == "aura"
                    && this.sfx_aura_path.is_some()
                    && this.sfx_aura_entries.is_empty()
                {
                    this.refresh_sfx_aura_entries(cx);
                }
            }
        })
        .detach();
        let sfx_keys = cx.new(|cx| {
            InputState::new(window, cx).placeholder("ключ1, ключ2 — спрашиваются при установке")
        });
        // Раунд 59 (10.5): размер тома многотомной сборки из файлов (МиБ).
        let sfx_volume_mb = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value("4000")
                .placeholder("4000")
        });
        // Раунд 59 (10.4a): выпадающий список шаблонов каталога установки.
        let sfx_path_select = cx.new(|cx| {
            SelectState::new(
                PathTemplatesDelegate {
                    items: sfx_path_template_items(&settings.sfx_path_templates),
                },
                None,
                window,
                cx,
            )
        });
        cx.subscribe(
            &sfx_path_select,
            |this, _, ev: &SelectEvent<PathTemplatesDelegate>, cx| {
                if let SelectEvent::Confirm(Some(value)) = ev {
                    // Подписка без Window: значение применится в render_sfx.
                    this.sfx_path_template_pending = Some(value.clone());
                    cx.notify();
                }
            },
        )
        .detach();

        let weak_self = cx.entity().downgrade();
        cx.set_global(AppRef(weak_self));

        // Раунд 58 (56), UX-4/UX-7: поле мастер-пароля оверлея
        // разблокировки; Enter — разблокировать
        let unlock_input = cx.new(|cx| {
            gpui_component::input::InputState::new(window, cx)
                .placeholder("Мастер-пароль хранилища")
        });
        cx.subscribe(&unlock_input, |this, _, ev: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = ev {
                // Раунд 58 (56): Enter — разблокировать; подписка не имеет
                // window — очистка поля произойдёт при следующей перерисовке
                this.keystore_unlock_submit(None, cx);
            }
        })
        .detach();
        // Галочка «Не требовать пароль при входе» — при следующем
        // запуске хранилище открывается само (пустой пароль в файле)
        let try_no_ask_unlock = settings.keystore_no_ask && crate::keystore::vault_exists();

        // Вид «Обзора» из настроек (сортировка/фильтр переживают перезапуск).
        let init_sort_key = match settings.browse_sort_key.as_str() {
            "size" => SortKey::Size,
            "packed" => SortKey::Packed,
            "date" => SortKey::Date,
            _ => SortKey::Name,
        };
        let init_filter = match settings.browse_filter.as_str() {
            "dirs" => Filter::Dirs,
            "docs" => Filter::Docs,
            "media" => Filter::Media,
            "archives" => Filter::Archives,
            _ => Filter::All,
        };
        let browse_focus = cx.focus_handle();
        let mut app_state = Self {
            page: Page::Home,
            dropping: false,
            entries: Vec::new(),
            arc_path: None,
            arc_title: String::new(),
            arc_method: String::new(),
            browse: BrowseState {
                filter: init_filter,
                sort_key: init_sort_key,
                sort_asc: settings.browse_sort_asc,
                search_global: settings.browse_search_global,
                ..Default::default()
            },
            browse_focus,
            browse_focus_pending: false,
            delete_confirm: None,
            pending_extract: None,
            entry_props: None,
            preview_confirm: None,
            rename_entry: None,
            rename_input,
            arc_stamp: None,
            arc_watch_at: Instant::now(),
            arc_is_kem: false,
            arc_password_required: false,
            arc_meta: None,
            drag_kem_missing: false,
            search,
            key_search,
            key_search_text: String::new(),
            key_rename: None,
            kem_fingerprints: std::collections::HashMap::new(),
            // Раунд 58 (56), UX-4: хранилище при старте — заблокировано,
            // если файл есть и не стоит галочка «не требовать пароль»
            keystore: None,
            keystore_pw: None,
            keystore_unlock_input: unlock_input.clone(),
            keystore_no_ask_toggle: settings.keystore_no_ask,
            keys_tab: 0,
            keystore_error: String::new(),
            keystore_missing: !crate::keystore::vault_exists(),
            pw_candidates: Vec::new(),
            pw_list_open: false,
            sources: Vec::new(),
            fmt: fmt_default,
            out,
            level,
            sfx_level,
            sfx_level_value,
            level_value,
            compress_method: CompressMethod::Hybr,
            dedup: false,

            create_kem_pick: None,
            create_kem_pub_fp: None,
            sfx_edit_path: None,
            sfx_edit_cfg: None,
            sfx_payload_files: Vec::new(),
            sfx_payload_locked: false,
            sfx_replace: Vec::new(),
            sfx_add: Vec::new(),
            sfx_remove: Vec::new(),
            volume_mib: 0,
            volume,
            sfx_title,
            sfx_begin,
            sfx_path,
            sfx_file_args,
            sfx_shortcut_name,
            sfx_selected_file: None,
            sfx_file_properties: HashMap::new(),
            sfx_expanded_dirs: HashSet::new(),
            sfx_dir_children: HashMap::new(),
            sfx_file_run_after_install: false,
            sfx_file_desktop_shortcut: false,
            sfx_file_startmenu_shortcut: false,
            sfx_fin,
            sfx_out,
            sfx_image,
            sfx_ico,
            sfx_readme,
            sfx_license,
            sfx_pw,
            sfx_keys,
            run_wait: true,
            auto_start: true,
            silent: false,
            elevation: false,
            uninstall: true,
            plain_sfx: settings.plain_sfx,
            // Раунд 58 (54), аудит K-18: чекбокс ML-KEM переживает рестарт
            encrypt_ml_kem: settings.create_ml_kem,
            sfx_module: settings.sfx_module.clone(),
            sfx_source_mode: "files".to_string(),
            sfx_aura_path: None,
            sfx_aura_info: String::new(),
            sfx_aura_entries: Vec::new(),
            sfx_aura_entries_error: String::new(),
            // Раунд 59: основной многотомный режим — первый том внутри,
            // остальные рядом (уточнение пользователя).
            sfx_placement: "embedded".to_string(),
            sfx_multi_volume: false,
            sfx_volume_mb,
            sfx_path_select,
            sfx_path_template_pending: None,
            sfx_signer_mode: "none".to_string(),
            sfx_signer_cn: cx.new(|cx| InputState::new(window, cx).placeholder("AuraArc")),
            sfx_signer_alg: "RsaPkcs1Sha256".to_string(),
            sfx_signer_pkcs11_lib: cx.new(|cx| InputState::new(window, cx).placeholder("")),
            sfx_signer_pkcs11_slot: cx.new(|cx| InputState::new(window, cx).placeholder("")),
            sfx_signer_pkcs11_pin: cx.new(|cx| InputState::new(window, cx).placeholder("")),
            sfx_signer_cert_fp: cx.new(|cx| InputState::new(window, cx).placeholder("")),
            settings,
            operations: HashMap::new(),
            op_details_open: None,
            op_seq: 0,
            heartbeat_at: Instant::now(),
            recent_archive_info: HashMap::new(),
            pending_unlock: None,
            recent_info_generation: 0,
            pw: None,
            last_pw: None,
            last_password: None,
            kem_key: None,
            kem_key_from: None,
            ow: None,
            pw_field,
            pw_entry,
            pw_busy: false,
            pw_focus_pending: false,
            assoc_list: assoc::ASSOC_EXTS
                .iter()
                .map(|e| (e.to_string(), assoc::is_fully_associated(e)))
                .collect(),
            menu_compress: assoc::menu_state().0,
            menu_extract: assoc::menu_state().1,
            drag_pending: None,
            drag_just_done: false,
        };
        // Раунд 58 (56), UX-4: галочка «Не требовать пароль при входе» —
        // хранилище открывается само пустым паролем
        if try_no_ask_unlock {
            if let Ok(v) = crate::keystore::load("") {
                let vault = v.clone();
                app_state.keystore = Some(v);
                app_state.keystore_pw = Some(zeroize::Zeroizing::new(String::new()));
                app_state.keystore_missing = false;
                app_state.keystore_restore_to_settings(&vault);
            }
        }

        // Страховка оверлея приёма файлов: при отмене перетаскивания (Esc
        // или дроп вне окна) событие on_file_drop_exit иногда не приходит,
        // и оверлей «Отпустить, чтобы добавить» застревает. Пока drag
        // активен, ЛКМ удерживается — как только кнопка отпущена, а дроп
        // не произошёл, снимаем оверлей.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
                // Во время OLE-драга обновления gpui из асинхронного таска
                // запрещены: модальный цикл DoDragDrop прокачивает сообщения,
                // вложенный update роняет приложение. Полностью молчим.
                if crate::dragout::DRAG_ACTIVE.load(std::sync::atomic::Ordering::Relaxed) {
                    continue;
                }
                // БЕЗ window.update: чтение Root из асинхронного таска влетает
                // в отрисовку окна и роняет приложение («Root while it is
                // already being updated» при открытии архива двойным кликом).
                // Здесь достаточно App-уровня: GetAsyncKeyState — глобальный,
                // состояние меняем через entity, перерисовка по notify.
                let Some(entity) = this.upgrade() else { return };
                cx.update(|app| {
                    if app.active_window().is_none() {
                        return;
                    }
                    entity.update(app, |this, cx| {
                        // Watcher внешних изменений архива (внутри — троттлинг 2 с)
                        this.check_external_archive_change(cx);
                        // На Windows поллинг кнопки — глобальный; на прочих
                        // платформах снятие dropping остаётся за GPUI-событиями
                        // drag-экрана, здесь не гасим (btn_down = true).
                        #[cfg(windows)]
                        let btn_down = unsafe {
                            windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(0x01)
                        } < 0;
                        #[cfg(not(windows))]
                        let btn_down = true;
                        if this.dropping && !btn_down {
                            this.dropping = false;
                            cx.notify();
                        }
                        // drag_just_done больше не гасится сразу после
                        // DoDragDrop (драг теперь асинхронный через
                        // окно-посредник) — гасим его здесь, когда драг
                        // гарантированно завершён
                        if this.drag_just_done {
                            this.drag_just_done = false;
                            cx.notify();
                        }
                    });
                });
            }
        })
        .detach();

        app_state.refresh_recent_archive_info(cx);
        app_state
    }

    fn refresh_recent_archive_info(&mut self, cx: &mut Context<Self>) {
        self.recent_info_generation = self.recent_info_generation.wrapping_add(1);
        let generation = self.recent_info_generation;
        let paths = self.settings.recent.clone();

        if paths.is_empty() {
            if !self.recent_archive_info.is_empty() {
                self.recent_archive_info.clear();
                cx.notify();
            }
            return;
        }

        cx.spawn(async move |this, cx| {
            let info = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .into_iter()
                        .map(|path| {
                            let archive_path = std::path::Path::new(&path);
                            let size = std::fs::metadata(archive_path)
                                .map(|metadata| metadata.len())
                                .ok();
                            let needs_unlock =
                                auraarc_core::archives::password_required(archive_path);
                            (path, RecentArchiveInfo { size, needs_unlock })
                        })
                        .collect::<HashMap<_, _>>()
                })
                .await;

            let Some(entity) = this.upgrade() else {
                return;
            };
            cx.update(|app| {
                entity.update(app, |this, cx| {
                    if this.recent_info_generation == generation {
                        this.recent_archive_info = info;
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    // ------------------------------------------------------------------
    // Уведомления и навигация
    // ------------------------------------------------------------------

    pub fn toast_ok(&self, msg: impl Into<String>, window: &mut Window, cx: &mut App) {
        window.push_notification(Notification::success(msg.into()), cx);
    }

    pub fn toast_err(&self, msg: impl Into<String>, window: &mut Window, cx: &mut App) {
        window.push_notification(Notification::error(msg.into()), cx);
    }

    /// Параллельные операции разрешены; старая проверка занятости
    /// оставлена для совместимости обработчиков, но больше не блокирует запуск.
    pub fn busy_notify(&self, _cx: &mut App) -> bool {
        false
    }

    /// Переключить страницу приложения.
    pub fn set_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        // Раунд 58 (61): кэш needs_unlock в Недавних устаревал (заполнялся
        // один раз при старте) — свежесозданный зашифрованный архив
        // показывал «Извлечь» вместо «Разблокировать». Обновляем при
        // каждом заходе на главную.
        if page == Page::Home {
            self.refresh_recent_archive_info(cx);
        }
        if page == Page::Browse {
            self.browse_focus_pending = true;
        }
        cx.notify();
    }

    /// Единая авторизация чтения списка ТЕКУЩЕГО архива: ML-KEM-ключ по
    /// привязке/активный (без перехода на страницу ключей), иначе пароль
    /// сеанса, иначе без секрета. Использовать везде, где раньше тройное
    /// ветвление пароль/KEM/нет расходилось (аудит браузера: KEM-перечитывания).
    pub fn current_auth_secret(
        &mut self,
        path: &std::path::Path,
    ) -> Result<Option<auraarc_core::aura::AuraSecret>, String> {
        if auraarc_core::archives::aura_is_kem(path) {
            return match self.kem_secret_for(path) {
                Some(sk) => Ok(Some(auraarc_core::aura::AuraSecret::MlKem(sk))),
                None => Err(
                    "Нужен ML-KEM-ключ этого архива: хранилище заблокировано или ключ не выбран"
                        .into(),
                ),
            };
        }
        if auraarc_core::archives::password_required(path) {
            return Ok(self
                .last_password
                .clone()
                .map(auraarc_core::aura::AuraSecret::Password));
        }
        Ok(None)
    }

    /// Фоново прочитать список архива и применить его в «Обзоре».
    /// Generation-guard: результат устаревшего чтения (тем временем открыт
    /// другой архив) молча отбрасывается.
    fn spawn_browse_listing(
        &mut self,
        path: PathBuf,
        secret: Option<auraarc_core::aura::AuraSecret>,
        remember_kem: bool,
        cx: &mut Context<Self>,
    ) {
        self.browse.gen += 1;
        let gen = self.browse.gen;
        self.browse.loading = true;
        cx.notify();
        let path2 = path.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { list_entries_with_secret(&path2, secret.as_ref()) })
                .await;
            let Some(entity) = this.upgrade() else { return };
            cx.update(|app| {
                let Some(win) = app.active_window() else {
                    return;
                };
                let _ = win.update(app, |_, window, cx| {
                    entity.update(cx, |this, cx| {
                        if this.browse.gen != gen {
                            return;
                        }
                        this.browse.loading = false;
                        match res {
                            Ok(entries) => {
                                if remember_kem {
                                    this.remember_kem_key_for(&path);
                                }
                                this.apply_browse(entries, path.clone(), window, cx);
                                // «Извлечь» из «Недавних»: обещание кнопки
                                // доводим теперь, когда список загружен.
                                if this.pending_extract.as_deref() == Some(path.as_path()) {
                                    this.pending_extract = None;
                                    this.extract_flow(None, window, cx);
                                }
                            }
                            Err(e) => {
                                if this.pending_extract.as_deref() == Some(path.as_path()) {
                                    this.pending_extract = None;
                                }
                                this.settings.remove_recent(&path);
                                this.refresh_recent_archive_info(cx);
                                this.toast_err(
                                    format!("Не удалось открыть архив: {e}"),
                                    window,
                                    cx,
                                );
                            }
                        }
                    });
                });
            });
        })
        .detach();
    }

    /// Открыть архив: список записей, метод сжатия, страница «Обзор».
    pub fn open_archive(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        // Не переносим пароль предыдущего архива на новый контекст.
        self.set_last_password(None);
        // Раунд 58 (64): зашифрованный архив запечатан (MAC футера под
        // ключом) — открытый текст доступа к списку больше нет: KEM
        // требует ключ (kem_gate), парольный — оверлей пароля.
        let is_kem = auraarc_core::archives::aura_is_kem(&path);
        if is_kem {
            // Раунд 58 (66): если хранилище заблокировано — запоминаем
            // намерение «открыть» и после разблокировки откроем само
            self.pending_unlock = Some(PendingUnlock::Open(path.clone()));
            let sk = match self.kem_gate(&path) {
                KemGateResult::Ok(sk) => sk,
                KemGateResult::Locked => {
                    self.set_page(Page::Keys, cx);
                    self.toast_err(
                        "Зашифрован ML-KEM-ключом: хранилище заблокировано — введите мастер-пароль",
                        window,
                        cx,
                    );
                    return;
                }
                KemGateResult::NoKey(n) => {
                    self.pending_unlock = None;
                    self.toast_err(
                        if n > 0 {
                            format!(
                                "Зашифрован ML-KEM-ключом: активируйте нужный ключ в Менеджере ключей (в контейнере {n})"
                            )
                        } else {
                            "Зашифрован ML-KEM-ключом: добавьте файл ключа в Менеджере ключей".to_string()
                        },
                        window,
                        cx,
                    );
                    return;
                }
            };
            self.pending_unlock = None;
            self.spawn_browse_listing(
                path,
                Some(auraarc_core::aura::AuraSecret::MlKem(sk)),
                true,
                cx,
            );
            return;
        }
        // зашифрованный архив — сначала пароль (оверлей «Открыть»)
        if auraarc_core::archives::password_required(&path) {
            self.ask_password(PwMode::Browse, path, PathBuf::new(), None, cx);
            return;
        }
        // Чтение списка — в фоне: большой/сетевой архив не должен
        // замораживать окно (индикатор — browse_loading в «Обзоре»).
        self.spawn_browse_listing(path, None, false, cx);
    }

    /// Раунд 58 (61): кнопка «Разблокировать» в Недавних. Раньше она
    /// просто открывала архив: KEM-ключ не проверялся и не применялся,
    /// извлечение падало («ключ не применён»), а парольный архив по
    /// устаревшему кэшу needs_unlock иногда извлекался без пароля.
    pub fn unlock_recent(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if auraarc_core::archives::aura_is_kem(&path) {
            // kem_gate возвращает результат без UI-действий
            let sk = match self.kem_gate(&path) {
                KemGateResult::Ok(sk) => sk,
                KemGateResult::Locked => {
                    self.set_page(Page::Keys, cx);
                    self.toast_err(
                        "Зашифрован ML-KEM-ключом: хранилище заблокировано — введите мастер-пароль",
                        window,
                        cx,
                    );
                    return;
                }
                KemGateResult::NoKey(n) => {
                    self.toast_err(
                        if n > 0 {
                            format!(
                                "Зашифрован ML-KEM-ключом: активируйте нужный ключ в Менеджере ключей (в контейнере {n})"
                            )
                        } else {
                            "Зашифрован ML-KEM-ключом: добавьте файл ключа в Менеджере ключей".to_string()
                        },
                        window,
                        cx,
                    );
                    return;
                }
            };
            if !auraarc_core::aura::kem_key_opens(&path, &sk) {
                self.set_page(Page::Keys, cx);
                self.toast_err(
                    "Активный ключ не открывает этот архив — выберите нужный в Менеджере ключей",
                    window,
                    cx,
                );
                return;
            }
            // привязка «архив → ключ» и кэш расшифрованного ключа —
            // следующее извлечение пройдёт без вопросов
            self.kem_key = Some(sk);
            self.remember_kem_key_for(&path);
            self.toast_ok(tr("toast_arkhiv_razblokirovan_klyuch_primenyon"), window, cx);
        }
        // парольный архив: open_archive запросит пароль оверлеем —
        // после проверки архив откроется, пароль сохранится в сессии
        self.open_archive(path, window, cx);
    }

    /// Применить список записей: перейти на страницу «Обзор».
    pub(crate) fn apply_browse(
        &mut self,
        entries: Vec<ArchiveEntry>,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Переключение архива очищает старый пароль; защищённый путь
        // устанавливает новый только после успешной проверки.
        self.set_last_password(None);
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        // метод по расширению; у переименованного архива (`.pk3`/`.dat`)
        // расширение молчит — берём по фактическому формату содержимого
        self.arc_method = auraarc_core::archives::method_for_ext(&ext)
            .map(|m| m.to_string())
            .or_else(|| {
                auraarc_core::archives::detect_format(&path).map(|f| f.method_name().to_string())
            })
            .unwrap_or_default();
        self.entries = entries;
        self.arc_path = Some(path.clone());
        self.arc_title = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        // Инвариант, на который опирается весь «Обзор»: index == позиция.
        debug_assert!(
            self.entries
                .iter()
                .enumerate()
                .all(|(i, e)| e.index as usize == i),
            "ArchiveEntry.index должен совпадать с позицией в entries"
        );
        self.browse.gen += 1;
        self.browse.loading = false;
        self.delete_confirm = None;
        // Индексы оверлеев принадлежат прежнему архиву — не переносим.
        self.entry_props = None;
        self.preview_confirm = None;
        self.rename_entry = None;
        // Штамп файла для watcher'а внешних изменений.
        self.arc_stamp = archive_stamp(&path);
        // Классификация архива один раз при открытии (drag-out без проб).
        self.arc_is_kem = auraarc_core::archives::aura_is_kem(&path);
        self.arc_password_required = auraarc_core::archives::password_required(&path);
        // Раунд 67: загрузить метаданные архива (включая подпись .aura).
        let secret = if self.arc_is_kem {
            self.kem_key.as_ref().map(|k| auraarc_core::aura::AuraSecret::MlKem(k.clone()))
        } else if self.arc_password_required {
            self.last_password.as_ref().map(|p| auraarc_core::aura::AuraSecret::Password(p.clone()))
        } else {
            None
        };
        self.arc_meta = auraarc_core::archives::get_archive_meta(&path, secret.as_ref()).ok();
        // История папок принадлежит открытому архиву — сброс при новом
        // открытии (иначе «←» уводит в папки прежнего архива).
        // Если все записи лежат в одной корневой папке («архив/файл…»),
        // сразу входим в неё: в корне такого архива видна только эта
        // папка, и после открытия список выглядел пустым
        let root = single_root_folder(&self.entries).unwrap_or_default();
        self.browse.nav.reset(root.clone());
        self.browse.cur_folder = root;
        self.browse.selected.clear();
        self.browse.anchor = None;
        self.browse.cursor = None;
        // Режим поиска — сохранённое предпочтение (не сбрасываем на каждый архив)
        self.browse.search_global = self.settings.browse_search_global;
        self.browse.search_text.clear();
        self.recompute_browse_view();
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.page = Page::Browse;
        self.browse_focus_pending = true;
        // Запись недавних — дисковый I/O (settings.json); из окна/клика
        // выполняется на UI-потоке, поэтому откладываем на конец цикла
        // эффектов (defer_in идёт через update_window_erased — без lease).
        let path2 = path.clone();
        cx.defer_in(window, move |this, _window, cx| {
            this.settings.push_recent(&path2);
            this.refresh_recent_archive_info(cx);
        });
        cx.notify();
    }

    /// Поток «Открыть архив»: диалог → открытие.
    pub fn open_archive_flow(&self, window: &Window, cx: &Context<Self>) {
        let rx = dialog::open_archive_dialog(tr("dlg_open_archive"));
        cx.spawn_in(window, async move |_this, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(path)) => {
                    with_app(cx, |app_entity, window, app| {
                        app_entity.update(app, |this, cx| this.open_archive(path, window, cx));
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Удалить выбранные записи из архива с подтверждением.
    /// Раунд 58 (61): жалоба «пункт в меню правой кнопки не работает» —
    /// прежняя цепочка (spawn_in → active_window → alert-dialog → on_ok
    /// через AppRef) не доходила до run_delete из popup-меню. Теперь
    /// удаление запускается синхронно из обработчика клика.
    pub fn delete_selected_flow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(_path) = self.arc_path.clone() else {
            return;
        };
        let indices: Vec<u32> = self.browse.selected.iter().copied().collect();
        if indices.is_empty() {
            self.toast_err(tr("toast_nichego_ne_vydeleno_kliknite_po_faylam_arkhiva"), window, cx);
            return;
        }
        // Деструктивная перезапись архива — только после подтверждения
        // (раньше один Delete запускал удаление немедленно).
        self.delete_confirm = Some(indices);
        cx.notify();
    }

    /// Подтверждение удаления («Удалить» в оверлее).
    pub fn delete_confirm_yes(&mut self, cx: &mut Context<Self>) {
        let Some(indices) = self.delete_confirm.take() else {
            return;
        };
        let Some(path) = self.arc_path.clone() else {
            return;
        };
        self.start_delete_confirmed(path, indices, cx);
    }

    /// Отмена удаления («Отмена» в оверлее / Esc).
    pub fn delete_confirm_no(&mut self, cx: &mut Context<Self>) {
        self.delete_confirm = None;
        cx.notify();
    }

    /// Открыть оверлей переименования записи (поле предзаполнено текущим
    /// именем листа — переименование только внутри своей папки).
    pub fn open_rename(&mut self, idx: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.entries.get(idx as usize) else {
            return;
        };
        let leaf = entry
            .path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_string();
        if leaf.is_empty() {
            self.toast_err(tr("toast_nelzya_pereimenovat_etu_zapis"), window, cx);
            return;
        }
        self.rename_entry = Some(idx);
        self.rename_input
            .update(cx, |s, cx| s.set_value(leaf, window, cx));
        // Оверлей переименования: фокус сразу в поле (аудит UI, фокус-протокол).
        self.rename_input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// Переименование по клавиатуре (F2): строка курсора либо единственное
    /// выделение; без однозначной цели — подсказка тостом.
    pub fn rename_from_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = match self.browse.cursor {
            Some(pos) => self.browse.cached_visible.get(pos).copied(),
            None if self.browse.selected.len() == 1 => self.browse.selected.iter().next().copied(),
            None => None,
        };
        match target {
            Some(idx) => self.open_rename(idx, window, cx),
            None => self.toast_err(
                "Для переименования выделите одну запись (или поставьте курсор на строку)",
                window,
                cx,
            ),
        }
    }

    /// Отмена переименования («Отмена» в оверлее / Esc).
    pub fn rename_cancel(&mut self, cx: &mut Context<Self>) {
        self.rename_entry = None;
        cx.notify();
    }

    /// Tab/Shift+Tab внутри модального оверлея с полем ввода: фокус
    /// остаётся в единственном контроле оверлея, а не уходит в фон
    /// (минимальная фокус-ловушка до миграции на Dialog из GPUI Kit).
    pub fn focus_overlay_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pw.is_some() {
            self.pw_entry.update(cx, |s, cx| s.focus(window, cx));
        } else if self.rename_entry.is_some() {
            self.rename_input.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    /// Подтверждение переименования: валидация имени листа, сборка нового
    /// полного имени в той же папке, проверка коллизий, запуск операции.
    pub fn rename_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = self.rename_entry else {
            return;
        };
        let Some(entry) = self.entries.get(idx as usize).cloned() else {
            self.rename_entry = None;
            cx.notify();
            return;
        };
        let raw = self.rename_input.read(cx).value().to_string();
        let new_leaf = match validate_rename_leaf(&raw) {
            Ok(v) => v,
            Err(e) => {
                self.toast_err(e, window, cx);
                return;
            }
        };
        let old_trimmed = entry.path.trim_end_matches('/').to_string();
        let old_leaf = old_trimmed.rsplit('/').next().unwrap_or("").to_string();
        if new_leaf == old_leaf {
            self.rename_entry = None;
            cx.notify();
            return;
        }
        let parent_prefix = match old_trimmed.rfind('/') {
            Some(pos) => old_trimmed[..=pos].to_string(),
            None => String::new(),
        };
        let new_full = format!("{parent_prefix}{new_leaf}");
        let new_lower = new_full.to_lowercase();
        let new_prefix_lower = format!("{new_lower}/");
        let collision = self.entries.iter().any(|e| {
            e.index != idx && {
                let p = e.path.trim_end_matches('/').to_lowercase();
                p == new_lower || p.starts_with(&new_prefix_lower)
            }
        });
        if collision {
            self.toast_err(tr("toast_zapis_arg_uzhe_est_v_arkhive"), window, cx);
            return;
        }
        self.rename_entry = None;
        self.start_rename_confirmed(old_trimmed, new_full, cx);
    }

    /// Запуск переименования с нужной авторизацией (тот же маршрут, что
    /// у подтверждённого удаления: KEM → ключ, пароль → из сеанса или
    /// оверлей пароля, иначе без секрета).
    pub fn start_rename_confirmed(
        &mut self,
        old_name: String,
        new_name: String,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.arc_path.clone() else {
            return;
        };
        if auraarc_core::archives::aura_is_kem(&path) {
            let Some(sk) = self.kem_gate_nowin(&path, cx) else {
                return;
            };
            if self.busy_notify(cx) {
                return;
            }
            let handle = rewrite::run_rename_secret(
                path.clone(),
                old_name,
                new_name,
                Some(auraarc_core::aura::AuraSecret::MlKem(sk)),
            );
            self.begin_rename_op(path, handle, cx);
            return;
        }
        if auraarc_core::archives::password_required(&path) {
            if let Some(p) = self.last_password.clone() {
                if self.busy_notify(cx) {
                    return;
                }
                let handle = rewrite::run_rename_secret(
                    path.clone(),
                    old_name,
                    new_name,
                    Some(auraarc_core::aura::AuraSecret::Password(p)),
                );
                self.begin_rename_op(path, handle, cx);
                return;
            }
            if self.busy_notify(cx) {
                return;
            }
            let prompt = PwPrompt {
                path,
                dir: PathBuf::new(),
                selected: None,
                extra: Vec::new(),
                rename: Some((old_name, new_name)),
                mode: PwMode::Rename,
            };
            self.last_pw = Some(prompt.clone());
            self.pw_candidates = self.pw_candidates_for(&prompt.path);
            self.pw_list_open = false;
            self.pw = Some(prompt);
            self.pw_focus_pending = true;
            cx.notify();
            return;
        }
        if self.busy_notify(cx) {
            return;
        }
        let handle = rewrite::run_rename_secret(path.clone(), old_name, new_name, None);
        self.begin_rename_op(path, handle, cx);
    }

    /// Открыть окно прогресса переименования и зарегистрировать операцию
    /// как правку архива (успех → перечитать список).
    fn begin_rename_op(&mut self, path: PathBuf, handle: OpHandle, cx: &mut Context<Self>) {
        let subtitle = path.to_string_lossy().to_string();
        let gw = crate::cliwin::gui_open(
            "AuraArc — Переименование",
            "Изменение архива",
            &subtitle,
            handle.cleanup.clone(),
            handle.cancel.clone(),
            handle.pause.clone(),
            self.settings.dark_theme,
            cx,
        );
        let result_dir = path
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .to_path_buf();
        self.begin_op_edited_result_w("Переименование записи…", handle, gw, result_dir, cx);
    }

    /// Раунд 58 (61): тело подтверждённого удаления — прямой запуск
    /// (требование пароля / KEM-ветка / tombstone без перепаковки).
    pub fn start_delete_confirmed(
        &mut self,
        path: PathBuf,
        indices: Vec<u32>,
        cx: &mut Context<Self>,
    ) {
        let password_required = auraarc_core::archives::password_required(&path);
        // Раунд 58 (64): KEM-архив запечатан — удаление требует ключа
        if auraarc_core::archives::aura_is_kem(&path) {
            let Some(sk) = self.kem_gate_nowin(&path, cx) else {
                return;
            };
            if self.busy_notify(cx) {
                return;
            }
            let handle = rewrite::run_delete_secret(
                path.clone(),
                indices,
                Some(auraarc_core::aura::AuraSecret::MlKem(sk)),
            );
            let subtitle = path.to_string_lossy().to_string();
            let gw = crate::cliwin::gui_open(
                "AuraArc — Удаление",
                "Изменение архива",
                &subtitle,
                handle.cleanup.clone(),
                handle.cancel.clone(),
                handle.pause.clone(),
                self.settings.dark_theme,
                cx,
            );
            let result_dir = path
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .to_path_buf();
            self.begin_op_edited_result_w("Удаление из архива…", handle, gw, result_dir, cx);
            return;
        }
        let pw = if password_required {
            self.last_password.clone()
        } else {
            None
        };
        match pw {
            Some(p) if password_required => {
                if self.busy_notify(cx) {
                    return;
                }
                let handle = rewrite::run_delete(path.clone(), indices, Some(p));
                let subtitle = path.to_string_lossy().to_string();
                let gw = crate::cliwin::gui_open(
                    "AuraArc — Удаление",
                    "Изменение архива",
                    &subtitle,
                    handle.cleanup.clone(),
                    handle.cancel.clone(),
                    handle.pause.clone(),
                    self.settings.dark_theme,
                    cx,
                );
                let result_dir = path
                    .parent()
                    .unwrap_or(std::path::Path::new("."))
                    .to_path_buf();
                self.begin_op_edited_result_w("Удаление из архива…", handle, gw, result_dir, cx);
            }
            // Раунд 58 (48): KEM-архив — удаление tombstone'ом ключа не
            // требует (футер открыт), не спрашиваем пароль
            _ if password_required && !auraarc_core::archives::aura_is_kem(&path) => {
                // пароль неизвестен — запрос через оверлей
                if self.busy_notify(cx) {
                    return;
                }
                self.ask_password(PwMode::Delete, path, PathBuf::new(), Some(indices), cx);
            }
            _ => {
                if self.busy_notify(cx) {
                    return;
                }
                let handle = rewrite::run_delete(path.clone(), indices, None);
                let subtitle = path.to_string_lossy().to_string();
                let gw = crate::cliwin::gui_open(
                    "AuraArc — Удаление",
                    "Изменение архива",
                    &subtitle,
                    handle.cleanup.clone(),
                    handle.cancel.clone(),
                    handle.pause.clone(),
                    self.settings.dark_theme,
                    cx,
                );
                let result_dir = path
                    .parent()
                    .unwrap_or(std::path::Path::new("."))
                    .to_path_buf();
                self.begin_op_edited_result_w("Удаление из архива…", handle, gw, result_dir, cx);
            }
        }
    }

    /// Добавить файлы/каталоги в открытый архив (пересборка).
    pub fn add_to_archive_flow(&self, window: &Window, cx: &Context<Self>) {
        let Some(path) = self.arc_path.clone() else {
            return;
        };
        let rx = dialog::open_files_dialog(tr("dlg_add_to_archive"));
        cx.spawn_in(window, async move |_, cx| {
            let paths = match dialog::await_dialog(rx, cx).await {
                Ok(Some(paths)) if !paths.is_empty() => paths,
                Ok(_) => return,
                Err(msg) => {
                    show_dialog_error(cx, msg).await;
                    return;
                }
            };
            with_app(cx, |app_entity, window, app| {
                app_entity.update(app, |this, cx| {
                    this.add_into_archive(path, paths, window, cx);
                });
            });
        })
        .detach();
    }

    /// Добавить источники в уже открытый архив (пересборка), при необходимости
    /// запросив пароль. Общая точка для тулбара и перетаскивания в окно обзора.
    /// Раунд 58 (39): KEM-архив — добавление с ML-KEM-ключом из настроек.
    pub fn add_into_archive(
        &mut self,
        path: PathBuf,
        sources: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_kem = auraarc_core::archives::aura_is_kem(&path);
        // Раунд 58 (52), аудит K-2: KEM проверяется до пароля —
        // last_password не должен уводить KEM-операцию на пароль
        if is_kem {
            // KEM-архив: нужен ключ, не пароль
            let sk = match self.kem_gate(&path) {
                KemGateResult::Ok(sk) => sk,
                KemGateResult::Locked => {
                    self.set_page(Page::Keys, cx);
                    self.toast_err(
                        "Зашифрован ML-KEM-ключом: хранилище заблокировано — введите мастер-пароль",
                        window,
                        cx,
                    );
                    return;
                }
                KemGateResult::NoKey(n) => {
                    self.toast_err(
                        if n > 0 {
                            format!(
                                "Зашифрован ML-KEM-ключом: активируйте нужный ключ в Менеджере ключей (в контейнере {n})"
                            )
                        } else {
                            "Зашифрован ML-KEM-ключом: добавьте файл ключа в Менеджере ключей".to_string()
                        },
                        window,
                        cx,
                    );
                    return;
                }
            };
            if self.busy_notify(cx) {
                return;
            }
            let handle = rewrite::run_add_ex(path.clone(), sources, None, Some(sk));
            let subtitle = path.to_string_lossy().to_string();
            let gw = crate::cliwin::gui_open(
                "AuraArc — Добавление",
                "Изменение архива",
                &subtitle,
                handle.cleanup.clone(),
                handle.cancel.clone(),
                handle.pause.clone(),
                self.settings.dark_theme,
                cx,
            );
            let result_dir = path
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .to_path_buf();
            self.begin_op_edited_result_w("Добавление в архив…", handle, gw, result_dir, cx);
            return;
        }
        let pw = if auraarc_core::archives::password_required(&path) {
            self.last_password.clone()
        } else {
            None
        };
        if auraarc_core::archives::password_required(&path) && pw.is_none() {
            // зашифрованный архив без известного пароля — запрос
            self.ask_password_add(path, sources, cx);
            return;
        }
        if self.busy_notify(cx) {
            return;
        }
        let handle = rewrite::run_add(path.clone(), sources, pw);
        let subtitle = path.to_string_lossy().to_string();
        let gw = crate::cliwin::gui_open(
            "AuraArc — Добавление",
            "Изменение архива",
            &subtitle,
            handle.cleanup.clone(),
            handle.cancel.clone(),
            handle.pause.clone(),
            self.settings.dark_theme,
            cx,
        );
        let result_dir = path
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .to_path_buf();
        self.begin_op_edited_result_w("Добавление в архив…", handle, gw, result_dir, cx);
    }

    /// Запрос пароля для добавления файлов в защищённый архив.
    pub fn ask_password_add(&mut self, path: PathBuf, extra: Vec<PathBuf>, cx: &mut Context<Self>) {
        let prompt = PwPrompt {
            path: path.clone(),
            dir: PathBuf::new(),
            selected: None,
            extra,
            rename: None,
            mode: PwMode::Add,
        };
        self.last_pw = Some(prompt.clone());
        // Раунд 58 (56), UX-6: сохранённые пароли/ключ для архива
        self.pw_candidates = self.pw_candidates_for(&prompt.path);
        self.pw_list_open = false;
        self.pw = Some(prompt);
        self.pw_focus_pending = true;
        cx.notify();
    }

    /// Пересчитать кэш видимого списка и счётчиков категорий. Вызывать при
    /// любой смене входных данных (entries/папка/фильтр/поиск/сортировка);
    /// рендер и обработчики читают кэш, а не пересчитывают список.
    pub fn recompute_browse_view(&mut self) {
        let (vis, counts) = compute_browse_view(
            &self.entries,
            &self.browse.cur_folder,
            self.browse.filter,
            &self.browse.search_text,
            self.browse.search_global,
            self.browse.sort_key,
            self.browse.sort_asc,
        );
        self.browse.cached_visible = vis;
        self.browse.cached_counts = counts;
        if let Some(c) = self.browse.cursor {
            if c >= self.browse.cached_visible.len() {
                self.browse.cursor = None;
            }
        }
    }

    pub fn visible_indices(&self) -> Vec<u32> {
        self.browse.cached_visible.clone()
    }

    /// Сохранить вид «Обзора» (сортировка + фильтр) в настройках.
    pub fn persist_browse_view_prefs(&mut self) {
        self.settings.browse_sort_key = match self.browse.sort_key {
            SortKey::Name => "name".into(),
            SortKey::Size => "size".into(),
            SortKey::Packed => "packed".into(),
            SortKey::Date => "date".into(),
        };
        self.settings.browse_sort_asc = self.browse.sort_asc;
        self.settings.browse_filter = match self.browse.filter {
            Filter::All => "all".into(),
            Filter::Dirs => "dirs".into(),
            Filter::Docs => "docs".into(),
            Filter::Media => "media".into(),
            Filter::Archives => "archives".into(),
        };
        self.settings.save();
    }

    /// Переключить сортировку: клик по той же колонке инвертирует порядок.
    pub fn toggle_sort(&mut self, key: SortKey) {
        if self.browse.sort_key == key {
            self.browse.sort_asc = !self.browse.sort_asc;
        } else {
            self.browse.sort_key = key;
            self.browse.sort_asc = true;
        }
        self.browse.cursor = None;
        self.browse.anchor = None;
        self.recompute_browse_view();
        self.persist_browse_view_prefs();
    }

    /// Выделить всё, что видно в текущей папке/фильтре.
    pub fn select_all_visible(&mut self) {
        self.browse.selected = self.visible_indices().into_iter().collect();
    }

    /// Количество записей по категории (по всему архиву) — из кэша,
    /// заполняемого одним проходом в recompute_browse_view.
    pub fn category_count(&self, filter: Filter) -> usize {
        let idx = match filter {
            Filter::All => 0,
            Filter::Dirs => 1,
            Filter::Docs => 2,
            Filter::Media => 3,
            Filter::Archives => 4,
        };
        self.browse.cached_counts.get(idx).copied().unwrap_or(0)
    }

    /// Клик по строке таблицы (pos — позиция в видимом списке).
    pub fn click_row(&mut self, pos: usize, ctrl: bool, shift: bool, cx: &mut Context<Self>) {
        let vis = self.visible_indices();
        if vis.is_empty() {
            return;
        }
        let Some(&entry_idx) = vis.get(pos) else {
            return;
        };
        self.browse.cursor = Some(pos);
        if ctrl {
            if self.browse.selected.contains(&entry_idx) {
                self.browse.selected.remove(&entry_idx);
            } else {
                self.browse.selected.insert(entry_idx);
                self.browse.anchor = Some(pos);
            }
        } else if shift {
            // Защита от устаревшей точки (якоря) после смены фильтра/поиска
            let last = vis.len() - 1;
            let anchor = self.browse.anchor.unwrap_or(pos).min(last);
            let start = anchor.min(pos).min(last);
            let end = anchor.max(pos).min(last);
            self.browse.selected.clear();
            for &idx in &vis[start..=end] {
                self.browse.selected.insert(idx);
            }
        } else {
            self.browse.selected.clear();
            self.browse.selected.insert(entry_idx);
            self.browse.anchor = Some(pos);
        }
        cx.notify();
    }

    /// Вход в папку по двойному клику.
    /// Данные для drag из архива: (архив, индексы записей, их пути).
    /// Перетаскивается выделенное; клик по невыделенной строке — она одна.
    pub fn drag_data(&self, pos: usize) -> Option<(PathBuf, Vec<u32>, Vec<String>)> {
        let archive = self.arc_path.as_ref()?.clone();
        let vis = self.visible_indices();
        let entry_idx = *vis.get(pos)?;
        let sel: Vec<u32> = self.browse.selected.iter().copied().collect();
        let indices = if sel.contains(&entry_idx) && !sel.is_empty() {
            sel
        } else {
            vec![entry_idx]
        };
        let paths: Vec<String> = indices
            .iter()
            .filter_map(|i| self.entries.get(*i as usize).map(|e| e.path.clone()))
            .collect();
        Some((archive, indices, paths))
    }

    /// Переход в папку с записью в историю.
    fn navigate_to(&mut self, folder: String) {
        self.browse.nav.navigate(folder.clone());
        self.browse.cur_folder = folder;
        self.browse.selected.clear();
        self.browse.anchor = None;
        self.browse.cursor = None;
        self.recompute_browse_view();
    }

    pub fn enter_folder(&mut self, pos: usize, cx: &mut Context<Self>) {
        let vis = self.visible_indices();
        if let Some(&entry_idx) = vis.get(pos) {
            if let Some(e) = self.entries.get(entry_idx as usize) {
                if e.is_dir {
                    // без хвостового «/»: фильтр строит префикс «{cur_folder}/»
                    self.navigate_to(e.path.trim_end_matches('/').to_string());
                    cx.notify();
                }
            }
        }
    }

    /// «← Назад» по истории.
    pub fn nav_back(&mut self, cx: &mut Context<Self>) {
        if let Some(folder) = self.browse.nav.back() {
            self.browse.cur_folder = folder;
            self.browse.selected.clear();
            self.browse.anchor = None;
            self.browse.cursor = None;
            self.recompute_browse_view();
            cx.notify();
        }
    }

    /// «→ Вперёд» по истории.
    pub fn nav_forward(&mut self, cx: &mut Context<Self>) {
        if let Some(folder) = self.browse.nav.forward() {
            self.browse.cur_folder = folder;
            self.browse.selected.clear();
            self.browse.anchor = None;
            self.browse.cursor = None;
            self.recompute_browse_view();
            cx.notify();
        }
    }

    /// Клавиатурная навигация курсора по видимому списку. Без extend —
    /// выделение заменяется строкой курсора; с extend (Shift) — диапазон
    /// от якоря, как Shift+клик мышью.
    pub fn move_cursor(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        let len = self.browse.cached_visible.len();
        if len == 0 {
            return;
        }
        let last = len - 1;
        let cur = self.browse.cursor.unwrap_or(0);
        let next = (cur as isize + delta).clamp(0, last as isize) as usize;
        self.browse.cursor = Some(next);
        if extend {
            let anchor = self.browse.anchor.unwrap_or(cur).min(last);
            let start = anchor.min(next);
            let end = anchor.max(next);
            self.browse.selected.clear();
            for &idx in &self.browse.cached_visible[start..=end] {
                self.browse.selected.insert(idx);
            }
        } else {
            self.browse.selected.clear();
            self.browse
                .selected
                .insert(self.browse.cached_visible[next]);
            self.browse.anchor = Some(next);
        }
        // Дотянуть видимую область uniform_list до строки курсора.
        self.browse
            .rows_scroll
            .scroll_to_item(next, gpui::ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Курсор в начало/конец списка (Home/End), страница — ±PAGE строк.
    pub fn cursor_home_end(&mut self, to_end: bool, cx: &mut Context<Self>) {
        let len = self.browse.cached_visible.len();
        if len == 0 {
            return;
        }
        let target = if to_end { len - 1 } else { 0 };
        if let Some(cur) = self.browse.cursor {
            let delta = target as isize - cur as isize;
            self.move_cursor(delta, false, cx);
        } else {
            self.browse.cursor = Some(target);
            self.browse.selected.clear();
            self.browse
                .selected
                .insert(self.browse.cached_visible[target]);
            self.browse.anchor = Some(target);
            self.browse
                .rows_scroll
                .scroll_to_item(target, gpui::ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    /// «↑ Вверх» — в родительскую папку (или в корень).
    pub fn nav_up(&mut self, cx: &mut Context<Self>) {
        let parent = self
            .browse
            .cur_folder
            .rsplit_once('/')
            .map(|(p, _)| p.to_string())
            .unwrap_or_default();
        self.navigate_to(parent);
        cx.notify();
    }

    /// Перейти по крошке (part — уровень, 0 — корень архива).
    pub fn crumb_to(&mut self, part: usize, cx: &mut Context<Self>) {
        let target = if part == 0 {
            String::new()
        } else {
            let comps: Vec<&str> = self.browse.cur_folder.split('/').collect();
            comps
                .iter()
                .take(part)
                .copied()
                .collect::<Vec<_>>()
                .join("/")
        };
        self.navigate_to(target);
        cx.notify();
    }

    /// Enter на выделении: папка — войти, файл — открыть во внешней программе.
    /// Приоритет — строка курсора (клавиатурная навигация), иначе первое
    /// видимое выделенное.
    pub fn browse_enter(&mut self, cx: &mut Context<Self>) {
        let vis = self.visible_indices();
        let cursor_idx = self
            .browse
            .cursor
            .and_then(|pos| vis.get(pos).copied())
            .filter(|i| self.browse.selected.contains(i));
        let Some(idx) = cursor_idx.or_else(|| {
            vis.iter()
                .find(|i| self.browse.selected.contains(i))
                .copied()
        }) else {
            return;
        };
        let Some(e) = self.entries.get(idx as usize) else {
            return;
        };
        if e.is_dir {
            let pos = vis.iter().position(|i| *i == idx).unwrap_or(0);
            self.enter_folder(pos, cx);
        } else {
            self.preview_entries(vec![idx], cx);
        }
    }

    /// Открыть выделенные файлы во внешней программе
    /// (извлечение во временный каталог + ShellExecute).
    /// Ошибки показываются тостом (аудит: раньше были молчаливыми).
    /// Подтверждение «Открыть всё равно» для исполняемого файла.
    pub fn preview_confirm_yes(&mut self, cx: &mut Context<Self>) {
        let Some(indices) = self.preview_confirm.take() else {
            return;
        };
        self.preview_entries_inner(indices, cx, true);
    }

    /// Отмена открытия исполняемого файла.
    pub fn preview_confirm_no(&mut self, cx: &mut Context<Self>) {
        self.preview_confirm = None;
        cx.notify();
    }

    pub fn preview_entries(&mut self, indices: Vec<u32>, cx: &mut Context<Self>) {
        self.preview_entries_inner(indices, cx, false);
    }

    fn preview_entries_inner(&mut self, indices: Vec<u32>, cx: &mut Context<Self>, force: bool) {
        let Some(path) = self.arc_path.clone() else {
            return;
        };
        // Детерминированно: самый ранний по архиву файл из переданных;
        // извлекаем только его (раньше извлекалось всё выделенное, а
        // открывался случайный элемент порядка HashSet).
        let mut sorted = indices.clone();
        sorted.sort_unstable();
        let first = sorted
            .iter()
            .filter_map(|i| self.entries.get(*i as usize))
            .find(|e| !e.is_dir)
            .map(|e| (e.index, e.path.clone()));
        let Some((first_idx, rel)) = first else {
            return;
        };
        // Исполняемый файл: сначала явное подтверждение, потом запуск.
        if !force && is_executable_entry(&rel) {
            self.preview_confirm = Some(indices);
            cx.notify();
            return;
        }
        let path2 = path;
        let rel2 = rel;
        let indices2 = vec![first_idx];
        // Раунд 58 (49): превью раньше извлекало БЕЗ пароля и ключа —
        // в защищённых архивах всегда ошибка. KEM — ключ архива
        // (привязка «архив → ключ», затем активный; аудит K2 — раньше
        // брался кэш kem_key, пустой после старта приложения),
        // парольный — last_password (проверенный при открытии).
        let preview_auth = if auraarc_core::archives::aura_is_kem(&path2) {
            match self.kem_gate_nowin(&path2, cx) {
                Some(sk) => {
                    self.remember_kem_key_for(&path2);
                    Some(auraarc_core::archives::AuraAuth::MlKem(sk))
                }
                None => None,
            }
        } else if auraarc_core::archives::password_required(&path2) {
            self.last_password
                .clone()
                .map(auraarc_core::archives::AuraAuth::Password)
        } else {
            None
        };
        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let dir = preview_dir()?;
                    match auraarc_core::archives::extract_selected_with_auth_ref(
                        &path2,
                        &dir,
                        &indices2,
                        preview_auth.as_ref(),
                    ) {
                        Err(e) => Err(format!("Не удалось извлечь файл для просмотра: {e}")),
                        Ok(()) => {
                            // Путь собираем через safe_rel ядра: сырое имя
                            // из индекса («../», абсолютный путь) не должно
                            // уводить ShellExecute за пределы temp-каталога.
                            let Some(rel_path) =
                                auraarc_core::archives::safe_rel(std::path::Path::new(""), &rel2)
                            else {
                                return Err(format!("Небезопасное имя записи: {rel2}"));
                            };
                            let full = dir.join(&rel_path);
                            if !full.exists() {
                                return Err(format!("Файл не найден после извлечения: {rel2}"));
                            }
                            {
                                // Платформенный хелпер: ShellExecuteW (Windows) /
                                // open / xdg-open. Ошибка запуска — пользователю
                                // тостом (outcome ниже), а не только в журнал.
                                open_default_app(&full).map_err(|e| {
                                    format!(
                                        "Не удалось открыть «{rel2}» во внешней программе ({e})"
                                    )
                                })?;
                            }
                            Ok(())
                        }
                    }
                })
                .await;
            let Some(entity) = this.upgrade() else { return };
            cx.update(|app| {
                if let Err(msg) = outcome {
                    if let Some(win) = app.active_window() {
                        let _ = win.update(app, |_, window, cx| {
                            entity.update(cx, |this, cx| this.toast_err(msg, window, cx));
                        });
                    }
                }
            });
        })
        .detach();
    }

    /// Очистить временные каталоги превью от прошлых сессий.
    pub fn cleanup_previews() {
        let Ok(rd) = std::env::temp_dir().read_dir() else {
            return;
        };
        for e in rd.flatten() {
            if e.file_name()
                .to_string_lossy()
                .starts_with("AuraArcPreview-")
            {
                // удаляем только СТАРЫЕ каталоги: при открытии архива из
                // архива внешний процесс только что создал каталог превью
                // и запустил новый экземпляр — если новый экземпляр сразу
                // всё под sebe удалит, архив исчезнет до открытия
                // (list_entries упадёт → тост → паника Root-lease)
                let fresh = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .map(|age| age < std::time::Duration::from_secs(120))
                    .unwrap_or(true);
                if !fresh {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
    }

    /// Удалить превью-каталоги ЭТОГО процесса (имя содержит pid — см.
    /// preview_dir): чужие экземпляры (архив в архиве) не трогаем.
    /// Вызывается при закрытии окна/выходе.
    pub fn cleanup_own_previews() {
        let prefix = format!("AuraArcPreview-{}-", std::process::id());
        if let Ok(rd) = std::env::temp_dir().read_dir() {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().starts_with(&prefix) {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
    }

    /// Пути выделенных записей для буфера обмена (по одной строке пути,
    /// в порядке записей архива — детерминированно).
    pub fn copied_paths_text(&self) -> String {
        let mut indices: Vec<u32> = self.browse.selected.iter().copied().collect();
        indices.sort_unstable();
        indices
            .iter()
            .filter_map(|i| self.entries.get(*i as usize))
            .map(|e| e.path.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn selected_size(&self) -> u64 {
        // O(|выделенное|), а не O(все записи): index записи == её позиции
        // в entries (инвариант ядра), поэтому идём по самому выделению.
        self.browse
            .selected
            .iter()
            .filter_map(|i| self.entries.get(*i as usize))
            .map(|e| e.size)
            .sum()
    }

    // ------------------------------------------------------------------
    // Источники (Создать / SFX)
    // ------------------------------------------------------------------

    /// Добавить источники. Страницу НЕ меняет: потоки вызываются с той
    /// страницы, где пользователь работает («Создать» или «SFX»).
    pub fn add_sources(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for p in paths {
            if !self.sources.contains(&p) {
                self.sources.push(p);
            }
        }
        // имя архива по умолчанию — каталог + имя первого источника
        if let Some(first) = self.sources.first() {
            let raw = self.out.read(cx).value().to_string();
            if raw.trim().is_empty() {
                let ext = self.fmt.ext();
                let dir = first.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                let stem = first
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "архив".to_string());
                let def_text = dir
                    .join(format!("{stem}.{ext}"))
                    .to_string_lossy()
                    .to_string();
                self.out
                    .update(cx, |s, cx| s.set_value(def_text, window, cx));
            }
        }
        cx.notify();
    }

    pub fn remove_source(&mut self, idx: usize, cx: &mut Context<Self>) {
        if idx < self.sources.len() {
            let removed = self.sources.remove(idx);
            self.sfx_file_properties
                .retain(|path, _| path != &removed && !path.starts_with(&removed));
            self.sfx_expanded_dirs
                .retain(|path| path != &removed && !path.starts_with(&removed));
            self.sfx_dir_children
                .retain(|path, _| path != &removed && !path.starts_with(&removed));
            if self
                .sfx_selected_file
                .as_ref()
                .is_some_and(|path| path == &removed || path.starts_with(&removed))
            {
                self.sfx_selected_file = None;
                self.sfx_file_run_after_install = false;
                self.sfx_file_desktop_shortcut = false;
                self.sfx_file_startmenu_shortcut = false;
            }
            cx.notify();
        }
    }

    pub fn clear_sources(&mut self, cx: &mut Context<Self>) {
        self.sources.clear();
        self.sfx_file_properties.clear();
        self.sfx_expanded_dirs.clear();
        self.sfx_dir_children.clear();
        self.sfx_selected_file = None;
        self.sfx_file_run_after_install = false;
        self.sfx_file_desktop_shortcut = false;
        self.sfx_file_startmenu_shortcut = false;
        cx.notify();
    }

    pub fn select_sfx_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.save_current_sfx_file_properties(cx);
        let properties = self
            .sfx_file_properties
            .get(&path)
            .cloned()
            .unwrap_or_default();
        let shortcut_name = if properties.shortcut_name.trim().is_empty() {
            path.file_stem()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            properties.shortcut_name
        };
        self.sfx_file_args.update(cx, |state, cx| {
            state.set_value(properties.arguments, window, cx)
        });
        self.sfx_shortcut_name
            .update(cx, |state, cx| state.set_value(shortcut_name, window, cx));
        self.sfx_file_run_after_install = properties.run_after_install;
        self.sfx_file_desktop_shortcut = properties.desktop_shortcut;
        self.sfx_file_startmenu_shortcut = properties.startmenu_shortcut;
        self.sfx_selected_file = Some(path);
        cx.notify();
    }

    pub fn save_current_sfx_file_properties(&mut self, cx: &Context<Self>) {
        let Some(path) = self.sfx_selected_file.clone() else {
            return;
        };
        self.sfx_file_properties.insert(
            path,
            SfxFileProperties {
                run_after_install: self.sfx_file_run_after_install,
                desktop_shortcut: self.sfx_file_desktop_shortcut,
                startmenu_shortcut: self.sfx_file_startmenu_shortcut,
                shortcut_name: self.sfx_shortcut_name.read(cx).value().to_string(),
                arguments: self.sfx_file_args.read(cx).value().to_string(),
            },
        );
    }

    pub fn toggle_sfx_directory(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sfx_expanded_dirs.remove(&path) {
            cx.notify();
            return;
        }
        if !self.sfx_dir_children.contains_key(&path) {
            let entries = match std::fs::read_dir(&path) {
                Ok(entries) => entries,
                Err(error) => {
                    self.toast_err(
                        format!("Не удалось открыть папку {}: {error}", path.display()),
                        window,
                        cx,
                    );
                    return;
                }
            };
            let mut children = entries
                .filter_map(|entry| {
                    let path = entry.ok()?.path();
                    (!sfx_is_reparse(&path)).then_some(path)
                })
                .collect::<Vec<_>>();
            children.sort_by_key(|child| child.file_name().map(|name| name.to_os_string()));
            self.sfx_dir_children.insert(path.clone(), children);
        }
        self.sfx_expanded_dirs.insert(path);
        cx.notify();
    }

    pub fn add_files_flow(&self, window: &Window, cx: &Context<Self>) {
        let rx = dialog::open_files_dialog(tr("dlg_add_files"));
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(paths)) => {
                    with_app(cx, |app_entity, window, app| {
                        app_entity.update(app, |this, cx| {
                            let before = this.sources.len();
                            this.add_sources(paths, window, cx);
                            let added = this.sources.len() - before;
                            if added > 0 {
                                this.toast_ok(tr("toast_dobavleno_istochnikov_arg"), window, cx);
                            }
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    pub fn add_folder_flow(&self, window: &Window, cx: &Context<Self>) {
        let rx = dialog::pick_folder_dialog(tr("dlg_add_folder"));
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(path)) => {
                    with_app(cx, |app_entity, window, app| {
                        app_entity.update(app, |this, cx| {
                            let added = if this.sources.contains(&path) { 0 } else { 1 };
                            this.add_sources(vec![path], window, cx);
                            if added > 0 {
                                this.toast_ok(tr("toast_dobavlena_papka_istochnik"), window, cx);
                            }
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    // ------------------------------------------------------------------
    // Перетаскивание файлов в окно
    // ------------------------------------------------------------------

    pub fn handle_dropped(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dropping = false;
        if paths.is_empty() {
            return;
        }
        // Окно обзора открытого архива: перетаскивание файлов добавляет их
        // В АРХИВ (WinRAR-поведение), а не в «Создать».
        if self.page == Page::Browse {
            if let Some(path) = self.arc_path.clone() {
                self.add_into_archive(path, paths.to_vec(), window, cx);
                return;
            }
        }
        // Один архив — открыть на обзор (форматы определяет движок)
        if paths.len() == 1 && auraarc_core::archives::is_openable_archive(&paths[0]) {
            self.open_archive(paths[0].clone(), window, cx);
            return;
        }
        // Иначе — всё в источники
        let mut added = 0;
        for p in paths {
            if !self.sources.contains(p) {
                self.sources.push(p.clone());
                added += 1;
            }
        }
        if added > 0 {
            // перетаскивание со страницы SFX не должно уводить в «Создать»
            if self.page != Page::Sfx {
                self.page = Page::Create;
            }
            // имя архива по умолчанию — каталог + имя первого источника
            let raw = self.out.read(cx).value().to_string();
            if raw.trim().is_empty() {
                let first = &self.sources[0];
                let ext = self.fmt.ext();
                let dir = first.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                let stem = first
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "архив".to_string());
                let def_text = dir
                    .join(format!("{stem}.{ext}"))
                    .to_string_lossy()
                    .to_string();
                self.out
                    .update(cx, |s, cx| s.set_value(def_text, window, cx));
            }
            self.toast_ok(tr("toast_dobavleno_istochnikov_arg"), window, cx);
        }
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Операции с архивом
    // ------------------------------------------------------------------

    /// Раунд 58 (66): запуск извлечения KEM-архива с уже полученным
    /// ключом (после kem_gate и, при подтверждении перезаписи, ow-диалога).
    pub(crate) fn start_kem_extract(
        &mut self,
        path: PathBuf,
        dir: PathBuf,
        selected: Option<Vec<u32>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sk = match self.kem_gate(&path) {
            KemGateResult::Ok(sk) => sk,
            KemGateResult::Locked => {
                self.set_page(Page::Keys, cx);
                self.toast_err(
                    "Зашифрован ML-KEM-ключом: хранилище заблокировано — введите мастер-пароль",
                    window,
                    cx,
                );
                return;
            }
            KemGateResult::NoKey(n) => {
                self.toast_err(
                    if n > 0 {
                        format!(
                            "Зашифрован ML-KEM-ключом: активируйте нужный ключ в Менеджере ключей (в контейнере {n})"
                        )
                    } else {
                        "Зашифрован ML-KEM-ключом: добавьте файл ключа в Менеджере ключей".to_string()
                    },
                    window,
                    cx,
                );
                return;
            }
        };
        let label = "Извлечение…";
        let flat = !self.settings.extract_full_paths;
        let subtitle = format!("{} → {}", path.display(), dir.display());
        let result_dir = dir.clone();
        let handle = match selected {
            None => ops::run_extract_secret(path, dir.clone(), sk),
            Some(idx) => ops::run_extract_selected_secret_ex(path, dir, idx, sk, flat, false),
        };
        let gw = crate::cliwin::gui_open(
            "AuraArc — Извлечение",
            "Извлечение архива",
            &subtitle,
            handle.cleanup.clone(),
            handle.cancel.clone(),
            handle.pause.clone(),
            self.settings.dark_theme,
            cx,
        );
        self.begin_op_result_w(label, handle, gw, result_dir, cx);
    }

    /// Извлечь всё (selected = None) или выбранные записи.
    pub fn extract_flow(&self, selected: Option<Vec<u32>>, window: &Window, cx: &Context<Self>) {
        let Some(path) = self.arc_path.clone() else {
            return;
        };
        let confirm = self.settings.confirm_overwrite;
        // Снимок уже загруженного списка: конфликты считаем по нему,
        // а не перечитыванием архива с диска (полный парс индекса).
        let entries_snapshot = self.entries.clone();
        let rx = dialog::pick_folder_dialog("Куда извлечь");
        cx.spawn_in(window, async move |_, cx| {
            let dir = match dialog::await_dialog(rx, cx).await {
                Ok(Some(dir)) => dir,
                Ok(None) => return,
                Err(msg) => {
                    show_dialog_error(cx, msg).await;
                    return;
                }
            };
            let non_empty = std::fs::read_dir(&dir)
                .map(|mut it| it.next().is_some())
                .unwrap_or(false);
            // Конфликты считаем в фоне по снимку загруженного списка
            // («Обзор» держит полную запись открытого архива) — без
            // перечитывания и парса индекса с диска. Снимок пуст только
            // для по-настоящему пустого архива либо когда список ещё не
            // загружен — тогда прежний путь с перечитыванием.
            // Раунд 58 (64): зашифрованный архив запечатан — список без
            // секрета не читается, поэтому для защищённых архивов конфликты
            // не считаются заранее; KEM-гейт сработает ниже и ow-диалог
            // возьмёт ключ из kem_gate_nowin.
            let needs_pw = auraarc_core::archives::password_required(&path);
            let conflicts_out = if needs_pw {
                (0usize, Vec::new(), 0usize)
            } else {
                let path_bg = path.clone();
                let dir_bg = dir.clone();
                let sel_bg = selected.clone();
                cx.background_executor()
                    .spawn(async move {
                        if entries_snapshot.is_empty() {
                            overwrite_conflicts(&path_bg, &dir_bg, sel_bg.as_ref(), None)
                        } else {
                            count_overwrite_conflicts(&entries_snapshot, &dir_bg, sel_bg.as_ref())
                        }
                    })
                    .await
            };
            with_app(cx, |app_entity, window, app| {
                app_entity.update(app, |this, cx| {
                    // Раунд 58 (39): KEM-архив — ML-KEM-ключ из настроек.
                    // Раунд 58 (66): архив запечатан — конфликты считаются
                    // В ФОНЕ С КЛЮЧОМ (как для парольных, аудит K6), затем
                    // ow-диалог или сразу извлечение.
                    if auraarc_core::archives::aura_is_kem(&path) {
                        // Раунд 58 (66): намерение «извлечь» — после
                        // разблокировки хранилища продолжим само
                        this.pending_unlock = Some(PendingUnlock::Extract {
                            path: path.clone(),
                            dir: dir.clone(),
                            selected: selected.clone(),
                        });
                        let sk = match this.kem_gate(&path) {
                            KemGateResult::Ok(sk) => sk,
                            KemGateResult::Locked => {
                                this.set_page(Page::Keys, cx);
                                this.toast_err(
                                    "Зашифрован ML-KEM-ключом: хранилище заблокировано — введите мастер-пароль",
                                    window,
                                    cx,
                                );
                                return;
                            }
                            KemGateResult::NoKey(n) => {
                                this.pending_unlock = None;
                                this.toast_err(
                                    if n > 0 {
                                        format!(
                                            "Зашифрован ML-KEM-ключом: активируйте нужный ключ в Менеджере ключей (в контейнере {n})"
                                        )
                                    } else {
                                        "Зашифрован ML-KEM-ключом: добавьте файл ключа в Менеджере ключей".to_string()
                                    },
                                    window,
                                    cx,
                                );
                                return;
                            }
                        };
                        this.pending_unlock = None;
                        this.remember_kem_key_for(&path);
                        if confirm && non_empty {
                            let path2 = path.clone();
                            let dir2 = dir.clone();
                            let sel2 = selected.clone();
                            let sk2 = sk.clone();
                            // Конфликты — по уже загруженному списку открытого
                            // архива в фоне; перечитывание с ключом — только
                            // запасной путь для пустого снимка.
                            let entries2 = this.entries.clone();
                            cx.spawn(async move |this, cx| {
                                let path_bg = path2.clone();
                                let dir_bg = dir2.clone();
                                let sel_bg = sel2.clone();
                                let sk_bg = sk2.clone();
                                let conflicts_out = cx
                                    .background_executor()
                                    .spawn(async move {
                                        if entries2.is_empty() {
                                            overwrite_conflicts_secret(
                                                &path_bg,
                                                &dir_bg,
                                                sel_bg.as_ref(),
                                                Some(
                                                    &auraarc_core::aura::AuraSecret::MlKem(sk_bg),
                                                ),
                                            )
                                        } else {
                                            count_overwrite_conflicts(
                                                &entries2,
                                                &dir_bg,
                                                sel_bg.as_ref(),
                                            )
                                        }
                                    })
                                    .await;
                                if let Some(entity) = this.upgrade() {
                                    cx.update(|app| {
                                        let Some(window) = app.active_window() else {
                                            return;
                                        };
                                        let _ = window.update(app, |_, window, app| {
                                            entity.update(app, |this, cx| {
                                                if this.busy_notify(cx) {
                                                    return;
                                                }
                                                let (conflicts, conflict_files, total) = conflicts_out;
                                                if conflicts > 0 {
                                                    crate::startup::log(&format!(
                                                        "extract_flow: конфликт файлов (KEM): {conflicts}/{total}"
                                                    ));
                                                    this.ow = Some(OverwritePrompt {
                                                        path: path2.clone(),
                                                        dir: dir2.clone(),
                                                        selected: sel2.clone(),
                                                        conflicts,
                                                        total,
                                                        conflict_files,
                                                    });
                                                    cx.notify();
                                                    return;
                                                }
                                                this.start_kem_extract(
                                                    path2.clone(),
                                                    dir2.clone(),
                                                    sel2.clone(),
                                                    window,
                                                    cx,
                                                );
                                            });
                                        });
                                    });
                                }
                            })
                            .detach();
                            return;
                        }
                        this.start_kem_extract(path, dir, selected, window, cx);
                        return;
                    }
                    // зашифрованный архив — сначала пароль
                    if needs_pw {
                        this.ask_password(PwMode::Extract, path, dir, selected, cx);
                        return;
                    }
                    // конфликт имён: какие распаковываемые файлы уже есть?
                    let (conflicts, conflict_files, total) = conflicts_out;
                    if confirm && non_empty && conflicts > 0 {
                        crate::startup::log(&format!(
                            "extract_flow: конфликт файлов: {conflicts}/{total}"
                        ));
                        this.ow = Some(OverwritePrompt {
                            path: path.clone(),
                            dir: dir.clone(),
                            selected: selected.clone(),
                            conflicts,
                            total,
                            conflict_files,
                        });
                        cx.notify();
                        return;
                    }
                    let label = "Извлечение…";
                    let flat = !this.settings.extract_full_paths;
                    if this.busy_notify(cx) {
                        return;
                    }
                    let subtitle = format!(
                        "{} → {}",
                        path.display(),
                        dir.display()
                    );
                    let result_dir = dir.clone();
                    let handle = match selected {
                        None => ops::run_extract(path, dir.clone()),
                        Some(idx) => {
                            ops::run_extract_selected_ex(path, dir, idx, None, flat, false)
                        }
                    };
                    let gw = crate::cliwin::gui_open(
                        "AuraArc — Извлечение",
                        "Извлечение архива",
                        &subtitle,
                        handle.cleanup.clone(),
                        handle.cancel.clone(),
                        handle.pause.clone(),
                        this.settings.dark_theme,
                        cx,
                    );
                    this.begin_op_result_w(label, handle, gw, result_dir, cx);
                });
            });
        })
        .detach();
    }

    /// Диалог конфликта: «Заменить всё».
    pub fn ow_replace(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.ow.take() else { return };
        if self.busy_notify(cx) {
            cx.notify();
            return;
        }
        // Раунд 58 (52), аудит K-2: KEM проверяется ДО пароля — иначе
        // last_password от ранее открытого парольного архива уводит
        // операцию на пароль и она гарантированно падает
        let is_kem = auraarc_core::archives::aura_is_kem(&p.path);
        // Раунд 58 (39): KEM-архив — ML-KEM-ключ вместо пароля.
        // Раунд 58 (49): ключ архива (привязка), не активный; запоминаем.
        let kem_sk = if is_kem {
            let sk = self.kem_gate_nowin(&p.path, cx);
            if sk.is_some() {
                self.remember_kem_key_for(&p.path);
            }
            sk
        } else {
            None
        };
        // Раунд 58 (71), аудит UX: гейт увёл в Менеджер ключей — без ключа
        // извлечение гарантированно падало крипто-ошибкой в прогрессе.
        if is_kem && kem_sk.is_none() {
            cx.notify();
            return;
        }
        let pw = if !is_kem && auraarc_core::archives::password_required(&p.path) {
            self.last_password.clone()
        } else {
            None
        };
        let label = "Извлечение…";
        let flat = !self.settings.extract_full_paths;
        let subtitle = format!("{} → {}", p.path.display(), p.dir.display());
        // Раунд 58 (73), аудит: KEM-ветка без unwrap — ключ уже проверен
        // выше (is_kem && kem_sk.is_none() → выход); ключевое извлечение
        // всегда через ветку kem_sk Some.
        let handle = if let Some(sk) = kem_sk {
            match &p.selected {
                None => ops::run_extract_secret(p.path.clone(), p.dir.clone(), sk),
                Some(idx) => ops::run_extract_selected_secret_ex(
                    p.path.clone(),
                    p.dir.clone(),
                    idx.clone(),
                    sk,
                    flat,
                    true,
                ),
            }
        } else {
            match (&p.selected, pw) {
                (None, None) => ops::run_extract(p.path, p.dir.clone()),
                (None, Some(pw)) => ops::run_extract_pw(p.path, p.dir.clone(), pw),
                (Some(idx), None) => ops::run_extract_selected_ex(
                    p.path,
                    p.dir.clone(),
                    idx.clone(),
                    None,
                    flat,
                    true,
                ),
                (Some(idx), Some(pw)) => ops::run_extract_selected_ex(
                    p.path,
                    p.dir.clone(),
                    idx.clone(),
                    Some(pw),
                    flat,
                    true,
                ),
            }
        };
        let gw = crate::cliwin::gui_open(
            "AuraArc — Извлечение",
            "Извлечение архива",
            &subtitle,
            handle.cleanup.clone(),
            handle.cancel.clone(),
            handle.pause.clone(),
            self.settings.dark_theme,
            cx,
        );
        self.begin_op_result_w(label, handle, gw, p.dir.clone(), cx);
    }

    /// Диалог конфликта: «Пропустить существующие» — распаковка без
    /// конфликтных записей.
    pub fn ow_skip(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.ow.take() else { return };
        // Раунд 58 (49): аудит K3 — раньше KEM-ветки не было и извлечение
        // шло без ключа (pw для KEM всегда None); ключ передаём в шаг 2
        let kem_sk = if auraarc_core::archives::aura_is_kem(&p.path) {
            let sk = self.kem_gate_nowin(&p.path, cx);
            if sk.is_some() {
                self.remember_kem_key_for(&p.path);
            }
            sk
        } else {
            None
        };
        // Раунд 58 (71): без ключа KEM-ветка не должна уходить на путь без
        // секрета (гейт уже перевёл в Менеджер ключей).
        if auraarc_core::archives::aura_is_kem(&p.path) && kem_sk.is_none() {
            cx.notify();
            return;
        }
        let pw = if auraarc_core::archives::password_required(&p.path)
            && !auraarc_core::archives::aura_is_kem(&p.path)
        {
            self.last_password.clone()
        } else {
            None
        };
        // чтение индекса — в фоне (UI-поток не замирает); для KEM — с
        // секретом ключа, иначе запечатанный список не читается и шаг 2
        // никогда не наступит (аудит браузера).
        let secret = match &kem_sk {
            Some(sk) => Some(auraarc_core::aura::AuraSecret::MlKem(sk.clone())),
            None => pw.clone().map(auraarc_core::aura::AuraSecret::Password),
        };
        let path = p.path.clone();
        cx.spawn(async move |this, cx| {
            let entries = cx
                .background_executor()
                .spawn(async move {
                    auraarc_core::archives::list_entries_with_secret(&path, secret.as_ref())
                })
                .await;
            if let Some(entity) = this.upgrade() {
                cx.update(|app| {
                    let Some(win) = app.active_window() else {
                        return;
                    };
                    let _ = win.update(app, |_, _window, cx| {
                        entity.update(cx, |this, cx| {
                            let Ok(entries) = entries else {
                                // список не читается — нечего пропустить
                                cx.notify();
                                return;
                            };
                            this.ow_skip_step2(p.clone(), entries, pw, kem_sk, cx);
                        });
                    });
                });
            }
        })
        .detach();
    }

    /// Второй шаг «Пропустить существующие»: список уже прочитан в фоне.
    fn ow_skip_step2(
        &mut self,
        p: OverwritePrompt,
        entries: Vec<ArchiveEntry>,
        pw: Option<String>,
        kem_sk: Option<auraarc_core::kem::MlKemSecretKey>,
        cx: &mut Context<Self>,
    ) {
        // Раунд 58 (71): защитный гейт — если ML-KEM-ключ не получен,
        // извлечение без него бессмысленно (пароль для .aura не подходит).
        if auraarc_core::archives::aura_is_kem(&p.path) && kem_sk.is_none() {
            cx.notify();
            return;
        }
        let conflict_set: HashSet<u32> = p.conflict_files.iter().copied().collect();
        let indices: Vec<u32> = match &p.selected {
            Some(sel) => sel
                .iter()
                .filter(|i| !conflict_set.contains(i))
                .copied()
                .collect(),
            None => entries
                .iter()
                .filter(|e| !conflict_set.contains(&e.index))
                .map(|e| e.index)
                .collect(),
        };
        if indices.is_empty() {
            cx.notify();
            return;
        }
        let label = "Извлечение…";
        let flat = !self.settings.extract_full_paths;
        let subtitle = format!("{} → {}", p.path.display(), p.dir.display());
        let handle = match kem_sk {
            Some(sk) => {
                ops::run_extract_selected_secret_ex(p.path, p.dir.clone(), indices, sk, flat, false)
            }
            None => match pw {
                None => {
                    ops::run_extract_selected_ex(p.path, p.dir.clone(), indices, None, flat, false)
                }
                Some(pw) => ops::run_extract_selected_ex(
                    p.path,
                    p.dir.clone(),
                    indices,
                    Some(pw),
                    flat,
                    false,
                ),
            },
        };
        let gw = crate::cliwin::gui_open(
            "AuraArc — Извлечение",
            "Извлечение архива",
            &subtitle,
            handle.cleanup.clone(),
            handle.cancel.clone(),
            handle.pause.clone(),
            self.settings.dark_theme,
            cx,
        );
        self.begin_op_result_w(label, handle, gw, p.dir.clone(), cx);
    }

    /// Диалог конфликта: «Отмена».
    pub fn ow_cancel(&mut self, cx: &mut Context<Self>) {
        self.ow = None;
        cx.notify();
    }

    /// Диалог конфликта: «Переименовать» — существующие файлы остаются,
    /// новые извлекаются рядом с номером («имя (2).ext»). Относится и к
    /// неконфликтным записям: они распаковываются как обычно.
    pub fn ow_rename(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.ow.take() else { return };
        // Раунд 58 (52), аудит K-2: KEM-архив открывается без пароля
        let pw = if auraarc_core::archives::aura_is_kem(&p.path) {
            None
        } else if auraarc_core::archives::password_required(&p.path) {
            self.last_password.clone()
        } else {
            None
        };
        // чтение индекса — в фоне; KEM — с секретом ключа (без него
        // запечатанный список не читается, и «Переименовать» молча умирал).
        let secret = match self.current_auth_secret(&p.path) {
            Ok(secret) => secret,
            Err(_) => {
                cx.notify();
                return;
            }
        };
        let path = p.path.clone();
        cx.spawn(async move |this, cx| {
            let entries = cx
                .background_executor()
                .spawn(async move {
                    auraarc_core::archives::list_entries_with_secret(&path, secret.as_ref())
                })
                .await;
            if let Some(entity) = this.upgrade() {
                cx.update(|app| {
                    let Some(win) = app.active_window() else {
                        return;
                    };
                    let _ = win.update(app, |_, _window, cx| {
                        entity.update(cx, |this, cx| {
                            let Ok(entries) = entries else {
                                cx.notify();
                                return;
                            };
                            this.ow_rename_step2(p.clone(), entries, pw, cx);
                        });
                    });
                });
            }
        })
        .detach();
    }

    /// Второй шаг «Переименовать»: список уже прочитан в фоне.
    fn ow_rename_step2(
        &mut self,
        p: OverwritePrompt,
        entries: Vec<ArchiveEntry>,
        pw: Option<String>,
        cx: &mut Context<Self>,
    ) {
        // распаковываем тот же набор, что выбрал пользователь: выделенные
        // записи или все файлы архива (папки обрабатываются функциями сами)
        let indices: Vec<u32> = match &p.selected {
            Some(sel) => sel.clone(),
            None => entries.iter().map(|e| e.index).collect(),
        };
        if indices.is_empty() {
            cx.notify();
            return;
        }
        let label = "Извлечение…";
        let flat = !self.settings.extract_full_paths;
        let subtitle = format!("{} → {}", p.path.display(), p.dir.display());
        // Раунд 58 (39): KEM-архив — извлечение-рядом с ML-KEM-ключом.
        // Раунд 58 (49): ключ архива (привязка), запоминаем (аудит K7).
        // Раунд 58 (52), аудит K-2: без условия pw.is_none() — KEM не
        // должен зависеть от пароля сеанса
        let kem_sk = if auraarc_core::archives::aura_is_kem(&p.path) {
            let sk = self.kem_gate_nowin(&p.path, cx);
            if sk.is_some() {
                self.remember_kem_key_for(&p.path);
            }
            sk
        } else {
            None
        };
        // Раунд 58 (71): KEM без ключа — не извлекаем (гейт уже в Keys).
        if auraarc_core::archives::aura_is_kem(&p.path) && kem_sk.is_none() {
            cx.notify();
            return;
        }
        let handle = ops::run_extract_rename_ex(p.path, p.dir.clone(), indices, pw, flat, kem_sk);
        let gw = crate::cliwin::gui_open(
            "AuraArc — Извлечение",
            "Извлечение архива",
            &subtitle,
            handle.cleanup.clone(),
            handle.cancel.clone(),
            handle.pause.clone(),
            self.settings.dark_theme,
            cx,
        );
        self.begin_op_result_w(label, handle, gw, p.dir.clone(), cx);
    }

    /// Проверка целостности (полная распаковка во временный каталог).
    pub fn test_flow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.arc_path.clone() else {
            return;
        };
        // Раунд 58 (39): KEM-архив проверяется ML-KEM-ключом
        if auraarc_core::archives::aura_is_kem(&path) {
            let sk = match self.kem_gate(&path) {
                KemGateResult::Ok(sk) => sk,
                KemGateResult::Locked => {
                    self.set_page(Page::Keys, cx);
                    self.toast_err(
                        "Зашифрован ML-KEM-ключом: хранилище заблокировано — введите мастер-пароль",
                        window,
                        cx,
                    );
                    return;
                }
                KemGateResult::NoKey(n) => {
                    self.toast_err(
                        if n > 0 {
                            format!(
                                "Зашифрован ML-KEM-ключом: активируйте нужный ключ в Менеджере ключей (в контейнере {n})"
                            )
                        } else {
                            "Зашифрован ML-KEM-ключом: добавьте файл ключа в Менеджере ключей".to_string()
                        },
                        window,
                        cx,
                    );
                    return;
                }
            };
            let subtitle = path.to_string_lossy().to_string();
            let handle = ops::run_test_secret(path, sk);
            let gw = crate::cliwin::gui_open(
                "AuraArc — Проверка",
                "Проверка целостности",
                &subtitle,
                handle.cleanup.clone(),
                handle.cancel.clone(),
                handle.pause.clone(),
                self.settings.dark_theme,
                cx,
            );
            self.begin_op_w("Проверка целостности…", handle, gw, cx);
            return;
        }
        if auraarc_core::archives::password_required(&path) {
            let dir = std::env::temp_dir();
            self.ask_password(PwMode::Test, path, dir, None, cx);
            return;
        }
        let subtitle = path.to_string_lossy().to_string();
        let handle = ops::run_test(path);
        let gw = crate::cliwin::gui_open(
            "AuraArc — Проверка",
            "Проверка целостности",
            &subtitle,
            handle.cleanup.clone(),
            handle.cancel.clone(),
            handle.pause.clone(),
            self.settings.dark_theme,
            cx,
        );
        self.begin_op_w("Проверка целостности…", handle, gw, cx);
    }

    /// Раунд 58 (41): GC tombstones — физически убрать удалённое.
    pub fn gc_flow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.arc_path.clone() else {
            return;
        };
        if !auraarc_core::archives::is_aura(&path) {
            self.toast_err(tr("toast_gc_dostupen_tolko_dlya_arkhivov_aura"), window, cx);
            return;
        }
        // Раунд 58 (64): запечатанный архив — проверка tombstones требует
        // секрета, поэтому гейт идёт ПЕРЕД проверкой.
        let gc_secret: Option<auraarc_core::aura::AuraSecret> =
            if auraarc_core::archives::aura_is_kem(&path) {
                match self.kem_gate(&path) {
                    KemGateResult::Ok(sk) => Some(auraarc_core::aura::AuraSecret::MlKem(sk)),
                    KemGateResult::Locked => {
                        self.set_page(Page::Keys, cx);
                        self.toast_err(
                            "Зашифрован ML-KEM-ключом: хранилище заблокировано — введите мастер-пароль",
                            window,
                            cx,
                        );
                        None
                    }
                    KemGateResult::NoKey(n) => {
                        self.toast_err(
                            if n > 0 {
                                format!(
                                    "Зашифрован ML-KEM-ключом: активируйте нужный ключ в Менеджере ключей (в контейнере {n})"
                                )
                            } else {
                                "Зашифрован ML-KEM-ключом: добавьте файл ключа в Менеджере ключей".to_string()
                            },
                            window,
                            cx,
                        );
                        None
                    }
                }
            } else if auraarc_core::archives::password_required(&path) {
                self.last_password
                    .clone()
                    .map(auraarc_core::aura::AuraSecret::Password)
            } else {
                None
            };
        if auraarc_core::archives::password_required(&path) && gc_secret.is_none() {
            // ключ/пароль недоступны — гейт уже перевёл в Менеджер ключей,
            // парольный запросим оверлеем
            if !auraarc_core::archives::aura_is_kem(&path) {
                let dir = std::env::temp_dir();
                self.ask_password(PwMode::Gc, path, dir, None, cx);
            }
            return;
        }
        let has_tombstones = auraarc_core::aura::open_index_secret(&path, gc_secret.as_ref())
            .map(|(idx, _, _)| !idx.tombstones.is_empty())
            .unwrap_or(false);
        if !has_tombstones {
            self.toast_err(
                "В архиве нет удалённых записей — сжимать нечего",
                window,
                cx,
            );
            return;
        }
        if auraarc_core::archives::aura_is_kem(&path) {
            let sk = match self.kem_gate(&path) {
                KemGateResult::Ok(sk) => sk,
                KemGateResult::Locked => {
                    self.set_page(Page::Keys, cx);
                    self.toast_err(
                        "Зашифрован ML-KEM-ключом: хранилище заблокировано — введите мастер-пароль",
                        window,
                        cx,
                    );
                    return;
                }
                KemGateResult::NoKey(n) => {
                    self.toast_err(
                        if n > 0 {
                            format!(
                                "Зашифрован ML-KEM-ключом: активируйте нужный ключ в Менеджере ключей (в контейнере {n})"
                            )
                        } else {
                            "Зашифрован ML-KEM-ключом: добавьте файл ключа в Менеджере ключей".to_string()
                        },
                        window,
                        cx,
                    );
                    return;
                }
            };
            let subtitle = path.to_string_lossy().to_string();
            let result_dir = path
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .to_path_buf();
            let handle = ops::run_gc_secret(path, sk);
            let gw = crate::cliwin::gui_open(
                "AuraArc — Сжатие",
                "Сжатие архива (удалённое — физически)",
                &subtitle,
                handle.cleanup.clone(),
                handle.cancel.clone(),
                handle.pause.clone(),
                self.settings.dark_theme,
                cx,
            );
            self.begin_op_edited_result_w("Сжатие архива (GC)…", handle, gw, result_dir, cx);
            return;
        }
        if auraarc_core::archives::password_required(&path) {
            match self.last_password.clone() {
                Some(pw) => {
                    let subtitle = path.to_string_lossy().to_string();
                    let result_dir = path
                        .parent()
                        .unwrap_or(std::path::Path::new("."))
                        .to_path_buf();
                    let handle = ops::run_gc_pw(path, pw);
                    let gw = crate::cliwin::gui_open(
                        "AuraArc — Сжатие",
                        "Сжатие архива (удалённое — физически)",
                        &subtitle,
                        handle.cleanup.clone(),
                        handle.cancel.clone(),
                        handle.pause.clone(),
                        self.settings.dark_theme,
                        cx,
                    );
                    self.begin_op_edited_result_w(
                        "Сжатие архива (GC)…",
                        handle,
                        gw,
                        result_dir,
                        cx,
                    );
                }
                None => {
                    let dir = std::env::temp_dir();
                    self.ask_password(PwMode::Gc, path, dir, None, cx);
                }
            }
            return;
        }
        let subtitle = path.to_string_lossy().to_string();
        let result_dir = path
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .to_path_buf();
        let handle = ops::run_gc(path);
        let gw = crate::cliwin::gui_open(
            "AuraArc — Сжатие",
            "Сжатие архива (удалённое — физически)",
            &subtitle,
            handle.cleanup.clone(),
            handle.cancel.clone(),
            handle.pause.clone(),
            self.settings.dark_theme,
            cx,
        );
        self.begin_op_edited_result_w("Сжатие архива (GC)…", handle, gw, result_dir, cx);
    }

    // ------------------------------------------------------------------
    // Пароль зашифрованного архива (оверлей)
    // ------------------------------------------------------------------

    /// Перейти к «Обзору» с паролем, проверенным в текущем сеансе.
    pub fn apply_browse_password(
        &mut self,
        entries: Vec<ArchiveEntry>,
        path: PathBuf,
        pw: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Раунд 58 (56), UX-5: пароль проверен — запоминаем в хранилище
        if self.keystore_ready() {
            self.remember_archive_password(&path, &pw);
        }
        let wants_extract = self.pending_extract.as_deref() == Some(path.as_path());
        self.apply_browse(entries, path, window, cx);
        self.set_last_password(Some(pw));
        if wants_extract {
            self.pending_extract = None;
            self.extract_flow(None, window, cx);
        }
    }

    /// Только установка состояния оверлея пароля, без I/O.
    pub fn show_pw_overlay(&mut self, mode: PwMode, path: PathBuf, cx: &mut Context<Self>) {
        let prompt = PwPrompt {
            path,
            dir: PathBuf::new(),
            selected: None,
            extra: Vec::new(),
            rename: None,
            mode,
        };
        self.last_pw = Some(prompt.clone());
        // Раунд 58 (56), UX-6: сохранённые пароли/ключ для архива
        self.pw_candidates = self.pw_candidates_for(&prompt.path);
        self.pw_list_open = false;
        self.pw = Some(prompt);
        self.pw_focus_pending = true;
        cx.notify();
    }

    /// Заменить пароль: прежняя копия в памяти ЗАТИРАЕТСЯ (zeroize),
    /// а не просто перезаписывается ссылкой.
    pub fn set_last_password(&mut self, pw: Option<String>) {
        if let Some(mut old) = self.last_password.take() {
            use zeroize::Zeroize;
            old.zeroize();
        }
        self.last_password = pw;
    }

    /// Раунд 58 (39): ML-KEM-ключ из файла настроек (лениво, с кэшем).
    /// Раунд 58 (49): ключ для конкретного архива: сначала привязка
    /// «архив → ключ» из настроек, затем активный ключ контейнера.
    /// Раунд 58 (50): привязка по uid архива (секция футера kind 3)
    /// имеет приоритет — она переживает перенос и переименование файла.
    // ================= Раунд 58 (56): хранилище (UX-4/UX-7) =================

    /// Хранилище заблокировано? (файл есть, но не расшифрован)
    pub fn keystore_locked(&self) -> bool {
        self.keystore.is_none() && crate::keystore::vault_exists()
    }

    /// Нужно ли шифровать хранилище (файл уже создан или создаётся).
    pub fn keystore_ready(&self) -> bool {
        self.keystore.is_some()
    }

    /// Разблокировка по полю оверлея (Enter/кнопка). window — из кнопки
    /// (очистка поля); из Enter-подписки None — поле очистится при
    /// следующей перерисовке менеджера.
    pub fn keystore_unlock_submit(
        &mut self,
        mut window: Option<&mut gpui::Window>,
        cx: &mut gpui::Context<Self>,
    ) {
        let pass = self.keystore_unlock_input.read(cx).value().to_string();
        let clear_input =
            |this: &mut Self, cx: &mut gpui::Context<Self>, window: Option<&mut gpui::Window>| {
                if let Some(window) = window {
                    this.keystore_unlock_input
                        .update(cx, |s, cx| s.set_value("", window, cx));
                }
            };
        if pass.is_empty() && !self.keystore_missing {
            // пустой пароль — только для режима «не требовать» (файл
            // уже сохранён с пустым паролем); иначе это ошибка ввода
            if crate::keystore::vault_exists() {
                match crate::keystore::load("") {
                    Ok(vault) => {
                        // Аудит 2026-12-13 (В-4): галочка снята, а vault
                        // по-прежнему под пустым паролем — НЕ открываем
                        // молча. Пользователь вводит новый пароль ниже:
                        // ветка load(&pass) мигрирует пустой→заданный.
                        if !self.keystore_no_ask_toggle {
                            self.keystore_error = "Хранилище сохранено без пароля, а галочка \
                                «Не требовать пароль» снята — введите новый мастер-пароль"
                                .into();
                            cx.notify();
                            return;
                        }
                        self.keystore = Some(vault.clone());
                        self.keystore_pw = Some(zeroize::Zeroizing::new(String::new()));
                        self.keystore_missing = false;
                        self.keystore_error.clear();
                        self.keystore_restore_to_settings(&vault);
                        clear_input(self, cx, window.as_deref_mut());
                        // Раунд 58 (66): продолжить прерванное блокировкой
                        self.run_pending_after_unlock(window, cx);
                        cx.notify();
                        return;
                    }
                    Err(_) => {
                        self.keystore_error =
                            "Пустой пароль не подходит: хранилище защищено".into();
                        cx.notify();
                        return;
                    }
                }
            } else {
                self.keystore_error = "Введите мастер-пароль".into();
                cx.notify();
                return;
            }
        }
        self.keystore_error.clear();
        if self.keystore_missing || !crate::keystore::vault_exists() {
            // Раунд 58 (57): пустой мастер-пароль при УСТАНОВКЕ — ошибка,
            // а не тихое создание незащищённого хранилища
            if pass.is_empty() {
                self.keystore_error =
                    "Введите непустой мастер-пароль (или галочку «Не требовать пароль» — тогда при следующем запуске)".into();
                cx.notify();
                return;
            }
            // Установка мастер-пароля: новое хранилище + миграция из
            // settings.json (список файлов, имена, привязки)
            let mut vault = auraarc_core::vault::Vault::new();
            self.keystore_migrate_into(&mut vault);
            match crate::keystore::save(&vault, &pass) {
                Ok(()) => {
                    self.keystore = Some(vault);
                    self.keystore_pw = Some(zeroize::Zeroizing::new(pass));
                    self.keystore_missing = false;
                    // ИСПРАВЛЕНИЕ 0.3.4: НЕ удаляем plaintext .key файлы автоматически.
                    // В 0.3.1 они работали напрямую; авто-удаление ломало доступ к архивам
                    // после перезапуска (файл удалён, vault залочен при следующем запуске).
                    // self.purge_vaulted_keyfiles();  // ОТКЛЮЧЕНО
                    clear_input(self, cx, window);
                    cx.notify();
                }
                Err(e) => {
                    self.keystore_error = format!("Хранилище не сохранено: {e}");
                    cx.notify();
                }
            }
            return;
        }
        match crate::keystore::load(&pass) {
            Ok(vault) => {
                self.keystore = Some(vault.clone());
                // Раунд 58 (56), UX-4: галочка «Не требовать пароль» —
                // пересохранить хранилище с пустым паролем (при следующем
                // запуске откроется само); сняли галочку — вернём пароль
                let effective_pw = if self.keystore_no_ask_toggle {
                    String::new()
                } else {
                    pass.clone()
                };
                self.keystore_pw = Some(zeroize::Zeroizing::new(effective_pw.clone()));
                let _ = crate::keystore::save(&vault, &effective_pw);
                self.keystore_missing = false;
                // восстановить имена/привязки из хранилища в рабочие
                // настройки (файловые пути по source_path)
                self.keystore_restore_to_settings(&vault);
                clear_input(self, cx, window.as_deref_mut());
                // Раунд 58 (66): продолжить прерванное блокировкой
                self.run_pending_after_unlock(window, cx);
                cx.notify();
            }
            Err(e) => {
                // Аудит 2026-12-13 (В-4): vault мог остаться под пустым
                // паролем (галочку сняли в прошлом сеансе). Если пустой
                // пароль открывает его — мигрируем на заданный (toggle
                // OFF) или открываем пустым (toggle ON).
                match crate::keystore::load("") {
                    Ok(vault) => {
                        self.keystore = Some(vault.clone());
                        if self.keystore_no_ask_toggle {
                            self.keystore_pw = Some(zeroize::Zeroizing::new(String::new()));
                        } else {
                            self.keystore_pw = Some(zeroize::Zeroizing::new(pass.clone()));
                            if let Err(se) = crate::keystore::save(&vault, &pass) {
                                self.keystore_error = format!("Хранилище не перешифровано: {se}");
                                self.keystore = None;
                                self.keystore_pw = None;
                                cx.notify();
                                return;
                            }
                        }
                        self.keystore_missing = false;
                        self.keystore_error.clear();
                        self.keystore_restore_to_settings(&vault);
                        clear_input(self, cx, window.as_deref_mut());
                        self.run_pending_after_unlock(window, cx);
                        cx.notify();
                    }
                    Err(_) => {
                        self.keystore_error = e;
                        cx.notify();
                    }
                }
            }
        }
    }

    /// Раунд 58 (66): выполнить действие, прерванное блокировкой
    /// хранилища (открыть/извлечь архив). Без окна (Enter-сабмит) —
    /// берём активное окно в фоне.
    fn run_pending_after_unlock(
        &mut self,
        window: Option<&mut gpui::Window>,
        cx: &mut gpui::Context<Self>,
    ) {
        let Some(pending) = self.pending_unlock.take() else {
            return;
        };
        match window {
            Some(window) => self.execute_pending_unlock(pending, window, cx),
            None => {
                cx.spawn(async move |_this, cx| {
                    cx.update(|app| {
                        if let Some(win) = app.active_window() {
                            let _ = win.update(app, |_, window, app| {
                                if let Some(appref) = app.try_global::<crate::state::AppRef>() {
                                    if let Some(entity) = appref.0.upgrade() {
                                        entity.update(app, |this, cx| {
                                            this.execute_pending_unlock(pending, window, cx);
                                        });
                                    }
                                }
                            });
                        }
                    });
                })
                .detach();
            }
        }
    }

    fn execute_pending_unlock(
        &mut self,
        pending: PendingUnlock,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match pending {
            PendingUnlock::Open(path) => {
                self.open_archive(path, window, cx);
            }
            PendingUnlock::Extract {
                path,
                dir,
                selected,
            } => {
                self.start_kem_extract(path, dir, selected, window, cx);
            }
        }
    }

    /// Сохранить хранилище (вызывать после КАЖДОГО изменения данных).
    /// Возвращает Ok(()) при успехе, Err(msg) при ошибке — вызывающий ОБЯЗАН обработать.
    pub fn keystore_persist(&mut self) -> Result<(), String> {
        let Some(vault) = self.keystore.clone() else {
            return Err("vault не загружен в память".into());
        };
        let Some(pw) = self.keystore_pw.clone() else {
            return Err("нет мастер-пароля для сохранения vault".into());
        };
        crate::keystore::save(&vault, &pw)
            .map_err(|e| format!("сохранение хранилища ключей: {e}"))
    }

    /// Кнопка «Заблокировать»: ключи и пароли стираются из памяти.
    pub fn keystore_lock(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) {
        self.keystore = None;
        self.keystore_pw = None;
        // кэш ключей в памяти больше не действует
        self.kem_key = None;
        self.kem_key_from = None;
        self.create_kem_pick = None;
        self.kem_fingerprints.clear();
        // Аудит 2026-12-13 (Н-1): пароли архивов — тоже за блокировкой.
        self.last_password = None;
        self.pw_candidates.clear();
        self.keys_tab = 0;
        self.toast_ok(tr("toast_khranilishche_zablokirovano"), window, cx);
        cx.notify();
    }

    /// Перенести текущие ключи/имена/привязки из settings.json в новое
    /// хранилище (один раз, при установке мастер-пароля).
    fn keystore_migrate_into(&mut self, vault: &mut auraarc_core::vault::Vault) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        for keyfile in self.settings.kem_keys.clone() {
            let Ok((sk, pk)) = auraarc_core::kem::load_pair_file(std::path::Path::new(&keyfile))
            else {
                continue;
            };
            let label = self.kem_key_label(&keyfile);
            let is_default = self.settings.kem_keyfile.as_deref() == Some(keyfile.as_str());
            let Ok(mut entry) =
                auraarc_core::vault::make_keypair_entry(&label, &sk, &pk, now, is_default)
            else {
                continue;
            };
            entry.source_path = keyfile.clone();
            vault.upsert_entry(entry, now);
        }
        for (id, keyfile) in self.settings.kem_archive_keys.clone() {
            let fp = match auraarc_core::kem::load_pair_file(std::path::Path::new(&keyfile)) {
                Ok((_, pk)) => auraarc_core::vault::fingerprint_of(pk.as_bytes()),
                Err(_) => continue,
            };
            let uid = id.strip_prefix("uid:").map(str::to_string);
            let path = match &uid {
                Some(_) => String::new(),
                None => id.clone(),
            };
            vault.bind_archive(uid.as_deref(), &path, &fp, now);
        }
    }

    /// После разблокировки: имена и привязки из хранилища — в РАНТАЙМ-кэш
    /// (settings.kem_* больше не пишутся на диск — раунд 58 (72): vault
    /// единственный источник на диске; файловые операции продолжают
    /// работать по путям из source_path).
    fn keystore_restore_to_settings(&mut self, vault: &auraarc_core::vault::Vault) {
        let mut changed = false;
        for e in &vault.data.entries {
            if e.source_path.is_empty() {
                continue;
            }
            if !self.settings.kem_keys.iter().any(|k| k == &e.source_path) {
                self.settings.kem_keys.push(e.source_path.clone());
                changed = true;
            }
            if !e.label.trim().is_empty()
                && self.settings.kem_key_labels.get(&e.source_path) != Some(&e.label)
            {
                self.settings
                    .kem_key_labels
                    .insert(e.source_path.clone(), e.label.clone());
                changed = true;
            }
            if e.is_default && self.settings.kem_keyfile.as_deref() != Some(e.source_path.as_str())
            {
                self.settings.kem_keyfile = Some(e.source_path.clone());
                changed = true;
            }
        }
        for b in &vault.data.bindings {
            let keyfile = match vault
                .data
                .entries
                .iter()
                .find(|e| e.fingerprint == b.key_fingerprint)
            {
                Some(e) if !e.source_path.is_empty() => e.source_path.clone(),
                _ => continue,
            };
            let id = if b.archive_uid.is_empty() || b.archive_uid.starts_with("path:") {
                b.archive_uid.clone()
            } else {
                format!("uid:{}", b.archive_uid)
            };
            let path = if id.starts_with("uid:") {
                id.clone()
            } else {
                b.last_known_path.clone()
            };
            if path.is_empty() {
                continue;
            }
            if self.settings.kem_archive_keys.get(&path) != Some(&keyfile) {
                self.settings.kem_archive_keys.insert(path, keyfile);
                changed = true;
            }
        }
        // Раунд 58 (72): settings.save() больше не нужен — kem_* поля не
        // сериализуются; кэш живёт в памяти до конца сеанса.
        let _ = changed;
        // ИСПРАВЛЕНИЕ 0.3.4: НЕ удаляем plaintext .key файлы автоматически.
        // В 0.3.1 они работали напрямую; авто-удаление ломало доступ к архивам
        // после перезапуска (файл удалён, vault залочен при следующем запуске).
        // self.purge_vaulted_keyfiles();  // ОТКЛЮЧЕНО
        // Вместо этого: загружаем все ключи из vault в память (кеш),
        // чтобы после удаления plaintext-файлов они оставались
        // доступными без перезапуска программы.
        for e in &vault.data.entries {
            if !e.source_path.is_empty() {
                // Ключ с source_path: load_secret_for_keyfile найдёт
                // секрет в vault (vault_secret_for_keyfile по source_path)
                // и закэширует его.
                let _ = self.load_secret_for_keyfile(&e.source_path);
            }
        }
        // Дефолтный ключ активен.
        if let Some(default_path) = self.settings.kem_keyfile.clone() {
            if let Some(sk) = self.load_secret_for_keyfile(&default_path) {
                self.kem_key = Some(sk);
                self.kem_key_from = Some(default_path);
            }
        }
    }

    /// Аудит 2026-12-13 (К-2): удалить .key файлы, секрет которых подтверждён
    /// в vault НА ДИСКЕ (свежий load под текущим мастер-паролем). Файл без
    /// записи в vault или при ошибке чтения хранилища НЕ трогаем.
    /// ОТКЛЮЧЕНО в 0.3.4: авто-удаление ломало доступ к ключам после перезапуска.
    #[allow(dead_code)]
    fn purge_vaulted_keyfiles(&mut self) {
        let Some(pw) = self.keystore_pw.clone() else {
            return;
        };
        let Ok(vault) = crate::keystore::load(&pw) else {
            return;
        };
        for e in &vault.data.entries {
            if e.source_path.is_empty() {
                continue;
            }
            if vault.secret_by_fingerprint(&e.fingerprint).is_none() {
                continue;
            }
            let path = std::path::Path::new(&e.source_path);
            if !path.is_file() {
                continue;
            }
            match std::fs::remove_file(path) {
                Ok(()) => crate::startup::log(&format!(
                    "ML-KEM: plaintext .key удалён (секрет в vault): {}",
                    path.display()
                )),
                Err(err) => crate::startup::log(&format!(
                    "ML-KEM: не удалось удалить .key {}: {err}",
                    path.display()
                )),
            }
        }
    }

    /// Раунд 58 (56), UX-5: сохранить пароль успешно проверенного архива.
    pub fn remember_archive_password(&mut self, archive: &std::path::Path, pw: &str) {
        let Some(vault) = self.keystore.clone() else {
            return;
        };
        if pw.is_empty() {
            return;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let mut vault = vault;
        let id = match auraarc_core::aura::read_archive_uid(archive) {
            Some(uid) => uid,
            None => normalize_archive_key(archive),
        };
        // Раунд 58 (57): перезапись хранилища (Argon2 ~64 МиБ) только при
        // реальном изменении — пароль открыли повторно, писать нечего
        let changed =
            vault.remember_password(&id, &normalize_archive_key(archive), pw.as_bytes(), now);
        self.keystore = Some(vault);
        if changed {
            let _ = self.keystore_persist();
        }
    }

    /// Раунд 58 (56), UX-6: кандидаты для оверлея пароля — сохранённые
    /// пароли + ключ привязки (метка, значение).
    pub fn pw_candidates_for(&self, archive: &std::path::Path) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        let Some(vault) = &self.keystore else {
            return out;
        };
        let uid = auraarc_core::aura::read_archive_uid(archive);
        let norm = normalize_archive_key(archive);
        for (i, p) in vault.data.passwords.iter().enumerate() {
            let matches = uid.as_deref().map(|u| p.archive_id == u).unwrap_or(false)
                || p.archive_id == norm
                || p.last_known_path.to_lowercase() == norm;
            if matches {
                if let Ok(s) = String::from_utf8(p.password.clone()) {
                    out.push((format!("Пароль #{}", i + 1), format!("p:{s}")));
                }
            }
        }
        // ключ привязки — одним пунктом
        if let Some(vault2) = self.keystore.as_ref() {
            if let Some(b) = vault2.binding_for(uid.as_deref(), &norm) {
                if let Some(e) = vault2
                    .data
                    .entries
                    .iter()
                    .find(|e| e.fingerprint == b.key_fingerprint)
                {
                    let label = if e.label.is_empty() {
                        "ML-KEM ключ".to_string()
                    } else {
                        e.label.clone()
                    };
                    out.push((format!("Ключ: {label}"), format!("k:{}", e.source_path)));
                }
            }
        }
        out
    }

    /// Раунд 58 (56), UX-6: применить выбранного кандидата в оверлее.
    pub fn pw_apply_candidate(
        &mut self,
        value: &str,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        self.pw_list_open = false;
        if let Some(text) = value.strip_prefix("p:") {
            self.pw_entry
                .update(cx, |s, cx| s.set_value(text, window, cx));
            self.password_submit(cx);
            return;
        }
        if let Some(keyfile) = value.strip_prefix("k:") {
            // подставить ключ в кэш — последующие операции найдут его
            if let Ok((sk, _pk)) = auraarc_core::kem::load_pair_file(std::path::Path::new(keyfile))
            {
                self.kem_key = Some(sk);
                self.kem_key_from = Some(keyfile.to_string());
                self.pw = None;
                self.toast_ok(tr("toast_klyuch_podstavlen_povtorite_operatsiyu"), window, cx);
                cx.notify();
            }
        }
    }

    // ================= конец хранилища =================

    /// Аудит 2026-12-13 (К-2): секрет ключа — из ЗАШИФРОВАННОГО vault по
    /// отпечатку (запись ищется по source_path; если .key уже удалён —
    /// отпечаток известен из записи). Fallback — публичная часть .key
    /// файла только для вычисления отпечатка; сам seed из файла берётся
    /// лишь вызывающим кодом как легаси (ключи, ещё не импортированные
    /// в vault).
    fn vault_secret_for_keyfile(&self, keyfile: &str) -> Option<auraarc_core::kem::MlKemSecretKey> {
        let vault = self.keystore.as_ref()?;
        if let Some(entry) = vault.data.entries.iter().find(|e| e.source_path == keyfile) {
            if let Some(sk) = vault.secret_by_fingerprint(&entry.fingerprint) {
                return Some(sk);
            }
        }
        let (_sk_file, pk) =
            auraarc_core::kem::load_pair_file(std::path::Path::new(keyfile)).ok()?;
        let fp = auraarc_core::vault::fingerprint_of(pk.as_bytes());
        vault.secret_by_fingerprint(&fp)
    }

    /// Загрузить секрет ключа по пути файла: сначала vault (К-2), затем —
    /// легаси .key. Кеширует в kem_key/kem_key_from как раньше.
    fn load_secret_for_keyfile(
        &mut self,
        keyfile: &str,
    ) -> Option<auraarc_core::kem::MlKemSecretKey> {
        if let Some(sk) = self.vault_secret_for_keyfile(keyfile) {
            self.kem_key = Some(sk.clone());
            self.kem_key_from = Some(keyfile.to_string());
            return Some(sk);
        }
        match auraarc_core::kem::load_pair_file(std::path::Path::new(keyfile)) {
            Ok((sk, _pk)) => {
                self.kem_key = Some(sk.clone());
                self.kem_key_from = Some(keyfile.to_string());
                Some(sk)
            }
            Err(_) => None,
        }
    }

    pub(crate) fn kem_secret_for(
        &mut self,
        archive: &std::path::Path,
    ) -> Option<auraarc_core::kem::MlKemSecretKey> {
        // Раунд 58 (56), UX-4: пока хранилище заблокировано, ключи
        // недоступны (архив ML-KEM не откроется до разблокировки)
        if self.keystore_locked() {
            return None;
        }
        if let Some(uid) = auraarc_core::aura::read_archive_uid(archive) {
            let key = format!("uid:{uid}");
            if let Some(keyfile) = self.settings.kem_archive_keys.get(&key).cloned() {
                if let Some(sk) = self.load_secret_for_keyfile(&keyfile) {
                    return Some(sk);
                }
            }
        }
        let norm = normalize_archive_key(archive);
        if let Some(keyfile) = self.settings.kem_archive_keys.get(&norm).cloned() {
            if let Some(sk) = self.load_secret_for_keyfile(&keyfile) {
                return Some(sk);
            }
        }
        self.kem_secret()
    }

    /// Раунд 58 (49): запомнить, каким ключом открывался этот архив
    /// (привязка сохраняется в настройках — при следующей операции
    /// подставится автоматически, даже если активный ключ другой).
    /// Раунд 58 (50): для архивов с uid — ТОЛЬКО uid-привязка (переживает
    /// перенос/переименование, и счётчик архивов не задваивается);
    /// для старых архивов без uid — по нормализованному пути.
    pub(crate) fn remember_kem_key_for(&mut self, archive: &std::path::Path) {
        let Some(keyfile) = self.kem_key_from.clone() else {
            return;
        };
        // Раунд 58 (52), аудит K-1: привязываем ТОЛЬКО ключ, который
        // реально открывает архив (декапсуляция конверта). Иначе активный
        // «не тот» ключ навсегда отравляет привязку: архив перестаёт
        // открываться даже после активации правильного ключа.
        let Some(sk) = self.kem_key.clone() else {
            return;
        };
        if !auraarc_core::aura::kem_key_opens(archive, &sk) {
            return;
        }
        let mut changed = false;
        match auraarc_core::aura::read_archive_uid(archive) {
            Some(uid) => {
                let key = format!("uid:{uid}");
                if self.settings.kem_archive_keys.get(&key) != Some(&keyfile) {
                    self.settings.kem_archive_keys.insert(key, keyfile);
                    changed = true;
                }
            }
            None => {
                let norm = normalize_archive_key(archive);
                if self.settings.kem_archive_keys.get(&norm) != Some(&keyfile) {
                    self.settings.kem_archive_keys.insert(norm, keyfile);
                    changed = true;
                }
            }
        }
        // Раунд 58 (72): settings.save() убран — привязка живёт только
        // в зашифрованном хранилище (+ рантайм-кэш)
        let _ = changed;
        // Раунд 58 (56), UX-4: привязка — и в зашифрованном хранилище
        if let (Some(vault), Some(pw)) = (self.keystore.clone(), self.keystore_pw.clone()) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let mut vault = vault;
            if let Ok(pk) = auraarc_core::kem::public_of(&sk) {
                let fp = auraarc_core::vault::fingerprint_of(pk.as_bytes());
                match auraarc_core::aura::read_archive_uid(archive) {
                    Some(uid) => {
                        vault.bind_archive(Some(&uid), &normalize_archive_key(archive), &fp, now)
                    }
                    None => vault.bind_archive(None, &normalize_archive_key(archive), &fp, now),
                }
                let _ = crate::keystore::save(&vault, &pw);
                self.keystore = Some(vault);
            }
        }
    }

    /// Раунд 58 (50): выбрать ключ контейнера на странице «Создать»
    /// (глобальный активный ключ не меняется). Раунд 58 (52): по пути
    /// файла, аудит K-17: ошибка загрузки — тост, а не тихий лог.
    pub fn pick_create_kem(
        &mut self,
        keyfile: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if !self.settings.kem_keys.iter().any(|k| k == keyfile) {
            return;
        }
        match self.load_secret_for_keyfile(keyfile) {
            Some(_sk) => {
                // Раунд 58 (57): выбор СВОЕГО ключа отменяет чужой .pub
                // (pub_fp в start_create имеет приоритет — иначе выбор
                // своего ключа молча игнорировался)
                self.create_kem_pub_fp = None;
                self.create_kem_pick = Some(keyfile.to_string());
            }
            None => {
                self.toast_err(
                    format!("Ключ недоступен: секрет не найден ни в хранилище, ни в файле {keyfile}"),
                    window,
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// Раунд 58 (50): человекочитаемое имя ключа (карточка):
    /// метка из настроек или имя файла без расширения.
    pub fn kem_key_label(&self, keyfile: &str) -> String {
        if let Some(label) = self.settings.kem_key_labels.get(keyfile) {
            if !label.trim().is_empty() {
                return label.clone();
            }
        }
        std::path::Path::new(keyfile)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| keyfile.to_string())
    }

    /// Раунд 58 (50): отпечаток ключа blake3(pk)[..16] (hex), с кэшем.
    pub fn kem_key_fingerprint(&mut self, keyfile: &str) -> Option<String> {
        if let Some(fp) = self.kem_fingerprints.get(keyfile) {
            return Some(fp.clone());
        }
        let (_, pk) = auraarc_core::kem::load_pair_file(std::path::Path::new(keyfile)).ok()?;
        let fp = auraarc_core::vault::fingerprint_of(pk.as_bytes());
        self.kem_fingerprints
            .insert(keyfile.to_string(), fp.clone());
        Some(fp)
    }

    /// Раунд 58 (50): сколько архивов привязано к этому ключу
    /// (привязки «архив → ключ», uid: и path:).
    pub fn kem_key_archives_count(&self, keyfile: &str) -> usize {
        self.settings
            .kem_archive_keys
            .values()
            .filter(|v| v.as_str() == keyfile)
            .count()
    }

    /// Раунд 58 (57), аудит K-8: импорт ЧУЖОГО публичного ключа (.pub):
    /// карточка PublicOnly в хранилище; архив под него может создать
    /// владелец .key-файла.
    pub fn import_kem_pub_flow(&mut self, window: &Window, cx: &Context<Self>) {
        let rx = dialog::open_file_dialog_filtered(
            "Импорт публичного ключа ML-KEM",
            &[("pub", "*.pub")],
        );
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(file)) => {
                    // Аудит 2026-12-13 (В-6): одного размера мало — ключ
                    // обязан быть валидной точкой ML-KEM-768, иначе
                    // подменённый .pub молча принимался в хранилище.
                    let loaded = std::fs::read(&file)
                        .ok()
                        .filter(|b| auraarc_core::kem::is_valid_public_key(b))
                        .map(|b| {
                            let mut arr = [0u8; 1184];
                            arr.copy_from_slice(&b);
                            auraarc_core::kem::MlKemPublicKey::from_bytes(arr)
                        });
                    let valid = loaded.is_some();
                    with_app(cx, |app_entity, window, app| {
                        app_entity.update(app, |this, cx| match (valid, loaded) {
                            (true, Some(pk)) => {
                                let label = std::path::Path::new(&file)
                                    .file_stem()
                                    .map(|s| s.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| "чужой .pub".into());
                                let now = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_secs())
                                    .unwrap_or(0);
                                if let Some(vault) = this.keystore.clone() {
                                    match auraarc_core::vault::make_public_entry(&label, &pk, now) {
                                        Ok(entry) => {
                                            // Аудит 2026-12-13 (В-6): полный
                                            // отпечаток в тосте — получатель
                                            // сверяет его с владельцем .pub
                                            // вне канала передачи файла.
                                            let fp = entry.fingerprint.clone();
                                            let mut vault = vault;
                                            vault.upsert_entry(entry, now);
                                            this.keystore = Some(vault);
                                            let _ = this.keystore_persist();
                                            this.toast_ok(
                                                format!(
                                                    "Публичный ключ импортирован: {label} \
                                                     (отпечаток {fp} — сверьте с владельцем)"
                                                ),
                                                window,
                                                cx,
                                            );
                                        }
                                        Err(e) => {
                                            this.toast_err(
                                                format!("Не удалось импортировать ключ: {e}"),
                                                window,
                                                cx,
                                            );
                                        }
                                    }
                                } else {
                                    this.toast_err(
                                        "Хранилище заблокировано — разблокируйте Менеджер ключей",
                                        window,
                                        cx,
                                    );
                                }
                                cx.notify();
                            }
                            _ => {
                                this.toast_err(
                                    "Это не публичный ключ ML-KEM-768 (.pub = 1184 байта)",
                                    window,
                                    cx,
                                );
                            }
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Раунд 58 (50): начать переименование ключа (инлайн-поле ввода).
    pub fn start_kem_key_rename(
        &mut self,
        keyfile: &str,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let label = self.kem_key_label(keyfile);
        let input =
            cx.new(|cx| gpui_component::input::InputState::new(window, cx).default_value(label));
        // Enter в поле — подтвердить переименование
        cx.subscribe(
            &input,
            |this, _, ev: &gpui_component::input::InputEvent, cx| {
                if let gpui_component::input::InputEvent::PressEnter { .. } = ev {
                    this.commit_kem_key_rename(cx);
                }
            },
        )
        .detach();
        // Раунд 58 (54), аудит K-18: при активном поиске строка с формой
        // переименования исчезала из отфильтрованного списка — форма
        // «зависала». Сбрасываем поиск на время правки.
        self.key_search_text.clear();
        self.key_search
            .update(cx, |s, cx| s.set_value("", window, cx));
        input.update(cx, |s, cx| s.focus(window, cx));
        self.key_rename = Some((keyfile.to_string(), input));
        cx.notify();
    }

    /// Раунд 58 (50): подтвердить переименование (значение поля ввода).
    pub fn commit_kem_key_rename(&mut self, cx: &mut gpui::Context<Self>) {
        let Some((keyfile, input)) = self.key_rename.take() else {
            return;
        };
        let label = input.read(cx).value().trim().to_string();
        if !label.is_empty() {
            self.settings
                .kem_key_labels
                .insert(keyfile.clone(), label.clone());
            self.settings.save();
            // Раунд 58 (56), UX-4: имя — и в зашифрованном хранилище
            // (карточка по source_path; .key-файл мог быть удалён)
            let fp = self
                .keystore
                .as_ref()
                .and_then(|v| {
                    v.data
                        .entries
                        .iter()
                        .find(|e| e.source_path == keyfile)
                        .map(|e| e.fingerprint.clone())
                })
                .or_else(|| self.kem_key_fingerprint(&keyfile));
            if let Some(vault) = self.keystore.clone() {
                let _now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let mut vault = vault;
                if let Some(fp) = fp {
                    if let Some(e) = vault.data.entries.iter_mut().find(|e| e.fingerprint == fp) {
                        e.label = label;
                    }
                    self.keystore = Some(vault);
                    let _ = self.keystore_persist();
                }
            }
        }
        cx.notify();
    }

    /// Раунд 58 (50): отменить переименование.
    pub fn cancel_kem_key_rename(&mut self, cx: &mut gpui::Context<Self>) {
        self.key_rename = None;
        cx.notify();
    }

    /// Раунд 58 (50): экспорт публичного ключа (.pub) — для тех, кто
    /// хочет создавать архивы, которые откроет этот ключ.
    pub fn export_kem_pub_flow(&mut self, keyfile: &str, window: &Window, cx: &Context<Self>) {
        let label = self.kem_key_label(keyfile);
        let safe: String = label
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '_' })
            .collect();
        let default_dir = crate::settings::kem_keys_dir();
        let default_name = default_dir.join(format!("{safe}.pub"));
        let rx = dialog::save_dialog(
            "Экспорт публичного ключа ML-KEM",
            &default_name.to_string_lossy(),
            "pub",
        );
        let keyfile2 = keyfile.to_string();
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(dest)) => {
                    let loaded = auraarc_core::kem::load_pair_file(std::path::Path::new(&keyfile2))
                        .map(|(_, pk)| pk);
                    with_app(cx, |app_entity, window, app| {
                        app_entity.update(app, |this, cx| match loaded {
                            Ok(pk) => match pk.as_bytes() {
                                bytes => match std::fs::write(&dest, bytes) {
                                    Ok(()) => this.toast_ok(
                                        format!("Публичный ключ сохранён: {}", dest.display()),
                                        window,
                                        cx,
                                    ),
                                    Err(e) => this.toast_err(
                                        format!("Не удалось записать .pub: {e}"),
                                        window,
                                        cx,
                                    ),
                                },
                            },
                            Err(_) => this.toast_err(tr("toast_klyuch_nedostupen_arg"), window, cx),
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Раунд 58 (50): экспорт приватного ключа (.key) — для тех, кто
    /// хочет использовать этот ключ для шифрования. Секрет берётся
    /// из vault (если .key файл удалён) или из самого файла.
    pub fn export_kem_priv_flow(&mut self, keyfile: &str, window: &Window, cx: &Context<Self>) {
        let label = self.kem_key_label(keyfile);
        let safe: String = label
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '_' })
            .collect();
        let default_dir = crate::settings::kem_keys_dir();
        let default_name = default_dir.join(format!("{safe}.key"));
        let rx = dialog::save_dialog(
            "Экспорт приватного ключа ML-KEM",
            &default_name.to_string_lossy(),
            "key",
        );
        let keyfile2 = keyfile.to_string();
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(dest)) => {
                    with_app(cx, |app_entity, window, app| {
                        app_entity.update(app, |this, cx| {
                            // Загрузка секрета: сначала vault, затем .key файл
                            let sk = match this.load_secret_for_keyfile(&keyfile2) {
                                Some(sk) => sk,
                                None => {
                                    this.toast_err(
                                        "Ключ недоступен: секрет не найден (файл удалён и хранилище заблокировано?)".to_string(),
                                        window,
                                        cx,
                                    );
                                    return;
                                }
                            };
                            // Публичный ключ из секрета
                            let pk = match auraarc_core::kem::public_of(&sk) {
                                Ok(pk) => pk,
                                Err(e) => {
                                    this.toast_err(
                                        format!("Не удалось получить публичный ключ: {e}"),
                                        window,
                                        cx,
                                    );
                                    return;
                                }
                            };
                            // Сохраняем полную пару (sk + pk) как .key файл
                            match auraarc_core::kem::save_pair_file(&dest, &sk, &pk) {
                                Ok(()) => this.toast_ok(
                                    format!("Приватный ключ сохранён: {}", dest.display()),
                                    window,
                                    cx,
                                ),
                                Err(e) => this.toast_err(
                                    format!("Не удалось записать .key: {e}"),
                                    window,
                                    cx,
                                ),
                            }
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Раунд 58 (49): добавить файл ключа в контейнер (без дубликатов).
    /// Раунд 58 (56), UX-4: материал ключа — и в зашифрованное хранилище.
    /// Возвращает Ok(()) если ключ добавлен в vault И сохранён на диск,
    /// Err(msg) если vault заблокирован или ошибка записи.
    fn add_key_to_container(&mut self, keyfile: &str) -> Result<(), String> {
        if !self.settings.kem_keys.iter().any(|k| k == keyfile) {
            self.settings.kem_keys.push(keyfile.to_string());
        }
        let Some(vault) = self.keystore.clone() else {
            return Err("хранилище заблокировано — ключ добавлен только в список настроек".into());
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let (sk, pk) = auraarc_core::kem::load_pair_file(std::path::Path::new(keyfile))
            .map_err(|e| format!("не удалось прочитать ключ для vault: {e}"))?;
        let label = self.kem_key_label(keyfile);
        let mut entry = auraarc_core::vault::make_keypair_entry(&label, &sk, &pk, now, false)
            .map_err(|e| format!("не удалось создать запись vault: {e}"))?;
        entry.source_path = keyfile.to_string();
        let mut vault = vault;
        vault.upsert_entry(entry, now);
        self.keystore = Some(vault);
        self.keystore_persist()
    }

    /// Раунд 58 (49): сделать ключ активным по пути из контейнера.
    /// Сначала пытается загрузить секрет из vault (К-2), затем из plaintext-файла.
    pub fn activate_kem_key(
        &mut self,
        keyfile: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let sk = self.load_secret_for_keyfile(keyfile);
        let Some(sk) = sk else {
            // Раунд 58 (52), аудит K-17: ошибка видна в UI
            crate::startup::log(&format!("ML-KEM: активация ключа: ключ не найден ни в vault, ни в файле {keyfile}"));
            self.toast_err(tr("toast_klyuch_nedostupen_sekret_ne_nayden_fayl_udalyon_i_"), window, cx);
            return;
        };
        // Раунд 58 (56): публичный нужен для хранилища — до move
        let pk_for_vault = auraarc_core::kem::public_of(&sk).ok();
        self.kem_key = Some(sk);
        self.kem_key_from = Some(keyfile.to_string());
        self.settings.kem_keyfile = Some(keyfile.to_string());
        // Раунд 58 (52), аудит K-3: активация синхронизирует выбор
        // на странице «Создать»; аудит K-10: инвалидируем кэш
        self.create_kem_pick = Some(keyfile.to_string());
        self.kem_fingerprints.remove(keyfile);
        self.settings.save();
        // Раунд 58 (56), UX-4: ключ по умолчанию — и в хранилище
        if let Some(vault) = self.keystore.clone() {
            let _now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let mut vault = vault;
            if let Some(pk) = pk_for_vault {
                let fp = auraarc_core::vault::fingerprint_of(pk.as_bytes());
                vault.set_default_by_fingerprint(&fp);
                self.keystore = Some(vault);
                let _ = self.keystore_persist();
            }
        }
        cx.notify();
    }

    /// Раунд 58 (49): убрать ключ из контейнера (файл не удаляется).
    pub fn remove_key_from_container(&mut self, keyfile: &str, cx: &mut Context<Self>) {
        self.settings.kem_keys.retain(|k| k != keyfile);
        let norm = normalize_archive_key(std::path::Path::new(keyfile));
        self.settings
            .kem_archive_keys
            .retain(|_, v| normalize_archive_key(std::path::Path::new(v)) != norm);
        // Раунд 58 (53), жалоба «ключ удалил — архив открывается»: у ключа
        // может быть несколько КОПИЙ в контейнере (тот же отпечаток);
        // привязки к копиям тоже снимаем — после «Убрать» архив этого
        // ключа не должен открываться
        if let Ok((_, pk)) = auraarc_core::kem::load_pair_file(std::path::Path::new(keyfile)) {
            let fp = auraarc_core::vault::fingerprint_of(pk.as_bytes());
            self.settings.kem_archive_keys.retain(|_, v| {
                match auraarc_core::kem::load_pair_file(std::path::Path::new(v)) {
                    Ok((_, pk2)) => auraarc_core::vault::fingerprint_of(pk2.as_bytes()) != fp,
                    Err(_) => true,
                }
            });
        }
        // Раунд 58 (53), жалоба «ключ удалил — архив открывается»: кэш ключа
        // в памяти мог быть загружен по ПРИВЯЗКЕ из удаляемого файла, а не
        // через активный (kem_keyfile): тогда архив продолжал открываться
        // до рестарта. Чистим кэш при любом совпадении источника.
        if self.settings.kem_keyfile.as_deref() == Some(keyfile)
            || self.kem_key_from.as_deref() == Some(keyfile)
        {
            self.kem_key = None;
            self.kem_key_from = None;
            if self.settings.kem_keyfile.as_deref() == Some(keyfile) {
                self.settings.kem_keyfile = None;
            }
        }
        // Раунд 58 (52), аудит K-3/K-10: выбор на «Создать» и кэш
        // отпечатков не должны переживать удаление ключа
        if self.create_kem_pick.as_deref() == Some(keyfile) {
            self.create_kem_pick = None;
        }
        self.kem_fingerprints.remove(keyfile);
        self.settings.save();
        // Раунд 58 (56), UX-4: удалить карточку и привязки из хранилища
        // Раунд 58 (59): карточка ищется по source_path — материал уже
        // внутри хранилища, .key-файл мог быть удалён с диска (раньше
        // удаление молча не срабатывало, архивы продолжали открываться)
        if let Some(vault) = self.keystore.clone() {
            let mut vault = vault;
            let fp_by_path = vault
                .data
                .entries
                .iter()
                .find(|e| e.source_path == keyfile)
                .map(|e| e.fingerprint.clone());
            let fp = match fp_by_path {
                Some(fp) => Some(fp),
                None => auraarc_core::kem::load_pair_file(std::path::Path::new(keyfile))
                    .ok()
                    .map(|(_, pk)| auraarc_core::vault::fingerprint_of(pk.as_bytes())),
            };
            if let Some(fp) = fp {
                vault.remove_entry(&fp);
                self.keystore = Some(vault);
                let _ = self.keystore_persist();
            }
        }
        cx.notify();
    }

    pub(crate) fn kem_secret(&mut self) -> Option<auraarc_core::kem::MlKemSecretKey> {
        // Раунд 58 (56), UX-4: активный ключ тоже за блокировкой
        if self.keystore_locked() {
            return None;
        }
        let path = self.settings.kem_keyfile.clone()?;
        if self.kem_key.is_some() && self.kem_key_from.as_deref() == Some(path.as_str()) {
            return self.kem_key.clone();
        }
        // Аудит 2026-12-13 (К-2): активный ключ — сначала vault.
        if let Some(sk) = self.vault_secret_for_keyfile(&path) {
            self.kem_key = Some(sk.clone());
            self.kem_key_from = Some(path);
            return Some(sk);
        }
        match auraarc_core::kem::load_pair_file(std::path::Path::new(&path)) {
            Ok((sk, _pk)) => {
                self.kem_key = Some(sk.clone());
                self.kem_key_from = Some(path);
                Some(sk)
            }
            Err(e) => {
                self.kem_key = None;
                self.kem_key_from = Some(path);
                eprintln!("[kem] не удалось загрузить ключ: {e}");
                None
            }
        }
    }

    /// Проверка: архив KEM и ключ доступен; иначе toast с подсказкой.
    /// Возвращает true, если операцию следует прервать (нет ключа).
    /// Раунд 58 (49): ключ — из привязки «архив → ключ» или активный;
    /// привязка сохраняется при успешном выборе ключа.
    /// Раунд 58 (62): KEM-гейт там, где в обработчике нет `&mut Window`
    /// (оверлей конфликтов ow_*, превью, drag-out): раньше kem_secret_for
    /// возвращал None и операция шла БЕЗ ключа и падала крипто-ошибкой.
    /// Теперь — перевод в Менеджер ключей + toast через активное окно.
    pub(crate) fn kem_gate_nowin(
        &mut self,
        path: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> Option<auraarc_core::kem::MlKemSecretKey> {
        match self.kem_secret_for(path) {
            Some(sk) => Some(sk),
            None => {
                self.set_page(Page::Keys, cx);
                let msg = if self.keystore_locked() {
                    "Зашифрован ML-KEM-ключом: хранилище заблокировано — введите мастер-пароль"
                } else {
                    "Зашифрован ML-KEM-ключом: выберите нужный ключ в Менеджере ключей"
                }
                .to_string();
                cx.spawn(async move |_, cx| {
                    cx.update(|app| {
                        if let Some(win) = app.active_window() {
                            let _ = win.update(app, |_, window, cx| {
                                window.push_notification(Notification::error(msg), cx);
                            });
                        }
                    });
                })
                .detach();
                None
            }
        }
    }
}

/// Результат проверки KEM-доступа к архиву. НЕ делает UI-действий
/// (set_page, toast_err, cx.spawn) — вызывающий код решает, что показывать.
/// Это избегает double-lease panic в GPUI (set_page/toast_err вызывали
/// cx.notify() пока self уже mutably borrowed в вызывающем коде).
#[derive(Debug, Clone)]
pub(crate) enum KemGateResult {
    /// Ключ найден, архив можно открыть.
    Ok(auraarc_core::kem::MlKemSecretKey),
    /// Хранилище заблокировано — нужно открыть страницу ключей и показать уведомление.
    Locked,
    /// Ключ не выбран — нужно показать уведомление (кол-во ключей для сообщения).
    NoKey(usize),
}

impl AuraApp {
    /// Проверить доступ к KEM-архиву. НЕ делает UI-действий — возвращает результат,
    /// вызывающий код решает что показывать.
    pub(crate) fn kem_gate(
        &mut self,
        path: &std::path::Path,
    ) -> KemGateResult {
        if !auraarc_core::archives::aura_is_kem(path) {
            return KemGateResult::Locked; // не должен вызываться для не-KEM
        }
        match self.kem_secret_for(path) {
            Some(sk) => {
                // привязка «архив → ключ» — для следующего раза
                self.remember_kem_key_for(path);
                KemGateResult::Ok(sk)
            }
            None => {
                if self.keystore_locked() {
                    KemGateResult::Locked
                } else {
                    let n = self.settings.kem_keys.len();
                    KemGateResult::NoKey(n)
                }
            }
        }
    }

    /// Запросить пароль для защищённого архива; credentials не кэшируются.
    pub fn ask_password(
        &mut self,
        mode: PwMode,
        path: PathBuf,
        dir: PathBuf,
        selected: Option<Vec<u32>>,
        cx: &mut Context<Self>,
    ) {
        // Пароль всегда вводится явно; сохранённые credentials больше не читаем.
        let prompt = PwPrompt {
            path,
            dir,
            selected,
            extra: Vec::new(),
            rename: None,
            mode,
        };
        self.last_pw = Some(prompt.clone());
        // Раунд 58 (56), UX-6: сохранённые пароли/ключ для архива
        self.pw_candidates = self.pw_candidates_for(&prompt.path);
        self.pw_list_open = false;
        self.pw = Some(prompt);
        self.pw_focus_pending = true;
        cx.notify();
    }

    /// Выполнить операцию с уже проверенным паролем.
    fn run_with_verified_password(
        &mut self,
        prompt: PwPrompt,
        pass: String,
        cx: &mut Context<Self>,
    ) {
        // Раунд 58 (56), UX-5: пароль проверен — запоминаем в хранилище
        if self.keystore_ready() {
            let p = prompt.path.clone();
            self.remember_archive_password(&p, &pass);
        }
        self.set_last_password(Some(pass.clone()));
        if self.busy_notify(cx) {
            return;
        }
        // Конфликты перезаписи для ЗАШИФРОВАННОГО архива (аудит 3/8): список
        // записей недоступен без пароля, поэтому конфликты не считались и
        // настройка «Подтверждать перезапись» молча не работала. Пароль уже
        // проверен — считаем конфликты В ФОНЕ и показываем конфликт-оверлей
        // (ow_replace/ow_skip берут пароль из last_password). «Отмена»/Test и
        // прочие режимы — сразу к операции.
        if prompt.mode == PwMode::Extract && self.settings.confirm_overwrite {
            let path = prompt.path.clone();
            let dir = prompt.dir.clone();
            let sel = prompt.selected.clone();
            let pass2 = pass.clone();
            // Если тот же архив уже открыт в «Обзоре» — конфликты по его
            // загруженному списку; иначе (извлечение без открытия) —
            // перечитывание с проверенным паролем, как раньше.
            let entries_cached = if self.arc_path.as_deref() == Some(prompt.path.as_path()) {
                self.entries.clone()
            } else {
                Vec::new()
            };
            let prompt2 = prompt.clone();
            cx.spawn(async move |this, cx| {
                let non_empty = std::fs::read_dir(&dir)
                    .map(|mut it| it.next().is_some())
                    .unwrap_or(false);
                let path_bg = path.clone();
                let dir_bg = dir.clone();
                let sel_bg = sel.clone();
                let pass_bg = pass2.clone();
                let conflicts_out = cx
                    .background_executor()
                    .spawn(async move {
                        if entries_cached.is_empty() {
                            overwrite_conflicts(
                                &path_bg,
                                &dir_bg,
                                sel_bg.as_ref(),
                                Some(pass_bg.as_str()),
                            )
                        } else {
                            count_overwrite_conflicts(&entries_cached, &dir_bg, sel_bg.as_ref())
                        }
                    })
                    .await;
                if let Some(entity) = this.upgrade() {
                    cx.update(|app| {
                        let Some(window) = app.active_window() else { return };
                        let _ = window.update(app, |_, _window, app| {
                            entity.update(app, |this, cx| {
                                if this.busy_notify(cx) {
                                    return;
                                }
                                let (conflicts, conflict_files, total) = conflicts_out;
                                if non_empty && conflicts > 0 {
                                    crate::startup::log(&format!(
                                        "extract_flow: конфликт файлов (шифр. архив): {conflicts}/{total}"
                                    ));
                                    this.ow = Some(OverwritePrompt {
                                        path,
                                        dir,
                                        selected: sel,
                                        conflicts,
                                        total,
                                        conflict_files,
                                    });
                                    cx.notify();
                                } else {
                                    this.start_pw_op(prompt2, pass2, cx);
                                }
                            });
                        });
                    });
                }
            })
            .detach();
            return;
        }
        self.start_pw_op(prompt, pass, cx);
    }

    /// Запуск фоновых операций с проверенным паролем (Extract/Test/Delete/Add).
    fn start_pw_op(&mut self, prompt: PwPrompt, pass: String, cx: &mut Context<Self>) {
        let flat = !self.settings.extract_full_paths;
        let (label, handle) = match prompt.mode {
            PwMode::Extract => (
                // терминология аудита: одна операция — «Извлечение»
                "Извлечение…",
                match prompt.selected {
                    None => {
                        ops::run_extract_pw(prompt.path.clone(), prompt.dir.clone(), pass.clone())
                    }
                    Some(idx) => ops::run_extract_selected_ex(
                        prompt.path.clone(),
                        prompt.dir.clone(),
                        idx,
                        Some(pass.clone()),
                        flat,
                        false,
                    ),
                },
            ),
            PwMode::Test => (
                "Проверка целостности…",
                ops::run_test_pw(prompt.path.clone(), pass.clone()),
            ),
            PwMode::Delete => (
                "Удаление из архива…",
                rewrite::run_delete(
                    prompt.path.clone(),
                    prompt.selected.unwrap_or_default(),
                    Some(pass.clone()),
                ),
            ),
            PwMode::Add => (
                "Добавление в архив…",
                rewrite::run_add(
                    prompt.path.clone(),
                    prompt.extra.clone(),
                    Some(pass.clone()),
                ),
            ),
            PwMode::Gc => (
                "Сжатие архива (GC)…",
                ops::run_gc_pw(prompt.path.clone(), pass.clone()),
            ),
            PwMode::Rename => {
                let (old_name, new_name) = prompt.rename.clone().unwrap_or_default();
                (
                    "Переименование записи…",
                    rewrite::run_rename_secret(
                        prompt.path.clone(),
                        old_name,
                        new_name,
                        Some(auraarc_core::aura::AuraSecret::Password(pass.clone())),
                    ),
                )
            }
            PwMode::Browse => return, // обрабатывается отдельно
        };
        let (title, header, subtitle) = match prompt.mode {
            PwMode::Extract => (
                "AuraArc — Извлечение",
                "Извлечение архива",
                format!("{} → {}", prompt.path.display(), prompt.dir.display()),
            ),
            PwMode::Test => (
                "AuraArc — Проверка",
                "Проверка целостности",
                prompt.path.to_string_lossy().to_string(),
            ),
            PwMode::Delete => (
                "AuraArc — Удаление",
                "Изменение архива",
                prompt.path.to_string_lossy().to_string(),
            ),
            PwMode::Add => (
                "AuraArc — Добавление",
                "Изменение архива",
                prompt.path.to_string_lossy().to_string(),
            ),
            PwMode::Gc => (
                "AuraArc — Сжатие",
                "Сжатие архива (удалённое — физически)",
                prompt.path.to_string_lossy().to_string(),
            ),
            PwMode::Rename => (
                "AuraArc — Переименование",
                "Изменение архива",
                prompt.path.to_string_lossy().to_string(),
            ),
            PwMode::Browse => return,
        };
        let gw = crate::cliwin::gui_open(
            title,
            header,
            &subtitle,
            handle.cleanup.clone(),
            handle.cancel.clone(),
            handle.pause.clone(),
            self.settings.dark_theme,
            cx,
        );
        match prompt.mode {
            PwMode::Extract => self.begin_op_result_w(label, handle, gw, prompt.dir.clone(), cx),
            PwMode::Test => self.begin_op_w(label, handle, gw, cx),
            PwMode::Delete | PwMode::Add | PwMode::Gc | PwMode::Rename => {
                let result_dir = prompt
                    .path
                    .parent()
                    .unwrap_or(std::path::Path::new("."))
                    .to_path_buf();
                self.begin_op_edited_result_w(label, handle, gw, result_dir, cx);
            }
            PwMode::Browse => {}
        }
    }

    /// Показать оверлей пароля снова (после неверного пароля).
    /// Без Context (вызывается из асинхронных контекстов) — notify
    /// выполняет вызывающий код.
    pub fn reask_password(&mut self) {
        if let Some(p) = self.last_pw.clone() {
            // Раунд 58 (56), UX-6: кандидаты пересчитываются заново
            self.pw_candidates = self.pw_candidates_for(&p.path);
            self.pw_list_open = false;
            self.pw = Some(p);
            self.pw_focus_pending = true;
        }
    }

    /// Кнопка оверлея пароля (подпись зависит от режима). На время
    /// фонового чтения индекса повторные нажатия игнорируются (pw_busy).
    pub fn password_submit(&mut self, cx: &mut Context<Self>) {
        if self.pw_busy {
            return;
        }
        let Some(pw) = self.pw.take() else { return };
        let pass = self.pw_entry.read(cx).value().to_string();
        if pass.is_empty() {
            self.reask_password();
            cx.notify();
            return;
        }
        // проверяем пароль чтением списка записей — В ФОНЕ: для большого
        // индекса это секунды, а вызов был прямо в обработчике клика.
        // busy-гейт: оверлей снят, но проверка продолжается — второй клик
        // «Открыть» не должен запустить вторую проверку/операцию
        self.pw_busy = true;
        let check_path = pw.path.clone();
        let pass2 = pass.clone();
        let pw_prompt = pw.clone();
        cx.spawn(async move |this, cx| {
            let check_path_bg = check_path.clone();
            let pass_bg = pass2.clone();
            // Аудит 2026-12-13 (Н-3): успешный листинг zip пароля НЕ
            // доказывает (каталог открыт) — проба расшифровкой первой
            // записи; неверный пароль раньше запоминался как верный.
            let res = cx
                .background_executor()
                .spawn(async move {
                    let list_res = auraarc_core::archives::list_entries_flagged(
                        &check_path_bg,
                        Some(&pass_bg),
                    );
                    match list_res {
                        Ok((entries, recovered)) => {
                            match auraarc_core::archives::verify_password_probe(
                                &check_path_bg,
                                &pass_bg,
                            ) {
                                Ok(()) => Ok((entries, recovered)),
                                Err(e) => Err(e),
                            }
                        }
                        Err(e) => Err(e),
                    }
                })
                .await;
            let Some(entity) = this.upgrade() else { return };
            cx.update(|app| {
                let Some(window) = app.active_window() else {
                    return;
                };
                let _ = window.update(app, |_, window, app| {
                    entity.update(app, |this, cx| {
                        this.pw_busy = false;
                        match res {
                            Err(_) => {
                                // неверный пароль — оверлей снова, поле очищаем
                                this.reask_password();
                                this.pw_entry.update(cx, |s, cx| {
                                    s.set_value("", window, cx);
                                });
                                this.toast_err(tr("toast_nevernyy_parol_arg"), window, cx);
                            }
                            Ok((entries, recovered)) => {
                                // Аудит 2026-12-13 (Н-1): поле ввода не
                                // должно хранить пароль после успеха.
                                this.pw_entry.update(cx, |s, cx| {
                                    s.set_value("", window, cx);
                                });
                                // Аудит 2026-12-13 (В-3): восстановление по
                                // резервному трейлеру — не молчаливый успех.
                                if recovered {
                                    this.toast_err(
                                        "Архив восстановлен по резервной копии индекса: \
                                         хвост файла отсутствует или повреждён \
                                         (возможна обрезка). Проверьте состав архива.",
                                        window,
                                        cx,
                                    );
                                }
                                if pw_prompt.mode == PwMode::Browse {
                                    let path = check_path.clone();
                                    this.apply_browse_password(
                                        entries,
                                        path,
                                        pass2.clone(),
                                        window,
                                        cx,
                                    );
                                } else {
                                    this.run_with_verified_password(
                                        pw_prompt.clone(),
                                        pass2.clone(),
                                        cx,
                                    );
                                }
                            }
                        }
                    });
                });
            });
        })
        .detach();
    }

    /// Кнопка «Отмена» в оверлее пароля.
    pub fn password_cancel(&mut self, cx: &mut Context<Self>) {
        // «Извлечь» из «Недавних» не должно выполниться при следующем
        // ручном открытии того же архива.
        if matches!(self.pw.as_ref().map(|p| p.mode), Some(PwMode::Browse)) {
            self.pending_extract = None;
        }
        self.pw = None;
        // Аудит 2026-12-13 (Н-1): введённый пароль не остаётся в поле
        // после отмены (очистка отложенно — нужен Window).
        cx.spawn(async move |_, cx| {
            let _ = cx.update(|app| {
                if let Some(win) = app.active_window() {
                    let _ = win.update(app, |_, window, app| {
                        if let Some(entity) = app.try_global::<crate::state::AppRef>() {
                            if let Some(entity) = entity.0.upgrade() {
                                let _ = entity.update(app, |this, cx| {
                                    this.pw_entry
                                        .update(cx, |s, cx| s.set_value("", window, cx));
                                });
                            }
                        }
                    });
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Диалог сохранения архива (кнопка «Обзор…» на странице «Создать»).
    pub fn browse_out_flow(&self, window: &Window, cx: &Context<Self>) {
        let fmt_ext = self.fmt.ext().to_string();
        let default_name = self
            .sources
            .first()
            .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_string()))
            .unwrap_or_else(|| "AuraArc".to_string());
        let rx = dialog::save_dialog(tr("dlg_save_archive_as"), &default_name, &fmt_ext);
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(path)) => {
                    with_app(cx, |app_entity, window, app| {
                        app_entity.update(app, |this, cx| {
                            let text = path.to_string_lossy().to_string();
                            this.out.update(cx, |s, cx| s.set_value(text, window, cx));
                            cx.notify();
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Раунд 57: диалог выбора .ico (кнопка «Обзор…» у поля «Иконка (.ico)»).
    pub fn browse_sfx_ico_flow(&self, window: &Window, cx: &Context<Self>) {
        let rx = dialog::open_file_dialog_filtered(
            "Иконка установщика",
            &[("Иконки", "*.ico"), ("Все файлы", "*.*")],
        );
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(path)) => {
                    with_app(cx, |app_entity, window, app| {
                        app_entity.update(app, |this, cx| {
                            let text = path.to_string_lossy().to_string();
                            this.sfx_ico
                                .update(cx, |s, cx| s.set_value(text, window, cx));
                            cx.notify();
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Выбор PKCS#11 библиотеки (кнопка «Обзор…» в панели подписчика SFX).
    pub fn browse_sfx_pkcs11_lib(&self, window: &Window, cx: &Context<Self>) {
        let rx = dialog::open_file_dialog_filtered(
            "Библиотека PKCS#11",
            &[("Библиотеки", "*.dll"), ("Все файлы", "*.*")],
        );
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(path)) => {
                    with_app(cx, |app_entity, window, app| {
                        app_entity.update(app, |this, cx| {
                            let text = path.to_string_lossy().to_string();
                            this.sfx_signer_pkcs11_lib
                                .update(cx, |s, cx| s.set_value(text, window, cx));
                            cx.notify();
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Генерация программного подписчика SFX (заглушка).
    pub fn generate_sfx_signer(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.toast_err(
            "Генерация ключа подписчика будет доступна в следующем релизе",
            _window,
            _cx,
        );
    }

    /// Импорт программного подписчика SFX (заглушка).
    pub fn import_sfx_signer(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.toast_err(
            "Импорт ключа подписчика будет доступен в следующем релизе",
            _window,
            _cx,
        );
    }

    /// Диалог сохранения установщика (кнопка «Обзор…» на странице SFX).
    pub fn browse_sfx_out_flow(&self, window: &Window, cx: &Context<Self>) {
        let rx = dialog::save_dialog("Собрать установщик как", "Installer", "exe");
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(path)) => {
                    with_app(cx, |app_entity, window, app| {
                        app_entity.update(app, |this, cx| {
                            let text = path.to_string_lossy().to_string();
                            this.sfx_out
                                .update(cx, |s, cx| s.set_value(text, window, cx));
                            cx.notify();
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Раунд 59 (10.4a): выбор готового .aura как источника payload SFX.
    /// Подпись (число томов и суммарный размер) считается один раз здесь —
    /// не на каждый кадр рендера.
    pub fn browse_sfx_aura_flow(&self, window: &Window, cx: &Context<Self>) {
        let rx = dialog::open_file_dialog_filtered(
            "Готовый архив .aura для установщика",
            &[("Архивы AuraArc", "*.aura"), ("Все файлы", "*.*")],
        );
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(path)) => {
                    with_app(cx, |app_entity, _window, app| {
                        app_entity.update(app, |this, cx| {
                            this.sfx_aura_info = sfx_aura_info_for(&path);
                            this.sfx_aura_path = Some(path);
                            // Раунд 59 (10.4a, дополнение): сразу показать
                            // содержимое — выбор файла для ярлыка/запуска.
                            this.refresh_sfx_aura_entries(cx);
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Раунд 59 (10.4a, дополнение): перечитать содержимое выбранного
    /// готового .aura (пароль — из поля пароля конструктора). Ошибка
    /// (например, нужен пароль) сохраняется для показа на странице SFX.
    pub fn refresh_sfx_aura_entries(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.sfx_aura_path.clone() else {
            self.sfx_aura_entries.clear();
            self.sfx_aura_entries_error.clear();
            cx.notify();
            return;
        };
        match sfx_aura_listing(&path, self.sfx_pw_pw(cx).as_deref()) {
            Ok(entries) => {
                self.sfx_aura_entries = entries;
                self.sfx_aura_entries_error.clear();
            }
            Err(e) => {
                self.sfx_aura_entries.clear();
                self.sfx_aura_entries_error = e;
            }
        }
        cx.notify();
    }

    /// Раунд 59 (10.4a, дополнение): переключить источник payload
    /// («files» | «aura») с сохранением свойств текущего файла; выбор
    /// файла относится к прежнему списку и сбрасывается, для готового
    /// .aura содержимое перечитывается.
    pub fn set_sfx_source_mode(&mut self, mode: &str, cx: &mut Context<Self>) {
        if self.sfx_source_mode == mode {
            return;
        }
        self.save_current_sfx_file_properties(cx);
        self.sfx_source_mode = mode.to_string();
        self.sfx_selected_file = None;
        self.sfx_file_run_after_install = false;
        self.sfx_file_desktop_shortcut = false;
        self.sfx_file_startmenu_shortcut = false;
        if mode == "aura" {
            self.refresh_sfx_aura_entries(cx);
        }
        cx.notify();
    }

    /// Выбор фоновой картинки установщика (страница SFX).
    pub fn browse_sfx_image_flow(&self, window: &Window, cx: &Context<Self>) {
        let rx = dialog::open_file_dialog_filtered(
            "Фоновая картинка установщика",
            &[
                ("Изображения", "*.png;*.jpg;*.jpeg;*.bmp"),
                ("Все файлы", "*.*"),
            ],
        );
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(path)) => {
                    with_app(cx, |app_entity, window, app| {
                        app_entity.update(app, |this, cx| {
                            let text = path.to_string_lossy().to_string();
                            this.sfx_image
                                .update(cx, |s, cx| s.set_value(text, window, cx));
                            cx.notify();
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Выбор README-файла установщика.
    pub fn browse_sfx_readme_flow(&self, window: &Window, cx: &Context<Self>) {
        let rx = dialog::open_file_dialog_filtered(
            "README установщика",
            &[("Текстовые файлы", "*.txt;*.md"), ("Все файлы", "*.*")],
        );
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(path)) => {
                    with_app(cx, |app_entity, window, app| {
                        app_entity.update(app, |this, cx| {
                            let text = path.to_string_lossy().to_string();
                            this.sfx_readme
                                .update(cx, |s, cx| s.set_value(text, window, cx));
                            cx.notify();
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Выбор файла лицензии установщика.
    pub fn browse_sfx_license_flow(&self, window: &Window, cx: &Context<Self>) {
        let rx = dialog::open_file_dialog_filtered(
            "Лицензия установщика",
            &[("Текстовые файлы", "*.txt"), ("Все файлы", "*.*")],
        );
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(path)) => {
                    with_app(cx, |app_entity, window, app| {
                        app_entity.update(app, |this, cx| {
                            let text = path.to_string_lossy().to_string();
                            this.sfx_license
                                .update(cx, |s, cx| s.set_value(text, window, cx));
                            cx.notify();
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Создать архив (страница «Создать»).
    pub fn start_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sources.is_empty() {
            self.toast_err(tr("toast_dobavte_fayly_ili_papki"), window, cx);
            return;
        }
        let raw = self.out.read(cx).value().to_string();
        let ext = self.fmt.ext();
        // пустой путь — имя по умолчанию: каталог + имя первого источника
        let raw = if raw.trim().is_empty() {
            let first = &self.sources[0];
            let dir = first.parent().map(|p| p.to_path_buf()).unwrap_or_default();
            let stem = first
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "архив".to_string());
            let def = dir.join(format!("{stem}.{ext}"));
            let def_text = def.to_string_lossy().to_string();
            self.out
                .update(cx, |s, cx| s.set_value(def_text.clone(), window, cx));
            cx.notify();
            def_text
        } else {
            raw
        };
        let out = normalize_output_path(&raw, ext);
        if out.as_os_str().is_empty() {
            self.toast_err(tr("toast_ukazhite_imya_i_put_arkhiva"), window, cx);
            return;
        }
        if let Some(parent) = out.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // пароль: 7z, zip и .aura (этап 3: собственный формат шифрует
        // XChaCha20-Poly1305 + Argon2id); остальные форматы не шифруют.
        // Раунд 58 (49): аудит M9 — при ML-KEM пароль не читаем вовсе
        let pass_raw = if self.encrypt_ml_kem {
            String::new()
        } else {
            self.pw_field.read(cx).value().to_string()
        };
        // Аудит 2026-12-13 (Н-5): пароль из одних пробелов раньше молча
        // превращался в НЕзашифрованный архив. Различаем «пусто» и
        // «только пробелы»: последнее — отказ с объяснением.
        if !pass_raw.is_empty() && pass_raw.trim().is_empty() {
            self.toast_err(
                "Пароль состоит только из пробелов — введите пароль по-настоящему \
                 или очистите поле, чтобы создать архив без пароля",
                window,
                cx,
            );
            return;
        }
        let password = if pass_raw.trim().is_empty() {
            None
        } else if matches!(
            self.fmt,
            auraarc_core::archives::Format::SevenZip
                | auraarc_core::archives::Format::Zip
                | auraarc_core::archives::Format::Aura
        ) {
            Some(pass_raw)
        } else {
            // Fail-closed: раньше архив создавался ОТКРЫТЫМ с тостом,
            // который легко пропустить, — теперь отказ.
            self.toast_err(
                format!(
                    "Формат {} не поддерживает пароль — создание отменено \
                     (архив без шифрования не создаётся)",
                    self.fmt.ext()
                ),
                window,
                cx,
            );
            return;
        };
        // Раунд 58 (47): ML-KEM-архив по ключу из настроек (чекбокс
        // «Шифрование ML-KEM» на странице «Создать»); без ключа — обычный
        // пароль из поля. Раунд 58 (50): ключ выбирается в контейнере
        // прямо на странице «Создать» (create_kem_pick).
        // Раунд 58 (52), аудит K-3: выбор по ПУТИ файла ключа (индекс
        // сбивался при активации/удалении ключей), аудит K-4: привязка
        // «архив → ключ» пишется сразу при создании.
        let kem_binding_keyfile = if self.fmt == Format::Aura && self.encrypt_ml_kem {
            // Раунд 58 (57), аудит K-8: выбран ЧУЖОЙ .pub — шифруем под
            // получателя (создатель открыть не сможет)
            if let Some(fp) = self.create_kem_pub_fp.clone() {
                let pk = self.keystore.as_ref().and_then(|v| {
                    v.data
                        .entries
                        .iter()
                        .find(|e| e.fingerprint == fp)
                        .map(|e| {
                            let mut bytes = [0u8; 1184];
                            // Аудит 2026-12-13 (В-6): длина обязана быть
                            // ровно 1184 (раньше молча брались первые байты).
                            if e.public_key.len() != 1184 {
                                None
                            } else {
                                bytes.copy_from_slice(&e.public_key[..1184]);
                                Some(auraarc_core::kem::MlKemPublicKey::from_bytes(bytes))
                            }
                        })
                        .unwrap_or(None)
                });
                match pk {
                    Some(pk) => Some((AuraAuth::MlKemPk(pk), None::<String>)),
                    None => {
                        self.toast_err(tr("toast_chuzhoy_klyuch_nedostupen_v_khranilishche"), window, cx);
                        return;
                    }
                }
            } else {
                let picked = self
                    .create_kem_pick
                    .clone()
                    .filter(|kf| self.settings.kem_keys.contains(kf))
                    .or_else(|| self.settings.kem_keys.first().cloned());
                let sk = picked
                    .clone()
                    .and_then(|kf| self.load_secret_for_keyfile(&kf))
                    .or_else(|| self.kem_secret());
                match sk {
                    Some(sk) => {
                        self.kem_key = Some(sk.clone());
                        self.kem_key_from = picked.clone();
                        Some((AuraAuth::MlKem(sk), picked))
                    }
                    None => {
                        self.toast_err(
                            "Шифрование ML-KEM: сначала выберите ключ в Менеджере ключей",
                            window,
                            cx,
                        );
                        return;
                    }
                }
            } // else (не чужой .pub)
        } else {
            None
        };
        let auth = kem_binding_keyfile.as_ref().map(|(auth, _)| auth.clone());
        // Аудит K-4: привязка «архив → ключ» пишется сразу при создании
        // (по пути; uid-привязка заменит её при первом успешном открытии)
        if let Some((_, Some(keyfile))) = &kem_binding_keyfile {
            let norm = normalize_archive_key(&out);
            if self.settings.kem_archive_keys.get(&norm) != Some(keyfile) {
                self.settings.kem_archive_keys.insert(norm, keyfile.clone());
                self.settings.save();
            }
        }
        let opts = CompressOptions {
            format: self.fmt,
            level: self.level_value,
            password,
            auth,
            dedup: self.dedup,
            method: self.compress_method,
            // раунд 54: многотомность (.aura) из страницы «Создать»
            volume_size: if self.fmt == Format::Aura && self.volume_mib > 0 {
                Some(self.volume_mib * 1024 * 1024)
            } else {
                None
            },
        };
        let text = out.to_string_lossy().to_string();
        self.out.update(cx, |s, cx| s.set_value(text, window, cx));
        let existing_volumes =
            opts.format == Format::Aura && !ops::existing_volume_paths(&out).is_empty();
        if out.exists() || existing_volumes {
            // раунд 8: раньше существующий архив перезаписывался молча
            let out2 = out.clone();
            let sources2 = self.sources.clone();
            let opts2 = opts.clone();
            window.open_alert_dialog(cx, move |alert, _window, _cx| {
                let out = out2.clone();
                let sources = sources2.clone();
                let opts = opts2.clone();
                alert
                    .title("Файл уже существует")
                    .description(format!("Перезаписать:\n{}", out.display()))
                    .ok_text("Перезаписать")
                    .cancel_text("Отмена")
                    .on_ok(move |_, _, app| {
                        if let Some(weak) = app.try_global::<AppRef>().map(|r| r.0.clone()) {
                            let _ = weak.update(app, |this, cx| {
                                let handle =
                                    ops::run_compress(sources.clone(), out.clone(), opts.clone());
                                let subtitle = compress_subtitle(&sources, &out);
                                let gw = crate::cliwin::gui_open(
                                    "AuraArc — Сжатие",
                                    "Сжатие архива",
                                    &subtitle,
                                    handle.cleanup.clone(),
                                    handle.cancel.clone(),
                                    handle.pause.clone(),
                                    this.settings.dark_theme,
                                    cx,
                                );
                                let result_dir = out
                                    .parent()
                                    .unwrap_or(std::path::Path::new("."))
                                    .to_path_buf();
                                this.begin_op_result_background_w(
                                    "Сжатие…",
                                    handle,
                                    gw,
                                    result_dir,
                                    cx,
                                );
                            });
                        }
                        true
                    })
            });
            return;
        }
        let handle = ops::run_compress(self.sources.clone(), out.clone(), opts);
        let subtitle = compress_subtitle(&self.sources, &out);
        let gw = crate::cliwin::gui_open(
            "AuraArc — Сжатие",
            "Сжатие архива",
            &subtitle,
            handle.cleanup.clone(),
            handle.cancel.clone(),
            handle.pause.clone(),
            self.settings.dark_theme,
            cx,
        );
        let result_dir = out
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .to_path_buf();
        self.begin_op_result_background_w("Сжатие…", handle, gw, result_dir, cx);
    }

    /// Собрать SFX-установщик (страница «SFX»).
    /// Раунд 58 (51): открыть готовый SFX-установщик на правку — конфиг
    /// читается без перепаковки payload, параметры попадают на страницу.
    pub fn edit_sfx_flow(&mut self, window: &Window, cx: &Context<Self>) {
        let rx = dialog::open_file_dialog_filtered(
            "Открыть установщик AuraArc",
            &[("Установщики (*.exe)", "*.exe"), ("Все файлы", "*.*")],
        );
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(path)) => {
                    let loaded = auraarc_core::sfx::read_installer_sfx_config(&path);
                    // Раунд 58 (53): список записей payload — в фоне.
                    // Раунд 58 (64): payload зашифрованного установщика
                    // запечатан — список появится после ввода пароля
                    // (Enter в поле пароля перечитывает список)
                    let path2 = path.clone();
                    let files = std::thread::spawn(move || {
                        auraarc_core::sfx::installer_payload_entries(&path2, None)
                    });
                    let files = files.join().unwrap_or_else(|_| Err("поток".into()));
                    with_app(cx, |app_entity, window, app| {
                        app_entity.update(app, |this, cx| match loaded {
                            Ok(cfg) => {
                                this.sfx_edit_path = Some(path.clone());
                                this.sfx_edit_cfg = Some(cfg.clone());
                                this.sfx_title.update(cx, |s, cx| {
                                    s.set_value(cfg.title.clone(), window, cx)
                                });
                                if !cfg.begin_prompt.is_empty() {
                                    this.sfx_begin.update(cx, |s, cx| {
                                        s.set_value(cfg.begin_prompt.clone(), window, cx)
                                    });
                                }
                                this.sfx_path.update(cx, |s, cx| {
                                    s.set_value(cfg.install_path.clone(), window, cx)
                                });
                                this.silent = cfg.silent;
                                this.elevation = cfg.elevation;
                                this.auto_start = cfg.auto_start;
                                this.run_wait = cfg.run_wait;
                                this.sfx_module = cfg.module.clone();
                                // Раунд 58 (53): список payload + сброс отложенных правок
                                match &files {
                                    Err(e) if e.contains("запечатан") || e.contains("пароль") => {
                                        this.sfx_payload_locked = true;
                                        this.sfx_payload_files = Vec::new();
                                    }
                                    _ => {
                                        this.sfx_payload_locked = false;
                                        this.sfx_payload_files =
                                            files.clone().unwrap_or_default();
                                    }
                                }
                                this.sfx_replace.clear();
                                this.sfx_add.clear();
                                this.sfx_remove.clear();
                                this.toast_ok(
                                    "Конфиг загружен — можно править параметры и содержимое (Заменить/Добавить/Удалить)",
                                    window,
                                    cx,
                                );
                            }
                            Err(e) => {
                                this.toast_err(
                                    format!("Не удалось прочитать установщик: {e}"),
                                    window,
                                    cx,
                                );
                            }
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Раунд 58 (51): выйти из режима правки (вернуться к обычной сборке).
    pub fn cancel_sfx_edit(&mut self, cx: &mut Context<Self>) {
        self.sfx_edit_path = None;
        self.sfx_edit_cfg = None;
        self.sfx_payload_files.clear();
        self.sfx_replace.clear();
        self.sfx_add.clear();
        self.sfx_remove.clear();
        cx.notify();
    }

    /// Раунд 58 (53): выбрать файл-замену для записи payload.
    pub fn sfx_pick_replace(&mut self, name: String, window: &Window, cx: &Context<Self>) {
        let rx = dialog::open_file_dialog_filtered(
            &format!("Заменить «{name}» — выберите новый файл"),
            &[("Все файлы", "*.*")],
        );
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(src)) => {
                    with_app(cx, |app_entity, _window, app| {
                        app_entity.update(app, |this, cx| {
                            this.sfx_replace.retain(|(n, _)| n != &name);
                            this.sfx_replace.push((name.clone(), src));
                            cx.notify();
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Раунд 58 (53): добавить файлы в payload.
    pub fn sfx_pick_add(&mut self, window: &Window, cx: &Context<Self>) {
        let rx = dialog::open_files_dialog(tr("dlg_add_files_to_installer"));
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(paths)) if !paths.is_empty() => {
                    with_app(cx, |app_entity, _window, app| {
                        app_entity.update(app, |this, cx| {
                            for p in paths {
                                if !this.sfx_add.contains(&p) {
                                    this.sfx_add.push(p);
                                }
                            }
                            cx.notify();
                        });
                    });
                }
                Ok(_) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Раунд 58 (53): пометить запись payload на удаление (переключаемо).
    pub fn sfx_toggle_remove(&mut self, name: String, cx: &mut Context<Self>) {
        if self.sfx_remove.contains(&name) {
            self.sfx_remove.retain(|n| n != &name);
        } else {
            self.sfx_replace.retain(|(n, _)| n != &name);
            self.sfx_remove.push(name);
        }
        cx.notify();
    }

    /// Раунд 58 (53): снять отложенную правку записи payload.
    pub fn sfx_clear_edit_for(&mut self, name: &str, cx: &mut Context<Self>) {
        self.sfx_replace.retain(|(n, _)| n != name);
        self.sfx_add.retain(|p| {
            std::path::Path::new(p)
                .file_name()
                .map(|n| n.to_string_lossy() != name)
                .unwrap_or(true)
        });
        self.sfx_remove.retain(|n| n != name);
        cx.notify();
    }

    /// Раунд 58 (51): обновить конфиг готового установщика — базой служит
    /// загруженный исходный конфиг, поверх применяются поля страницы.
    pub fn start_update_sfx(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.sfx_edit_path.clone() else {
            return;
        };
        let Some(mut cfg) = self.sfx_edit_cfg.clone() else {
            return;
        };
        let title = self.sfx_title.read(cx).value().to_string();
        cfg.title = title.clone();
        cfg.extract_title = title;
        cfg.begin_prompt = if self.silent {
            String::new()
        } else {
            self.sfx_begin.read(cx).value().to_string()
        };
        cfg.install_path = self.sfx_path.read(cx).value().to_string();
        cfg.silent = self.silent;
        cfg.elevation = self.elevation;
        cfg.uninstall = self.uninstall;
        cfg.uninstall = self.uninstall;
        cfg.auto_start = self.auto_start;
        cfg.run_wait = self.run_wait;
        cfg.module = self.sfx_module.clone();
        cfg.light = self.sfx_light_for_module();
        cfg.progress = !self.silent;
        // Раунд 58 (53): если есть правки содержимого — payload тоже
        let pending_payload =
            !self.sfx_replace.is_empty() || !self.sfx_add.is_empty() || !self.sfx_remove.is_empty();
        let handle = if pending_payload {
            let edit = auraarc_core::sfx::PayloadEdit {
                remove: self.sfx_remove.clone(),
                replace: self.sfx_replace.clone(),
                add: self.sfx_add.clone(),
            };
            let level = self.sfx_level_value;
            let password = self.sfx_pw_pw(cx);
            ops::run_edit_sfx_payload(path, cfg, level, password, edit)
        } else {
            ops::run_update_sfx(path, cfg)
        };
        let subtitle = self
            .sfx_edit_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let result_dir = self
            .sfx_edit_path
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        let gw = crate::cliwin::gui_open(
            "AuraArc — Обновление SFX",
            "Обновление конфига установщика",
            &subtitle,
            handle.cleanup.clone(),
            handle.cancel.clone(),
            handle.pause.clone(),
            self.settings.dark_theme,
            cx,
        );
        self.begin_op_result_w("Правка SFX", handle, gw, result_dir, cx);
        // правка завершена — выходим из режима (следующая сборка — обычная)
        self.sfx_edit_path = None;
        self.sfx_edit_cfg = None;
    }

    pub fn start_build_sfx(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Раунд 59 (10.4a): источник — файлы/папки или готовый .aura.
        let aura_mode = self.sfx_source_mode == "aura";
        if aura_mode {
            if self.sfx_aura_path.is_none() {
                self.toast_err(
                    "Выберите готовый .aura кнопкой «Выбрать .aura…»",
                    window,
                    cx,
                );
                return;
            }
        } else if self.sources.is_empty() {
            self.toast_err(tr("toast_dobavte_soderzhimoe_ustanovshchika"), window, cx);
            return;
        }
        self.save_current_sfx_file_properties(cx);
        // Lite и Full используют разные исполняемые модули. Не подменяем
        // отсутствующий Lite-stub полным: это делает режимы неразличимыми.
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|dir| dir.to_path_buf()));
        let Some(exe_dir) = exe_dir else {
            self.toast_err(tr("toast_ne_udalos_opredelit_katalog_programmy"), window, cx);
            return;
        };
        let stub_name = if self.plain_sfx {
            "auraarc-sfx-lite.exe"
        } else {
            "auraarc-sfx.exe"
        };
        let stub = exe_dir.join(stub_name);
        if !stub.is_file() {
            self.toast_err(
                format!("{stub_name} должен лежать рядом с AuraArc.exe"),
                window,
                cx,
            );
            return;
        }
        let raw = self.sfx_out.read(cx).value().to_string();
        let out = normalize_output_path(&raw, "exe");
        if out.as_os_str().is_empty() {
            self.toast_err(tr("toast_ukazhite_imya_ustanovshchika"), window, cx);
            return;
        }
        if let Some(parent) = out.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let title = self.sfx_title.read(cx).value().to_string();
        let begin = self.sfx_begin.read(cx).value().to_string();
        let install_path = self.sfx_path.read(cx).value().to_string();
        let fin = self.sfx_fin.read(cx).value().to_string();
        // оформление установщика: фоновая картинка, README, лицензия
        let decor = self.sfx_decor(cx);
        // раунд 57 (10.2): иконка установщика (.ico) — base64 уходит в
        // конфиг (окна и ярлыки), байты — в exe через UpdateResourceW.
        use base64::Engine as _;
        // Негодный .ico — не блокирует сборку (предупреждение в журнале).
        let ico_path = self.sfx_ico.read(cx).value().to_string();
        let (ico_b64, ico_bytes) = if ico_path.trim().is_empty() {
            (String::new(), Vec::new())
        } else {
            match std::fs::read(std::path::Path::new(ico_path.trim())) {
                Ok(bytes) => {
                    if auraarc_core::sfx::parse_ico(&bytes).is_none() {
                        let msg = format!("SFX-иконка {ico_path}: не является корректным .ico — установщик будет собран без своей иконки");
                        crate::startup::log(&msg);
                        self.toast_err(
                            "Файл иконки не является корректным .ico — сборка пойдёт без иконки",
                            window,
                            cx,
                        );
                        (String::new(), Vec::new())
                    } else {
                        (
                            base64::engine::general_purpose::STANDARD.encode(&bytes),
                            bytes,
                        )
                    }
                }
                Err(e) => {
                    crate::startup::log(&format!("SFX-иконка {ico_path}: {e}"));
                    self.toast_err(
                        format!("Иконка не прочитана: {e} — сборка пойдёт без иконки"),
                        window,
                        cx,
                    );
                    (String::new(), Vec::new())
                }
            }
        };
        // Свойства хранятся для каждого файла отдельно. RunProgram и ярлыки
        // используют относительный путь из payload, включая корень папки.
        let mut file_run_programs = Vec::new();
        let mut file_shortcuts = Vec::new();
        if !self.plain_sfx {
            if aura_mode {
                // Раунд 59 (10.4a, дополнение): свойства файлов готового
                // .aura ключуются путями записей внутри архива; список
                // перечитывается с паролем из поля конструктора. Если
                // ярлыки/запуск заданы, а содержимое не читается — сборка
                // честно прерывается, а не теряет настройки молча.
                let aura_path = self.sfx_aura_path.clone().unwrap_or_default();
                let mut properties: Vec<(PathBuf, SfxFileProperties)> = self
                    .sfx_file_properties
                    .iter()
                    .map(|(p, v)| (p.clone(), v.clone()))
                    .collect();
                properties.sort_by(|a, b| a.0.cmp(&b.0));
                let any_active = properties.iter().any(|(_, p)| {
                    p.run_after_install || p.desktop_shortcut || p.startmenu_shortcut
                });
                match sfx_aura_listing(&aura_path, self.sfx_pw_pw(cx).as_deref()) {
                    Ok(entries) => {
                        let valid: HashSet<String> = entries
                            .iter()
                            .filter(|e| !e.is_dir)
                            .map(|e| e.rel_path.clone())
                            .collect();
                        self.sfx_aura_entries = entries;
                        self.sfx_aura_entries_error.clear();
                        for (path, props) in &properties {
                            let relative = path.to_string_lossy().replace('\\', "/");
                            if !valid.contains(&relative) {
                                continue;
                            }
                            let relative = relative.replace('/', "\\");
                            sfx_apply_file_properties(
                                props,
                                &relative,
                                &ico_b64,
                                &mut file_run_programs,
                                &mut file_shortcuts,
                            );
                        }
                    }
                    Err(e) => {
                        if any_active {
                            self.toast_err(
                                format!(
                                    "Не удалось прочитать содержимое готового .aura \
                                     (ярлыки и запуск не применены): {e}"
                                ),
                                window,
                                cx,
                            );
                            return;
                        }
                        self.sfx_aura_entries_error = e;
                    }
                }
            } else {
                let archive_roots = sfx_archive_roots(&self.sources);
                let mut properties = self.sfx_file_properties.iter().collect::<Vec<_>>();
                properties.sort_by_key(|(left, _)| *left);
                for (path, properties) in properties {
                    let Some(relative) = sfx_archive_target(&archive_roots, path) else {
                        continue;
                    };
                    let relative = relative.replace('/', "\\");
                    sfx_apply_file_properties(
                        properties,
                        &relative,
                        &ico_b64,
                        &mut file_run_programs,
                        &mut file_shortcuts,
                    );
                }
            }
        }

        let cfg = auraarc_core::sfx::SfxConfig {
            title: title.clone(),
            begin_prompt: if self.silent { String::new() } else { begin },
            extract_title: title.clone(),
            install_path: install_path.clone(),
            run_programs: file_run_programs,
            run_wait: self.run_wait,
            shortcuts: file_shortcuts,
            finish_message: fin,
            auto_start: self.auto_start,
            silent: self.silent,
            overwrite: 1,
            delete_temp: false,
            elevation: self.elevation,
            progress: !self.silent,
            module: self.sfx_module.clone(),
            // Раунд 58 (49): «Классическая» — светлая тема независимо от
            // темы приложения; Glass — тема приложения (раньше module
            // игнорировался и «Классическая» не работала вовсе)
            light: self.sfx_light_for_module(),
            image: decor.0.clone(),
            icon: ico_b64.clone(),
            readme: decor.1.clone(),
            license: decor.2.clone(),
            password_hint: self.sfx_pw_hint(cx),
            license_keys: self.sfx_keys_hashes(cx),
            // Раунд 59 (10.5/10.8): поля размещения заполняет сборщик,
            // язык карточек фиксируется из настроек интерфейса.
            payload_file: String::new(),
            volume_files: Vec::new(),
            volume_size: 0,
            payload_total: 0,
            volume_hashes: Vec::new(),
            volume_lens: Vec::new(),
            language: auraarc_ui::i18n::lang_code().to_string(),
            registry: Vec::new(),
            uninstall: true,
            uninstall_name: "uninstall.exe".into(),
            config_mac: String::new(),
        };
        // раунд 54: payload установщика — только собственный движок:
        // .aura (HYBR). Стаб извлекает через auraarc-core::archives::extract,
        // который распознаёт .aura по трейлеру — 7z/движки aura-arc в
        // SFX не участвуют. Шкала уровней — .aura 0..=22.
        let opts = CompressOptions {
            format: Format::Aura,
            level: self.sfx_level_value,
            password: self.sfx_pw_pw(cx),
            auth: None,
            dedup: false,
            method: CompressMethod::Hybr,
            volume_size: None,
        };
        // Обычный SFX — только распаковка: без вопроса, ярлыков и программ
        let cfg = if self.plain_sfx {
            auraarc_core::sfx::SfxConfig {
                title: title.clone(),
                begin_prompt: String::new(),
                extract_title: title.clone(),
                install_path: install_path.clone(),
                run_programs: Vec::new(),
                run_wait: false,
                shortcuts: Vec::new(),
                finish_message: String::new(),
                auto_start: false,
                silent: self.silent,
                overwrite: 1,
                delete_temp: false,
                elevation: false,
                progress: true,
                module: self.sfx_module.clone(),
                light: self.sfx_light_for_module(),
                image: decor.0.clone(),
                icon: ico_b64.clone(),
                readme: String::new(),
                license: String::new(),
                password_hint: self.sfx_pw_hint(cx),
                license_keys: self.sfx_keys_hashes(cx),
                payload_file: String::new(),
                volume_files: Vec::new(),
                volume_size: 0,
                payload_total: 0,
                volume_hashes: Vec::new(),
                volume_lens: Vec::new(),
                language: auraarc_ui::i18n::lang_code().to_string(),
                registry: Vec::new(),
                uninstall: false,
                uninstall_name: String::new(),
                config_mac: String::new(),
            }
        } else {
            cfg
        };
        // Раунд 59 (10.4a/10.5): источник payload и план размещения.
        // Уточнение пользователя: многотомник по определению — первый том
        // внутри, остальные рядом. Отдельного режима под это нет: при
        // вшитом размещении любая многотомная сборка идёт так; «external»
        // кладёт рядом все тома.
        let external = self.sfx_placement == "external";
        let placement = if external {
            auraarc_core::sfx::PayloadPlacement::External
        } else {
            auraarc_core::sfx::PayloadPlacement::FirstVolumeExternalRest
        };
        let (source, split_plan, subtitle_sources) = if aura_mode {
            let aura_path = self.sfx_aura_path.clone().unwrap_or_default();
            let vols = match auraarc_core::volumes::aura_source_volumes(&aura_path) {
                Ok(v) => v,
                Err(e) => {
                    self.toast_err(e, window, cx);
                    return;
                }
            };
            // Вшитый однотомный готовый .aura — обычная однофайловая
            // сборка; многотомный при вшитом размещении — первый том
            // внутри, остальные рядом (исходные границы и имена точно).
            let plan = if !external && vols.len() <= 1 {
                None
            } else {
                // Исходные границы и имена томов сохраняются точно.
                let slice_sizes: Vec<u64> = vols
                    .iter()
                    .map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
                    .collect();
                let part_names: Vec<String> = vols
                    .iter()
                    .map(|p| {
                        p.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    })
                    .collect();
                Some(ops::SfxSplitPlan {
                    placement,
                    volume_size: 0,
                    slice_sizes: Some(slice_sizes),
                    part_names: Some(part_names),
                })
            };
            let subtitle = vols.clone();
            (ops::SfxBuildSource::Aura(vols), plan, subtitle)
        } else {
            // Вшитая однофайловая сборка из файлов — без разреза; иначе
            // (многотомник или внешнее размещение) — план срезов.
            let plan = if !external && !self.sfx_multi_volume {
                None
            } else {
                let volume_size = if self.sfx_multi_volume {
                    let mib: u64 = self
                        .sfx_volume_mb
                        .read(cx)
                        .value()
                        .trim()
                        .parse()
                        .unwrap_or(0);
                    if mib == 0 {
                        self.toast_err(tr("toast_ukazhite_razmer_toma_v_mib_bolshe_nulya"), window, cx);
                        return;
                    }
                    mib.saturating_mul(1024 * 1024)
                } else {
                    0
                };
                Some(ops::SfxSplitPlan {
                    placement,
                    volume_size,
                    slice_sizes: None,
                    part_names: None,
                })
            };
            (
                ops::SfxBuildSource::Files(self.sources.clone()),
                plan,
                self.sources.clone(),
            )
        };
        if out.exists() {
            // раунд 8: подтверждение перезаписи, как на странице «Создать»
            let out2 = out.clone();
            let sources2 = subtitle_sources.clone();
            let source2 = source.clone();
            let split2 = split_plan.clone();
            let opts2 = opts.clone();
            let stub2 = stub.clone();
            let cfg2 = cfg.clone();
            let ico2 = ico_bytes.clone();
            window.open_alert_dialog(cx, move |alert, _window, _cx| {
                let out = out2.clone();
                let sources = sources2.clone();
                let source = source2.clone();
                let split = split2.clone();
                let opts = opts2.clone();
                let stub = stub2.clone();
                let cfg = cfg2.clone();
                let ico = ico2.clone();
                alert
                    .title("Файл уже существует")
                    .description(format!("Перезаписать:\n{}", out.display()))
                    .ok_text("Перезаписать")
                    .cancel_text("Отмена")
                    .on_ok(move |_, _, app| {
                        if let Some(weak) = app.try_global::<AppRef>().map(|r| r.0.clone()) {
                            let _ = weak.update(app, |this, cx| {
                                if this.busy_notify(cx) {
                                    return;
                                }
                                // Раунд 69: создаём подписчика из UI-полей.
                                let signer = match this.sfx_signer_mode.as_str() {
                                    "software" => {
                                        let cn = this.sfx_signer_cn.read(cx).value().to_string();
                                        let alg: SignAlg = match this.sfx_signer_alg.as_str() {
                                            "RsaPssSha256" => SignAlg::RsaPssSha256,
                                            "RsaPkcs1Sha384" => SignAlg::RsaPkcs1Sha384,
                                            "RsaPssSha384" => SignAlg::RsaPssSha384,
                                            "RsaPkcs1Sha512" => SignAlg::RsaPkcs1Sha512,
                                            "RsaPssSha512" => SignAlg::RsaPssSha512,
                                            _ => SignAlg::RsaPkcs1Sha256,
                                        };
                                        match SoftwareSigner::generate_self_signed(&cn, alg) {
                                            Ok(s) => Some(Box::new(s) as Box<dyn Signer>),
                                            Err(_e) => return,
                                        }
                                    }
                                    "pkcs11" => return,
                                    _ => None,
                                };
                                let handle = ops::run_build_sfx(
                                    source.clone(),
                                    stub.clone(),
                                    out.clone(),
                                    opts.clone(),
                                    cfg.clone(),
                                    ico.clone(),
                                    split.clone(),
                                    signer,
                                );
                                let subtitle = compress_subtitle(&sources, &out);
                                let gw = crate::cliwin::gui_open(
                                    "AuraArc — SFX",
                                    "Сборка установщика",
                                    &subtitle,
                                    handle.cleanup.clone(),
                                    handle.cancel.clone(),
                                    handle.pause.clone(),
                                    this.settings.dark_theme,
                                    cx,
                                );
                                let result_dir = out
                                    .parent()
                                    .unwrap_or(std::path::Path::new("."))
                                    .to_path_buf();
                                this.begin_op_result_w(
                                    "Сборка установщика…",
                                    handle,
                                    gw,
                                    result_dir,
                                    cx,
                                );
                            });
                        }
                        true
                    })
            });
            return;
        }
        // Раунд 69: создаём подписчика из UI-полей.
        let signer = match self.sfx_signer_mode.as_str() {
            "software" => {
                let cn = self.sfx_signer_cn.read(cx).value().to_string();
                let alg: SignAlg = match self.sfx_signer_alg.as_str() {
                    "RsaPssSha256" => SignAlg::RsaPssSha256,
                    "RsaPkcs1Sha384" => SignAlg::RsaPkcs1Sha384,
                    "RsaPssSha384" => SignAlg::RsaPssSha384,
                    "RsaPkcs1Sha512" => SignAlg::RsaPkcs1Sha512,
                    "RsaPssSha512" => SignAlg::RsaPssSha512,
                    _ => SignAlg::RsaPkcs1Sha256,
                };
                match SoftwareSigner::generate_self_signed(&cn, alg) {
                    Ok(s) => Some(Box::new(s) as Box<dyn Signer>),
                    Err(e) => {
                        self.toast_err(
                            format!("Не удалось создать ключ подписи: {e}"),
                            window,
                            cx,
                        );
                        return;
                    }
                }
            }
            "pkcs11" => {
                self.toast_err(
                    "PKCS#11 подписчик пока не поддерживается при сборке",
                    window,
                    cx,
                );
                return;
            }
            _ => None,
        };
        let handle =
            ops::run_build_sfx(source, stub, out.clone(), opts, cfg, ico_bytes, split_plan, signer);
        let subtitle = compress_subtitle(&subtitle_sources, &out);
        let gw = crate::cliwin::gui_open(
            "AuraArc — SFX",
            "Сборка установщика",
            &subtitle,
            handle.cleanup.clone(),
            handle.cancel.clone(),
            handle.pause.clone(),
            self.settings.dark_theme,
            cx,
        );
        let result_dir = out
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .to_path_buf();
        self.begin_op_result_w("Сборка установщика…", handle, gw, result_dir, cx);
    }

    // ------------------------------------------------------------------
    // Настройки
    // ------------------------------------------------------------------

    /// Переключить тему и сохранить настройку.
    pub fn set_dark_theme(&mut self, dark: bool, cx: &mut Context<Self>) {
        self.settings.dark_theme = dark;
        self.settings.save();
        auraarc_ui::theme::apply_theme(dark, cx);
        cx.notify();
    }

    /// Раунд 59 (10.8): язык интерфейса («» — авто, «ru», «en») + сохранение.
    pub fn set_language(&mut self, code: &str, cx: &mut Context<Self>) {
        self.settings.language = code.to_string();
        self.settings.save();
        auraarc_ui::i18n::set_lang(auraarc_ui::i18n::resolve_lang(code));
        cx.notify();
    }

    /// Слайдер уровня сжатия: зажим по шкале выбранного формата
    /// (7z/zip/tar-семейство — 0..=9, .aura — 0..=22) и запоминание
    /// выбранного уровня как значения по умолчанию.
    /// Раунд 55: слайдер томов (.aura) — 0 = однотомный, до 8 ГиБ.
    pub fn on_volume_release(&mut self, ev: &SliderEvent, cx: &mut Context<Self>) {
        if let SliderEvent::Release(v) = ev {
            let mib = v.start().round().clamp(0.0, 8192.0) as u64;
            // округляем к шагу 32 МиБ (вверх к ближайшему значению ползунка)
            self.volume_mib = mib.div_ceil(32) * 32;
            cx.notify();
        }
    }

    pub fn on_level_release(&mut self, ev: &SliderEvent, cx: &mut Context<Self>) {
        if let SliderEvent::Release(v) = ev {
            let max = auraarc_ui::fmt::max_level_for(self.fmt);
            self.level_value = v.start().round().clamp(0.0, max as f32) as u32;
            // выбранный уровень запоминается как значение по умолчанию
            if self.settings.default_level != self.level_value {
                self.settings.default_level = self.level_value;
                self.settings.save();
            }
            cx.notify();
        }
    }

    pub fn set_default_format(&mut self, fmt: &str, cx: &mut Context<Self>) {
        self.settings.default_format = fmt.to_string();
        // все 8 форматов FORMAT_LIST (раунд 8: до этого понимались
        // только zip/7z — клики по Tar* молча не переключали формат)
        self.fmt = Format::from_label(fmt);
        // Шкала уровня зависит от формата (7z/zip/tar — 0..=9, .aura — 0..=22):
        // пересоздаём слайдер с новым максимумом; лишнее значение зажимаем.
        // (SliderState не даёт менять max после создания — builder-only.)
        let max = auraarc_ui::fmt::max_level_for(self.fmt) as f32;
        if (self.level.read(cx).max_value() - max).abs() > f32::EPSILON {
            self.level_value = self.level_value.min(max as u32);
            let level = cx.new(|_| {
                SliderState::new()
                    .min(0.0)
                    .max(max)
                    .step(1.0)
                    .default_value(self.level_value as f32)
            });
            cx.subscribe(&level, |this, _, ev: &SliderEvent, cx| {
                this.on_level_release(ev, cx);
            })
            .detach();
            self.level = level;
            if self.settings.default_level != self.level_value {
                self.settings.default_level = self.level_value;
            }
        }
        self.settings.save();
        cx.notify();
    }

    pub fn set_default_level(&mut self, level: u32, cx: &mut Context<Self>) {
        // зажим по шкале выбранного формата (раньше жёстко 9 — при .aura
        // кнопка «+» не могла вернуть уровень 10..=22)
        self.settings.default_level = level.min(auraarc_ui::fmt::max_level_for(self.fmt));
        self.settings.save();
        cx.notify();
    }

    pub fn set_confirm_overwrite(&mut self, v: bool, cx: &mut Context<Self>) {
        self.settings.confirm_overwrite = v;
        self.settings.save();
        cx.notify();
    }

    /// Переключить сохранение полных путей при извлечении выделенного.
    pub fn set_extract_full_paths(&mut self, v: bool, cx: &mut Context<Self>) {
        self.settings.extract_full_paths = v;
        self.settings.save();
        cx.notify();
    }

    /// Переключить режим SFX: полный установщик / только распаковка.
    pub fn set_plain_sfx(&mut self, v: bool, cx: &mut Context<Self>) {
        self.plain_sfx = v;
        self.settings.plain_sfx = v;
        self.settings.save();
        cx.notify();
    }

    /// Раунд 59 (10.4a): сохранить текущий путь каталога как пользовательский
    /// шаблон в выпадающем списке конструктора (настройки переживают рестарт).
    pub fn save_sfx_path_template(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.sfx_path.read(cx).value().trim().to_string();
        if value.is_empty() {
            self.toast_err(tr("toast_snachala_ukazhite_katalog_ustanovki"), window, cx);
            return;
        }
        if self.settings.sfx_path_templates.iter().any(|t| t == &value) {
            self.toast_ok(tr("toast_shablon_uzhe_sokhranyon_arg"), window, cx);
            return;
        }
        self.settings.sfx_path_templates.push(value.clone());
        self.settings.save();
        self.refresh_sfx_path_select(window, cx);
        self.toast_ok(tr("toast_shablon_sokhranyon_arg"), window, cx);
        cx.notify();
    }

    /// Раунд 59 (10.4a): перечитать список шаблонов в Select (встроенные +
    /// пользовательские из настроек).
    pub fn refresh_sfx_path_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = sfx_path_template_items(&self.settings.sfx_path_templates);
        self.sfx_path_select.update(cx, |state, cx| {
            state.set_items(PathTemplatesDelegate { items }, window, cx);
        });
    }

    /// Выбор SFX-модуля (дизайна карточек установщика).
    pub fn set_sfx_module(&mut self, m: &str, cx: &mut Context<Self>) {
        self.sfx_module = m.to_string();
        self.settings.sfx_module = m.to_string();
        self.settings.save();
        cx.notify();
    }

    /// Оформление установщика: (image_b64, readme_text, license_text).
    /// Картинка конвертируется в 32bpp BMP + base64; README/лицензия — текст файлов.
    /// Ошибки показываются тостом; при ошибке соответствующее поле остаётся пустым.
    /// Раунд 56: пароль payload — текст поля пароля (пусто → None).
    /// Раунд 58 (64): перечитать список payload установщика с паролем
    /// (Enter в поле пароля SFX; список зашифрованного payload запечатан).
    pub fn sfx_payload_reload(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.sfx_edit_path.clone() else {
            return;
        };
        if !self.sfx_payload_locked {
            return;
        }
        let pw = self.sfx_pw_pw(cx);
        let task = std::thread::spawn(move || {
            auraarc_core::sfx::installer_payload_entries(&path, pw.as_deref())
        });
        let res = task.join().unwrap_or_else(|_| Err("поток".into()));
        if let Ok(files) = res {
            self.sfx_payload_files = files;
            self.sfx_payload_locked = false;
        }
        cx.notify();
    }

    fn sfx_pw_pw(&self, cx: &Context<Self>) -> Option<String> {
        let pw = self.sfx_pw.read(cx).value().to_string();
        let pw = pw.trim().to_string();
        if pw.is_empty() {
            None
        } else {
            Some(pw)
        }
    }

    /// Раунд 56: подсказка пароля в конфиге ("1" — пароль есть).
    fn sfx_pw_hint(&self, cx: &Context<Self>) -> String {
        if self.sfx_pw_pw(cx).is_some() {
            "1".into()
        } else {
            String::new()
        }
    }

    /// Раунд 56: лицензионные ключи — BLAKE3-хэши нормализованного ввода.
    /// Разделители: запятая, точка с запятой, пробелы, переводы строк.
    fn sfx_keys_hashes(&self, cx: &Context<Self>) -> Vec<String> {
        let raw = self.sfx_keys.read(cx).value().to_string();
        raw.split(|c: char| c == ',' || c == ';' || c.is_whitespace())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(auraarc_core::sfx::license_key_hash)
            .collect()
    }

    /// Аудит 2026-12-13: метр силы пароля для конструктора .aura.
    /// Оценка 0..4 без внешних зависимостей (zxcvbn не подключён):
    /// 0 — пустой/слишком короткий, 1 — слабый, 2 — средний,
    /// 3 — сильный, 4 — очень сильный.
    pub(crate) fn compute_pw_strength(password: &str) -> u8 {
        if password.is_empty() {
            return 0;
        }
        let len = password.chars().count();
        if len < 8 {
            return 0;
        }
        let has_lower = password.chars().any(|c| c.is_ascii_lowercase());
        let has_upper = password.chars().any(|c| c.is_ascii_uppercase());
        let has_digit = password.chars().any(|c| c.is_ascii_digit());
        let has_symbol = password.chars().any(|c| !c.is_ascii_alphanumeric());
        let classes = has_lower as u8 + has_upper as u8 + has_digit as u8 + has_symbol as u8;
        let score = (len.min(64) as u8 / 8) + classes;
        score.min(4)
    }

    fn sfx_decor(&self, cx: &Context<Self>) -> (String, String, String) {
        let img_path = self.sfx_image.read(cx).value().to_string();
        let image = if img_path.trim().is_empty() {
            String::new()
        } else {
            sfx_image_to_bmp_b64(std::path::Path::new(img_path.trim())).unwrap_or_else(|e| {
                crate::startup::log(&format!("Картинка SFX: {e}"));
                String::new()
            })
        };
        let read_one = |p: &str| -> String {
            if p.trim().is_empty() {
                return String::new();
            }
            match std::fs::read_to_string(std::path::Path::new(p.trim())) {
                Ok(t) => t,
                Err(e) => {
                    crate::startup::log(&format!("SFX-текст {p}: {e}"));
                    String::new()
                }
            }
        };
        let readme = read_one(self.sfx_readme.read(cx).value().as_ref());
        let license = read_one(self.sfx_license.read(cx).value().as_ref());
        (image, readme, license)
    }

    /// Раунд 58 (39): выбрать файл ключа ML-KEM для GUI (KEM-архивы).
    /// Раунд 58 (48): фильтр «Файлы ключа (*.key)» вместо фильтра архивов.
    pub fn pick_kem_keyfile_flow(&mut self, window: &Window, cx: &Context<Self>) {
        let rx = dialog::open_file_dialog_filtered(
            "Файл ключа ML-KEM (.key)",
            &[("Файлы ключа ML-KEM", "*.key"), ("Все файлы", "*.*")],
        );
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(file)) => {
                    // проверяем, что ключ читается, ДО входа в update (внутри
                    // замыкания вложенный win.update ловил бы aliasing borrow)
                    let loaded = auraarc_core::kem::load_pair_file(&file);
                    let err_msg = loaded
                        .as_ref()
                        .err()
                        .map(|e| format!("Файл ключа не читается: {e}"));
                    let sk = loaded.ok().map(|(sk, _pk)| sk);
                    with_app(cx, |app_entity, window, app| {
                        if let Some(sk) = sk {
                            app_entity.update(app, |this, cx| {
                                this.kem_key = Some(sk);
                                this.kem_key_from = Some(file.to_string_lossy().to_string());
                                this.settings.kem_keyfile =
                                    Some(file.to_string_lossy().to_string());
                                // Раунд 58 (52), аудит K-3: «Выбрать…» тоже
                                // задаёт ключ для страницы «Создать»
                                this.create_kem_pick = Some(file.to_string_lossy().to_string());
                                // Раунд 58 (49): ключ попадает в контейнер + vault
                                let _ = this.add_key_to_container(&file.to_string_lossy());
                                this.settings.save();
                                cx.notify();
                            });
                        } else {
                            if let Some(err_msg) = err_msg {
                                window.push_notification(Notification::error(err_msg), app);
                            }
                        }
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Раунд 58 (39): убрать файл ключа ML-KEM из настроек.
    pub fn clear_kem_keyfile(&mut self, cx: &mut Context<Self>) {
        self.kem_key = None;
        self.kem_key_from = None;
        self.settings.kem_keyfile = None;
        self.settings.save();
        cx.notify();
    }

    /// Раунд 58 (47): сгенерировать пару ключей ML-KEM-768 и сохранить в
    /// .key (диалог сохранения). Ключ сразу активен (kem_key заполнен).
    /// Раунд 58 (49): по умолчанию — каталог-контейнер ключей; ключ
    /// добавляется в контейнер.
    pub fn generate_kem_key_flow(&mut self, window: &Window, cx: &Context<Self>) {
        let default_dir = crate::settings::kem_keys_dir();
        let default_name = default_dir.join("aura-kem.key");
        let rx = dialog::save_dialog(
            "Сохранить ключ ML-KEM",
            &default_name.to_string_lossy(),
            "key",
        );
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(file)) => {
                    // генерация вне update (медленная операция)
                    let generated = auraarc_core::kem::generate_pair();
                    with_app(cx, |app_entity, window, app| {
                        let notified = match generated {
                            Ok((sk, pk)) => {
                                let saved = auraarc_core::kem::save_pair_file(&file, &sk, &pk);
                                match saved {
                                    Ok(()) => {
                                        app_entity.update(app, |this, cx| {
                                            this.kem_key = Some(sk.clone());
                                            this.kem_key_from =
                                                Some(file.to_string_lossy().to_string());
                                            this.settings.kem_keyfile =
                                                Some(file.to_string_lossy().to_string());
                                            // Раунд 58 (49): ключ попадает в контейнер + vault
                                            let vault_result =
                                                this.add_key_to_container(&file.to_string_lossy());
                                            let file_display = file.display().to_string();
                                            this.settings.save();
                                            cx.notify();
                                            // Формируем уведомление
                                            match vault_result {
                                                Ok(()) => {
                                                    crate::startup::log(
                                                        "ML-KEM: ключ добавлен в vault и сохранён на диск",
                                                    );
                                                    Ok(format!(
                                                        "Ключ ML-KEM создан: {}
Сохранён в защищённом хранилище. Plaintext-файл оставлен как резервная копия.",
                                                        file_display
                                                    ))
                                                }
                                                Err(e) => {
                                                    crate::startup::log(&format!(
                                                        "ML-KEM: vault недоступен ({e}) — ключ только в plaintext-файле",
                                                    ));
                                                    Ok(format!(
                                                        "Ключ ML-KEM создан: {}
Хранилище заблокировано — ключ доступен только в этом сеансе. Разблокируйте хранилище, чтобы сохранить ключ навсегда.",
                                                        file_display
                                                    ))
                                                }
                                            }
                                        })
                                    }
                                    Err(e) => {
                                        crate::startup::log(&format!(
                                            "ML-KEM: сохранение ключа: {e}"
                                        ));
                                        Err(format!("Не удалось сохранить ключ: {e}"))
                                    }
                                }
                            }
                            Err(e) => Err(format!("Не удалось сгенерировать ключ: {e}")),
                        };
                        match notified {
                            Ok(msg) => window.push_notification(Notification::success(msg), app),
                            Err(e) => window.push_notification(Notification::error(e), app),
                        }
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Раунд 58 (49): тема установщика по выбранному модулю: «Классическая»
    /// — всегда светлая; Glass — тема приложения на момент сборки.
    fn sfx_light_for_module(&self) -> bool {
        // Раунд 66 (10.6): тема установщика НЕ зависит от темы основного
        // приложения — иначе Glass и Classic выглядят одинаково при светлой теме.
        // Classic — всегда светлый, Glass — всегда тёмный.
        if self.sfx_module == "classic" {
            true
        } else {
            false
        }
    }

    pub fn pick_save_dir_flow(&self, window: &Window, cx: &Context<Self>) {
        let rx = dialog::pick_folder_dialog("Каталог сохранения по умолчанию");
        cx.spawn_in(window, async move |_, cx| {
            match dialog::await_dialog(rx, cx).await {
                Ok(Some(dir)) => {
                    with_app(cx, |app_entity, _window, app| {
                        app_entity.update(app, |this, cx| {
                            this.settings.save_dir = Some(dir.to_string_lossy().to_string());
                            this.settings.save();
                            cx.notify();
                        });
                    });
                }
                Ok(None) => {}
                Err(msg) => show_dialog_error(cx, msg).await,
            }
        })
        .detach();
    }

    /// Установить/снять ассоциацию по значению переключателя (v=true — установить).
    pub fn set_association_ext(
        &mut self,
        ext: &str,
        v: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let res = if v {
            assoc::set_association(ext)
        } else {
            assoc::remove_association(ext)
        };
        match res {
            Ok(()) => {
                if v {
                    self.toast_ok(tr("toast_assotsiatsiya_arg_ustanovlena"), window, cx)
                } else {
                    self.toast_ok(tr("toast_assotsiatsiya_arg_snyata"), window, cx)
                }
            }
            Err(_) => self.toast_err(tr("toast_oshibka_assotsiatsii_arg"), window, cx),
        }
        self.assoc_list = assoc::ASSOC_EXTS
            .iter()
            .map(|e| (e.to_string(), assoc::is_fully_associated(e)))
            .collect();
        cx.notify();
    }

    /// Раунд 59: «Выбрать все» / «Снять все» у ассоциаций файлов — пакетно,
    /// с одной сводкой ошибок вместо тоста на каждое расширение.
    pub fn set_all_associations(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut errors: Vec<String> = Vec::new();
        for ext in assoc::ASSOC_EXTS {
            let res = if on {
                assoc::set_association(ext)
            } else {
                assoc::remove_association(ext)
            };
            if let Err(e) = res {
                errors.push(format!(".{ext}: {e}"));
            }
        }
        self.assoc_list = assoc::ASSOC_EXTS
            .iter()
            .map(|e| (e.to_string(), assoc::is_fully_associated(e)))
            .collect();
        if errors.is_empty() {
            if on {
                self.toast_ok(tr("toast_vse_assotsiatsii_ustanovleny"), window, cx)
            } else {
                self.toast_ok(tr("toast_vse_assotsiatsii_snyaty"), window, cx)
            }
        } else {
            self.toast_err(
                format!(
                    "Ассоциации обновлены с ошибками ({}): {}",
                    errors.len(),
                    errors.join("; ")
                ),
                window,
                cx,
            );
        }
        cx.notify();
    }

    /// «Восстановить иконки»: перезаписать файлы форматов и обновить
    /// DefaultIcon уже установленных ассоциаций.
    pub fn repair_icons_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let n = assoc::repair_icons();
        if n > 0 {
            self.toast_ok(
                format!("Иконки форматов обновлены: {n} ассоциаций"),
                window,
                cx,
            );
        } else {
            self.toast_err(
                "Нет установленных ассоциаций для восстановления",
                window,
                cx,
            );
        }
        self.assoc_list = assoc::ASSOC_EXTS
            .iter()
            .map(|e| (e.to_string(), assoc::is_fully_associated(e)))
            .collect();
        cx.notify();
    }

    /// Команда «Сжать в архив» в меню Проводника (любые файлы и папки).
    pub fn toggle_menu_compress(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let res = if self.menu_compress {
            assoc::remove_compress_verb();
            Ok(())
        } else {
            assoc::set_compress_verb()
        };
        match res {
            Ok(()) => {
                let (c, _) = assoc::menu_state();
                self.menu_compress = c;
                self.toast_ok(
                    if c {
                        "Команда «Сжать в архив» добавлена в меню Проводника"
                    } else {
                        "Команда «Сжать в архив» удалена из меню"
                    },
                    window,
                    cx,
                );
            }
            Err(_) => self.toast_err(tr("toast_menyu_provodnika_arg"), window, cx),
        }
        cx.notify();
    }

    /// Команда «Извлечь здесь» в меню Проводника (поддерживаемые форматы).
    pub fn toggle_menu_extract(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let res = if self.menu_extract {
            assoc::remove_extract_verbs();
            Ok(())
        } else {
            assoc::set_extract_verbs()
        };
        match res {
            Ok(()) => {
                let (_, e) = assoc::menu_state();
                self.menu_extract = e;
                self.toast_ok(
                    if e {
                        "Команда «Извлечь здесь» добавлена в меню Проводника"
                    } else {
                        "Команда «Извлечь здесь» удалена из меню"
                    },
                    window,
                    cx,
                );
            }
            Err(_) => self.toast_err(tr("toast_menyu_provodnika_arg"), window, cx),
        }
        cx.notify();
    }

    /// После успешной правки архива перечитать список в режиме «Обзор».
    pub fn reload_after_edit(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.reload_after_edit_inner(Some(_window), cx, false);
    }

    /// Перечитать список открытого архива в фоне. `silent` — watcher
    /// внешних изменений: ошибки авторизации/чтения только в журнал,
    /// без тостов пользователю (повторяющаяся фоновая проверка).
    fn reload_after_edit_inner(
        &mut self,
        _window: Option<&mut Window>,
        cx: &mut Context<Self>,
        silent: bool,
    ) {
        if self.page != Page::Browse {
            return;
        }
        let Some(path) = self.arc_path.clone() else {
            return;
        };
        // Авторизация — единым хелпером: для KEM нужен ключ, а не пароль
        // (иначе запечатанный список не читался и «Обзор» оставался старым).
        let secret = match self.current_auth_secret(&path) {
            Ok(secret) => secret,
            Err(e) => {
                if silent {
                    crate::startup::log(&format!(
                        "watcher: нет авторизации для перечитывания: {e}"
                    ));
                } else if let Some(window) = _window {
                    self.toast_err(e, window, cx);
                }
                return;
            }
        };
        self.browse.gen += 1;
        let gen = self.browse.gen;
        self.browse.loading = true;
        cx.notify();
        // Штамп ДО чтения: изменения во время чтения увидит следующий
        // опрос watcher'а, а не похоронит под актуальным штампом.
        let stamp_before = archive_stamp(&path);
        let path2 = path.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    auraarc_core::archives::list_entries_with_secret(&path2, secret.as_ref())
                })
                .await;
            if let Some(entity) = this.upgrade() {
                cx.update(|app| {
                    let Some(window) = app.active_window() else {
                        return;
                    };
                    let _ = window.update(app, |_, window, cx| {
                        entity.update(cx, |this, cx| {
                            // Тем временем открыт другой архив — результат
                            // этого чтения применять нельзя.
                            if this.browse.gen != gen
                                || this.arc_path.as_deref() != Some(path.as_path())
                            {
                                return;
                            }
                            this.browse.loading = false;
                            match res {
                                Ok(entries) => {
                                    let folder = this.browse.cur_folder.clone();
                                    let folder_alive = folder.is_empty()
                                        || entries.iter().any(|e| {
                                            let p = e.path.trim_end_matches('/');
                                            p == folder || p.starts_with(&format!("{folder}/"))
                                        });
                                    this.entries = entries;
                                    if folder_alive {
                                        this.browse.cur_folder = folder;
                                    } else {
                                        // Папка удалена правкой — не показываем
                                        // пустой вид со старым адресом.
                                        this.browse.cur_folder.clear();
                                        this.browse.nav.reset(String::new());
                                    }
                                    this.browse.selected.clear();
                                    this.browse.anchor = None;
                                    this.browse.cursor = None;
                                    this.entry_props = None;
                                    this.preview_confirm = None;
                                    this.rename_entry = None;
                                    this.arc_stamp = stamp_before;
                                    this.recompute_browse_view();
                                    cx.notify();
                                }
                                Err(e) => {
                                    if silent {
                                        crate::startup::log(&format!(
                                            "watcher: перечитывание списка не удалось: {e}"
                                        ));
                                    } else {
                                        this.toast_err(
                                            format!("Не удалось обновить список: {e}"),
                                            window,
                                            cx,
                                        );
                                    }
                                }
                            }
                        });
                    });
                });
            }
        })
        .detach();
    }

    /// Watcher внешних изменений открытого архива: опрос штампа файла
    /// (не чаще раза в 2 с, из 200-мс heartbeat-цикла). Пропускаем, пока
    /// идёт собственная операция/чтение/ввод пароля, — после своих правок
    /// список и так перечитывается штатно. Изменение извне — тихое
    /// перечитывание списка (ошибки — только в журнал).
    pub fn check_external_archive_change(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::Browse
            || self.browse.loading
            || self.pw.is_some()
            || !self.operations.is_empty()
        {
            return;
        }
        if self.arc_watch_at.elapsed() < std::time::Duration::from_secs(2) {
            return;
        }
        self.arc_watch_at = Instant::now();
        let Some(path) = self.arc_path.clone() else {
            return;
        };
        match archive_stamp(&path) {
            Some(stamp) => {
                if self.arc_stamp == Some(stamp) {
                    return;
                }
                if self.arc_stamp.is_none() {
                    // Первое наблюдение (штамп ещё не был зафиксирован) —
                    // не перезагружаем, просто запоминаем.
                    self.arc_stamp = Some(stamp);
                    return;
                }
                self.arc_stamp = Some(stamp);
                crate::startup::log(&format!(
                    "watcher: архив изменён извне, перечитываю список: {}",
                    path.display()
                ));
                // silent-ветка окно не использует (тосты отключены)
                self.reload_after_edit_inner(None, cx, true);
            }
            None => {
                if self.arc_stamp.is_some() {
                    self.arc_stamp = None;
                    crate::startup::log(&format!(
                        "watcher: файл архива недоступен: {}",
                        path.display()
                    ));
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // ------------------------------------------------------------------
    // Параллельные операции: независимые каналы, окна и cancellation tokens
    // ------------------------------------------------------------------

    pub fn begin_op_w(
        &mut self,
        label: &str,
        handle: OpHandle,
        progress_window: Option<crate::cliwin::GuiWindow>,
        cx: &mut Context<Self>,
    ) {
        self.begin_op_config(label, handle, progress_window, None, false, false, cx);
    }

    pub fn begin_op_result_w(
        &mut self,
        label: &str,
        handle: OpHandle,
        progress_window: Option<crate::cliwin::GuiWindow>,
        result_folder: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.begin_op_config(
            label,
            handle,
            progress_window,
            Some(result_folder),
            false,
            false,
            cx,
        );
    }

    /// Запустить упаковку архива, которую можно продолжить после закрытия
    /// главного окна, оставив отдельное окно прогресса открытым.
    pub fn begin_op_result_background_w(
        &mut self,
        label: &str,
        handle: OpHandle,
        progress_window: Option<crate::cliwin::GuiWindow>,
        result_folder: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.begin_op_config(
            label,
            handle,
            progress_window,
            Some(result_folder),
            false,
            true,
            cx,
        );
    }

    pub fn begin_op_edited_result_w(
        &mut self,
        label: &str,
        handle: OpHandle,
        progress_window: Option<crate::cliwin::GuiWindow>,
        result_folder: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.begin_op_config(
            label,
            handle,
            progress_window,
            Some(result_folder),
            true,
            false,
            cx,
        );
    }

    fn begin_op_config(
        &mut self,
        label: &str,
        handle: OpHandle,
        progress_window: Option<crate::cliwin::GuiWindow>,
        result_folder: Option<PathBuf>,
        reload_on_success: bool,
        allow_main_close: bool,
        cx: &mut Context<Self>,
    ) {
        self.op_seq = self.op_seq.wrapping_add(1);
        let id = self.op_seq;
        let rx = handle.rx;
        let cancel = handle.cancel;
        let pause = handle.pause;
        let has_progress_window = progress_window.is_some();
        let allow_main_close = allow_main_close && has_progress_window;
        self.operations.insert(
            id,
            RunningOp {
                id,
                label: label.to_string(),
                started: Instant::now(),
                stage: String::new(),
                file: String::new(),
                index: 0,
                bytes_done: 0,
                file_size: None,
                file_bytes_done: 0,
                done: false,
                bytes_total: None,
                entries_total: None,
                cancel: cancel.clone(),
                pause,
                result_folder,
                reload_on_success,
                allow_main_close,
                window: progress_window,
                last_event_at: Instant::now(),
            },
        );
        if allow_main_close {
            let app_entity = cx.entity();
            cx.set_global(AppRetainer {
                app: Some(app_entity),
                main_window_closed: false,
            });
        }
        self.op_details_open = if has_progress_window { None } else { Some(id) };
        cx.notify();

        // Не сворачиваем активное окно здесь: после gui_open() активным уже
        // может быть окно прогресса, и тогда оно исчезнет сразу после создания.

        let task = cx.spawn(async move |_, cx| loop {
            let mut progress: Option<ops::ProgressMsg> = None;
            let mut result: Option<std::result::Result<String, String>> = None;
            loop {
                match rx.try_recv() {
                    Ok(OpEvent::Progress(message)) => progress = Some(message),
                    Ok(OpEvent::Done(completed)) => {
                        result = Some(completed);
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        result = Some(if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                            Ok("Операция отменена".to_string())
                        } else {
                            Err("Фоновая операция завершилась аварийно".to_string())
                        });
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                }
            }

            let mut completion: Option<(Option<PathBuf>, bool)> = None;
            let mut release_app_retainer = false;
            let completed_result = result.as_ref();
            cx.update(|app| {
                if let Some(appref) = app.try_global::<AppRef>() {
                    if let Some(entity) = appref.0.upgrade() {
                        entity.update(app, |this, cx| {
                            if let Some(operation) = this.operations.get_mut(&id) {
                                if let Some(message) = &progress {
                                    operation.stage = message.stage.clone();
                                    operation.file = message.file.clone();
                                    operation.index = message.index;
                                    operation.bytes_done = message.bytes_done;
                                    operation.file_size = message.file_size;
                                    operation.file_bytes_done = message.file_bytes_done;
                                    operation.done = message.done;
                                    operation.bytes_total = message.bytes_total;
                                    operation.entries_total = message.entries_total;
                                    operation.last_event_at = Instant::now();
                                    if let Some(native) = &operation.window {
                                        native.update(message, cx);
                                    }
                                }
                                if let Some(done_result) = completed_result {
                                    if let Some(native) = &operation.window {
                                        let status = match done_result {
                                            Ok(message) if message == "Операция отменена" => {
                                                Some(message.as_str())
                                            }
                                            Err(error) => Some(error.as_str()),
                                            _ => None,
                                        };
                                        native.finish(status, cx);
                                    }
                                }
                            }

                            if let Some(done_result) = completed_result {
                                if let Some(operation) = this.operations.remove(&id) {
                                    let release_retainer = operation.allow_main_close
                                        && !this
                                            .operations
                                            .values()
                                            .any(|operation| operation.allow_main_close);
                                    if this.op_details_open == Some(id) {
                                        this.op_details_open = this
                                            .operations
                                            .values()
                                            .find(|op| op.window.is_none())
                                            .map(|op| op.id);
                                    }
                                    let successful = !matches!(done_result, Ok(message) if message == "Операция отменена");
                                    completion = Some((
                                        if successful { operation.result_folder } else { None },
                                        successful && operation.reload_on_success,
                                    ));
                                    release_app_retainer = release_retainer;
                                }
                                if let Some(Err(error)) = completed_result {
                                    if error.contains("пароль")
                                        || error.to_lowercase().contains("password")
                                    {
                                        this.reask_password();
                                    }
                                }
                                cx.notify();
                            } else {
                                // Живой heartbeat: пока операция активна, оба
                                // представления (окно и оверлей) двигают пульс и
                                // «Прошло» даже без событий ядра. Один
                                // 100-мс цикл — без второго таймера; на окна
                                // он же идёт не чаще TICK_PERIOD (5 Гц).
                                let due = this.heartbeat_at.elapsed()
                                    >= crate::op_status::TICK_PERIOD;
                                let mut live = false;
                                for operation in this.operations.values() {
                                    let repaint =
                                        crate::op_status::tick_action(&operation.status())
                                            == crate::op_status::TickAction::Repaint;
                                    if repaint {
                                        live = true;
                                        if due {
                                            if let Some(native) = &operation.window {
                                                native.tick(cx);
                                            }
                                        }
                                    }
                                }
                                if live && due {
                                    this.heartbeat_at = Instant::now();
                                    cx.notify();
                                }
                            }
                        });
                    }
                }
                if release_app_retainer {
                    let main_window_closed = app
                        .try_global::<AppRetainer>()
                        .map(|retainer| retainer.main_window_closed)
                        .unwrap_or(false);
                    app.set_global(AppRetainer {
                        app: None,
                        main_window_closed: false,
                    });
                    if main_window_closed {
                        // Превью-источники могли понадобиться упаковке до этого момента.
                        std::thread::spawn(AuraApp::cleanup_own_previews);
                    }
                }
            });

            if let Some(done_result) = result {
                if let Some((folder, reload_on_success)) = completion {
                    if reload_on_success && done_result.is_ok() {
                        cx.update(|app| {
                            app.defer(|app| {
                                let Some(active) = app.active_window() else { return };
                                let _ = active.update(app, |_, window, cx| {
                                    if let Some(appref) = cx.try_global::<AppRef>() {
                                        if let Some(entity) = appref.0.upgrade() {
                                            entity.update(cx, |this, cx| {
                                                this.reload_after_edit(window, cx);
                                            });
                                        }
                                    }
                                });
                            });
                        });
                    }
                    crate::cliwin::show_operation_completion(done_result, folder);
                }
                break;
            }

            cx.background_executor()
                .timer(std::time::Duration::from_millis(100))
                .await;
        });
        task.detach();
    }

    pub fn cancel_operation(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(operation) = self.operations.get_mut(&id) {
            operation
                .cancel
                .store(true, std::sync::atomic::Ordering::SeqCst);
            operation
                .pause
                .store(false, std::sync::atomic::Ordering::SeqCst);
            if let Some(window) = &operation.window {
                window.request_cancel(cx);
            }
            cx.notify();
        }
    }

    pub fn toggle_pause_operation(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(operation) = self.operations.get_mut(&id) {
            let paused = !operation.pause.load(std::sync::atomic::Ordering::SeqCst);
            operation
                .pause
                .store(paused, std::sync::atomic::Ordering::SeqCst);
            if let Some(window) = &operation.window {
                window.set_paused(paused, cx);
            }
            cx.notify();
        }
    }
}

// ----------------------------------------------------------------------
// Вспомогательные функции
// ----------------------------------------------------------------------

/// Строка подзаголовка окна сжатия: «файл (и ещё N) → цель».
fn compress_subtitle(sources: &[PathBuf], out: &std::path::Path) -> String {
    let first = sources
        .first()
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    let head = if sources.len() > 1 {
        format!("{} и ещё {}", first, sources.len() - 1)
    } else {
        first.to_string()
    };
    format!("{} → {}", head, out.display())
}

/// Показать ошибку системного диалога тостом (из асинхронного контекста).
async fn show_dialog_error(cx: &mut AsyncWindowContext, msg: String) {
    let _ = cx.update(|window, app| {
        if let Some(appref) = app.try_global::<AppRef>() {
            if let Some(entity) = appref.0.upgrade() {
                entity.update(app, |this, cx| {
                    this.toast_err(msg, window, cx);
                });
            }
        }
    });
}

/// Доступ к состоянию приложения из асинхронного контекста окна.
fn with_app<R>(
    cx: &mut AsyncWindowContext,
    f: impl FnOnce(&mut Entity<AuraApp>, &mut Window, &mut App) -> R,
) -> Option<R> {
    cx.update(|window, app| {
        let mut entity = app.try_global::<AppRef>()?.0.upgrade()?;
        Some(f(&mut entity, window, app))
    })
    .ok()
    .flatten()
}

/// Если все записи архива лежат внутри одной корневой папки — вернуть её имя
/// (без хвостового «/»). Архивы, созданные из папки, хранят записи как
/// «папка/файл…», и в корне такого архива видна только сама папка.
fn single_root_folder(entries: &[crate::state::ArchiveEntry]) -> Option<String> {
    let first = entries.first()?;
    let root = first
        .path
        .trim_end_matches('/')
        .split('/')
        .next()?
        .to_string();
    if root.is_empty() {
        return None;
    }
    let prefix = format!("{root}/");
    for e in entries {
        let name = e.path.trim_end_matches('/');
        if name == root {
            // запись «root» без слэша и с флагом файла — на верхнем уровне
            // есть файл с тем же именем, авто-вход не нужен
            if !e.is_dir {
                return None;
            }
        } else if !name.starts_with(&prefix) {
            return None;
        }
    }
    Some(root)
}

/// Каталог сохранения по умолчанию из настроек.
pub fn default_save_dir(settings: &Settings) -> String {
    settings
        .save_dir
        .clone()
        .or_else(|| {
            std::env::var("USERPROFILE")
                .ok()
                .map(|h| format!("{h}\\Documents"))
        })
        .unwrap_or_else(|| "C:\\Users\\Общий".to_string())
}

/// Путь вывода с исправленным расширением под выбранный формат.
/// Расширение может быть составным («tar.gz») — проверяем суффикс всего пути,
/// а не Path::extension (для «архив.tar.gz» он вернёт «gz» и всё сломает).
pub fn normalize_output_path(raw: &str, default_ext: &str) -> PathBuf {
    let mut p = PathBuf::from(raw.trim());
    if p.as_os_str().is_empty() {
        return p;
    }
    let suffix = format!(".{}", default_ext.to_lowercase());
    if !p.to_string_lossy().to_lowercase().ends_with(&suffix) {
        p.set_extension(default_ext);
    }
    p
}

/// Подтверждение перезаписи при извлечении в непустой каталог.
/// Конвертация картинки (PNG/JPG/BMP) в 32bpp BMP, base64 — для фона
/// карточек SFX-установщика (стаб рисует BMP напрямую через StretchDIBits).
pub fn sfx_image_to_bmp_b64(path: &std::path::Path) -> Result<String, String> {
    let img = image::ImageReader::open(path)
        .map_err(|e| format!("не удалось открыть: {e}"))?
        .decode()
        .map_err(|e| format!("не удалось прочитать: {e}"))?;
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width() as i32, rgba.height() as i32);
    if w == 0 || h == 0 {
        return Err("пустое изображение".into());
    }
    // BMP: BITMAPFILEHEADER (14) + BITMAPINFOHEADER (40) + пиксели bottom-up BGRA
    let row_size = (w * 4) as usize;
    let pixels_size = row_size * h as usize;
    let total = 14 + 40 + pixels_size;
    let mut out = vec![0u8; total];
    // BITMAPFILEHEADER: "BM", размер, офсет пикселей
    out[0] = b'B';
    out[1] = b'M';
    out[2..6].copy_from_slice(&(total as u32).to_le_bytes());
    out[10..14].copy_from_slice(&54u32.to_le_bytes());
    // BITMAPINFOHEADER
    out[14..18].copy_from_slice(&40u32.to_le_bytes());
    out[18..22].copy_from_slice(&w.to_le_bytes());
    out[22..26].copy_from_slice(&h.to_le_bytes()); // bottom-up (положительная высота)
    out[26..28].copy_from_slice(&1u16.to_le_bytes());
    out[28..30].copy_from_slice(&32u16.to_le_bytes());
    // пиксели: bottom-up, BGRA
    let raw = rgba.into_raw();
    for row in 0..h as usize {
        let src = (h as usize - 1 - row) * row_size;
        let dst = 54 + row * row_size;
        for col in 0..w as usize {
            let s = src + col * 4;
            let d = dst + col * 4;
            out[d] = raw[s + 2]; // B
            out[d + 1] = raw[s + 1]; // G
            out[d + 2] = raw[s]; // R
            out[d + 3] = raw[s + 3]; // A
        }
    }
    use base64::Engine;
    Ok(base64::engine::general_purpose::STANDARD.encode(out))
}

/// Раунд 58 (49): нормализация пути для карты «архив → ключ»:
/// канонический регистронезависимый ключ Windows.
fn normalize_archive_key(p: &std::path::Path) -> String {
    std::fs::canonicalize(p)
        .unwrap_or_else(|_| p.to_path_buf())
        .to_string_lossy()
        .to_lowercase()
        .replace('/', "\\")
}

#[cfg(test)]
mod browse_tests {
    use crate::browse_state::{compute_browse_view, Filter, NavHistory, SortKey};
    use auraarc_core::archives::ArchiveEntry;

    fn entry(index: u32, path: &str, is_dir: bool) -> ArchiveEntry {
        ArchiveEntry {
            index,
            path: path.to_string(),
            name: path
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(path)
                .to_string(),
            is_dir,
            size: 10,
            packed: 5,
            mtime_ft: None,
        }
    }

    #[test]
    fn nav_history_back_forward_and_truncation() {
        let mut nav = NavHistory::default();
        nav.reset(String::new());
        assert_eq!(nav.current(), "");
        assert!(!nav.can_back() && !nav.can_forward());
        nav.navigate("a".to_string());
        nav.navigate("a/b".to_string());
        assert_eq!(nav.back().as_deref(), Some("a"));
        assert_eq!(nav.back().as_deref(), Some(""));
        assert!(!nav.can_back());
        assert_eq!(nav.forward().as_deref(), Some("a"));
        // Новый переход из прошлого обрезает «будущее».
        assert_eq!(nav.back().as_deref(), Some(""));
        nav.navigate("x".to_string());
        assert!(!nav.can_forward());
        assert_eq!(nav.current(), "x");
        // Повторный переход в ту же папку — без дубля в истории.
        nav.navigate("x".to_string());
        assert_eq!(nav.back().as_deref(), Some(""));
        assert!(!nav.can_back());
    }

    #[test]
    fn view_folder_scope_and_dirs_first() {
        let entries = vec![
            entry(0, "b.txt", false),
            entry(1, "docs/", true),
            entry(2, "docs/a.txt", false),
            entry(3, "z.txt", false),
        ];
        let (vis, counts) =
            compute_browse_view(&entries, "", Filter::All, "", false, SortKey::Name, true);
        assert_eq!(vis, vec![1, 0, 3]);
        // .txt классифицируется как документы (is_doc в auraarc-ui).
        assert_eq!(counts, [4, 1, 3, 0, 0]);
    }

    #[test]
    fn view_global_search_spans_folders() {
        let entries = vec![
            entry(0, "docs/a.txt", false),
            entry(1, "a.txt", false),
            entry(2, "b.md", false),
        ];
        let (local, _) = compute_browse_view(
            &entries,
            "docs",
            Filter::All,
            "a.txt",
            false,
            SortKey::Name,
            true,
        );
        assert_eq!(local, vec![0]);
        let (global, _) = compute_browse_view(
            &entries,
            "docs",
            Filter::All,
            "a.txt",
            true,
            SortKey::Name,
            true,
        );
        assert_eq!(global, vec![1, 0]);
    }

    #[test]
    fn view_category_filter_and_counts() {
        let entries = vec![
            entry(0, "r.md", false),
            entry(1, "m.mp3", false),
            entry(2, "p.zip", false),
            entry(3, "x.bin", false),
        ];
        let (vis, counts) =
            compute_browse_view(&entries, "", Filter::Docs, "", false, SortKey::Name, true);
        assert_eq!(vis, vec![0]);
        assert_eq!(counts, [4, 0, 1, 1, 1]);
    }

    #[test]
    fn view_category_filter_spans_whole_archive() {
        // Жалоба пользователя: фильтр искал только в текущей папке, хотя
        // счётчики сайдбара — по всему архиву. Категория ≠ All обязана
        // игнорировать и папку, и локальный режим поиска.
        let entries = vec![
            entry(0, "docs/a.md", false),
            entry(1, "b.md", false),
            entry(2, "docs/c.mp3", false),
            entry(3, "docs/plain.bin", false),
        ];
        let (vis, counts) = compute_browse_view(
            &entries,
            "docs",
            Filter::Docs,
            "",
            false,
            SortKey::Name,
            true,
        );
        // сортировка по полному пути: "b.md" < "docs/a.md"
        assert_eq!(vis, vec![1, 0]);
        assert_eq!(counts, [4, 0, 2, 1, 0]);

        // тот же охват — при локальном поисковом тексте (фильтр шире папки)
        let (vis2, _) = compute_browse_view(
            &entries,
            "docs",
            Filter::Docs,
            "b.md",
            false,
            SortKey::Name,
            true,
        );
        assert_eq!(vis2, vec![1]);
    }

    /// Раунд 59 (10.4a, дополнение): свойства файла из готового .aura
    /// (путь записи внутри архива) превращаются в ярлык на рабочем столе
    /// и запуск после установки с относительным путём payload.
    #[test]
    fn sfx_apply_properties_builds_shortcut_and_run() {
        use super::{sfx_apply_file_properties, SfxFileProperties};
        let props = SfxFileProperties {
            run_after_install: true,
            desktop_shortcut: true,
            startmenu_shortcut: false,
            shortcut_name: String::new(),
            arguments: "--fast".to_string(),
        };
        let mut run = Vec::new();
        let mut shortcuts = Vec::new();
        sfx_apply_file_properties(&props, "bin\\app.exe", "", &mut run, &mut shortcuts);
        assert_eq!(run, vec!["\"%TARGET%\\bin\\app.exe\" --fast".to_string()]);
        assert_eq!(shortcuts.len(), 1);
        assert_eq!(shortcuts[0].loc, "desktop");
        assert_eq!(shortcuts[0].name, "app");
        assert_eq!(shortcuts[0].target, "%TARGET%\\bin\\app.exe");
        assert_eq!(shortcuts[0].args, "--fast");

        // без флагов — ничего не добавляется
        let mut run2 = Vec::new();
        let mut shortcuts2 = Vec::new();
        sfx_apply_file_properties(
            &SfxFileProperties::default(),
            "readme.txt",
            "",
            &mut run2,
            &mut shortcuts2,
        );
        assert!(run2.is_empty() && shortcuts2.is_empty());
    }
}


