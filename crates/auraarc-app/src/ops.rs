//! Фоновые операции с архивами (потоки + события для UI).
//! aura-arc не предоставляет встроенный прогресс, поэтому используется
//! глобальный хук `aura_arc::progress`: экстракторы и архиваторы сообщают
//! о каждой записи, а операции пересылают это в UI событием Progress.

use crate::cliwin::LockRecover;
use auraarc_core::archives::CompressOptions;
use auraarc_core::sfx::{build_installer, SfxConfig};
use auraarc_core::signer::Signer;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Промежуточный отчёт о ходе операции.
#[derive(Clone)]
pub struct ProgressMsg {
    /// Этап («Извлечение», «Упаковка», «Подготовка», «Сборка»).
    pub stage: String,
    /// Текущий файл (имя записи).
    pub file: String,
    /// Сколько записей обработано.
    pub index: u64,
    /// Суммарный объём завершённых записей, байт.
    pub bytes_done: u64,
    /// Полный размер текущей записи, если известен.
    pub file_size: Option<u64>,
    /// Фактически обработанные байты текущей записи.
    pub file_bytes_done: u64,
    /// Запись завершена (done=true) — только начатые записи имеют
    /// частичный размер для внутрифайловой интерполяции (раунд 52).
    pub done: bool,
    /// Общий объём (байт), если удалось посчитать заранее.
    pub bytes_total: Option<u64>,
    /// Число записей, если известно.
    pub entries_total: Option<u64>,
}

pub enum OpEvent {
    Done(Result<String, String>),
    Progress(ProgressMsg),
}

pub type CancelToken = Arc<std::sync::atomic::AtomicBool>;
pub type PauseToken = Arc<std::sync::atomic::AtomicBool>;

pub struct OpHandle {
    pub rx: mpsc::Receiver<OpEvent>,
    /// Слот политики чистки при отмене (заполняется воркером перед работой).
    pub cleanup: crate::cliwin::CancelSlot,
    /// Отдельный для этой операции токен отмены.
    pub cancel: CancelToken,
    /// Пауза конкретной операции (отдельно для параллельных окон).
    pub pause: PauseToken,
}

pub(crate) fn spawn_job<F>(job: F) -> OpHandle
where
    F: FnOnce(&mpsc::Sender<OpEvent>, &crate::cliwin::CancelSlot, &CancelToken, &PauseToken)
        + Send
        + 'static,
{
    let (tx, rx) = mpsc::channel::<OpEvent>();
    let cleanup = crate::cliwin::new_cancel_slot();
    let slot = cleanup.clone();
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_job = cancel.clone();
    let pause = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let pause_job = pause.clone();
    std::thread::spawn(move || job(&tx, &slot, &cancel_job, &pause_job));
    OpHandle {
        rx,
        cleanup,
        cancel,
        pause,
    }
}

// ---------------------------------------------------------------------------
// Прогресс: хук aura-arc → события канала
// ---------------------------------------------------------------------------

pub(crate) struct ProgressGuard {
    _scope: aura_arc::progress::ProgressScope,
}

/// Установить независимую для текущего потока сессию прогресса.
/// Параллельные операции получают собственные обработчики и счётчики.
pub(crate) fn install_progress(
    tx: mpsc::Sender<OpEvent>,
    _stage: &'static str,
    bytes_total: Option<u64>,
    entries_total: Option<u64>,
    cancel: &CancelToken,
    pause: &PauseToken,
) -> ProgressGuard {
    install_progress_journal(tx, _stage, bytes_total, entries_total, cancel, pause, None)
}

/// Раунд 58 (43): аудит A-1 — как install_progress, но с журналом записей
/// операции (имена записей из обработчика прогресса) для очистки отмены
/// извлечения: удаляются только созданные НАМИ, не файлы параллельных
/// операций.
pub(crate) type ExtractJournal = Arc<Mutex<std::collections::HashSet<String>>>;
pub(crate) fn install_progress_journal(
    tx: mpsc::Sender<OpEvent>,
    _stage: &'static str,
    bytes_total: Option<u64>,
    entries_total: Option<u64>,
    cancel: &CancelToken,
    pause: &PauseToken,
    journal: Option<ExtractJournal>,
) -> ProgressGuard {
    let last = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(1)));
    // Дедуп журнала по соседнему файлу: колбэки идут на каждый чанк,
    // а запись меняется раз на файл (при параллельной распаковке соседний
    // дедуп всё равно корректен — повторная вставка в HashSet идемпотентна).
    let last_journal_file = Arc::new(Mutex::new(String::new()));
    // Этап — смысловое событие: «Упаковка» → «Запись архива» → «Сброс на
    // диск». Если смену этапа съест коалесинг, UI останется на старом этапе
    // на всю тихую финальную фазу и будет выглядеть зависшим.
    let last_stage = Arc::new(Mutex::new(String::new()));
    let cancel = cancel.clone();
    let pause = pause.clone();
    let cancel_check: aura_arc::progress::CancelCheck = Arc::new(move || {
        while pause.load(std::sync::atomic::Ordering::SeqCst) {
            if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(80));
        }
        cancel.load(std::sync::atomic::Ordering::SeqCst)
    });
    // Раунд 58 (46): аудит A-3 — отмена в обработчике больше НЕ паника:
    // читатели прерываются сами через cancel_check сессии (io::Error),
    // ядро .aura — через ProgressReporter::is_cancelled. Паника из
    // колбэка, вызванного в worker-потоке пула сжатия, выходила за
    // границу scoped-потока и роняла процесс.
    let handler: aura_arc::progress::ProgressHandler = Arc::new(move |info| {
        // Раунд 58 (43): журналируем имя записи для очистки отмены
        if let Some(j) = &journal {
            if !info.file.is_empty() {
                let mut lastf = last_journal_file.lock_recover();
                if *lastf != info.file {
                    *lastf = info.file.clone();
                    j.lock_recover().insert(info.file.replace('/', "\\"));
                }
            }
        }
        // Коалесинг UI-событий: прогресс уходит не чаще ~10 Гц, даже если
        // записей десятки тысяч (info.done на каждый файл перегружал канал).
        // Журнал выше обновляется на каждую запись, а финальное состояние
        // операции UI получает гарантированно через OpEvent::Done.
        let mut send = false;
        if let Ok(mut last_sent) = last.lock() {
            if last_sent.elapsed() >= Duration::from_millis(100) {
                *last_sent = Instant::now();
                send = true;
            }
        }
        if let Ok(mut stage) = last_stage.lock() {
            if *stage != info.stage {
                *stage = info.stage.clone();
                send = true;
            }
        }
        if send {
            let _ = tx.send(OpEvent::Progress(ProgressMsg {
                stage: info.stage.clone(),
                file: info.file.clone(),
                index: info.index,
                bytes_done: info.bytes_done,
                file_size: info.file_size,
                file_bytes_done: info.file_bytes_done,
                done: info.done,
                bytes_total,
                entries_total,
            }));
        }
    });
    let session =
        aura_arc::progress::ProgressSession::with_cancel_check(handler, Some(cancel_check));
    ProgressGuard {
        _scope: session.enter(),
    }
}

/// Суммарный объём источников: (байты, число файлов). Каталоги — рекурсивно.
/// Точка повторной обработки (junction/symlink)? Обход по таким путям
/// бесконечен на циклах (junction C:\loop → C:\).
pub(crate) fn is_reparse(p: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        std::fs::symlink_metadata(p)
            .map(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        std::fs::symlink_metadata(p)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
    }
}

pub(crate) fn source_totals(
    files: &[PathBuf],
    cancel: &CancelToken,
    pause: &PauseToken,
) -> Result<(u64, u64), String> {
    fn walk(
        p: &Path,
        bytes: &mut u64,
        count: &mut u64,
        depth: u32,
        cancel: &CancelToken,
        pause: &PauseToken,
    ) -> Result<(), String> {
        check_cancel_pause(cancel, pause)?;
        // Раунд 58 (77), стресс-тест: счётчик должен совпадать с тем, что
        // репортит упаковка (collect_entries считает файлы И каталоги,
        // ссылки/точки повторной обработки пропускает) — иначе «109/109»
        // замирало, пока обработка продолжалась.
        // reparse-точки не разворачиваем + ограничение глубины — защита от
        // вечного обхода на junction-циклах
        if p.is_dir() && !is_reparse(p) && depth < 64 {
            *count += 1; // каталог — тоже запись .aura
            if let Ok(rd) = std::fs::read_dir(p) {
                for entry in rd.flatten() {
                    check_cancel_pause(cancel, pause)?;
                    walk(&entry.path(), bytes, count, depth + 1, cancel, pause)?;
                }
            }
        } else if is_reparse(p) {
            // ссылки упаковка пропускает — не считаем
        } else if let Ok(metadata) = std::fs::metadata(p) {
            *bytes += metadata.len();
            *count += 1;
        }
        Ok(())
    }
    let mut bytes = 0;
    let mut count = 0;
    for file in files {
        walk(file, &mut bytes, &mut count, 0, cancel, pause)?;
    }
    Ok((bytes, count))
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        if !matches!(component, std::path::Component::CurDir) {
            normalized.push(component.as_os_str());
        }
    }
    if normalized.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        normalized
    }
}

/// Unique sibling path for an intermediate/backup output. Preserving the
/// requested extension keeps format sniffers and native archive writers happy.
pub(crate) fn unique_sibling_path(target: &Path, role: &str, extension: Option<&str>) -> PathBuf {
    use std::ffi::{OsStr, OsString};
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let parent = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let base = target.file_name().unwrap_or(OsStr::new("archive"));
    loop {
        let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut name = OsString::from(base);
        name.push(format!(".{role}.{}.{}", std::process::id(), sequence));
        if let Some(extension) = extension.filter(|extension| !extension.is_empty()) {
            name.push(".");
            name.push(extension);
        }
        let candidate = normalize_path(&parent.join(name));
        if std::fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
    }
}

/// Atomic, rollback-capable replacement of a set of sibling files. The old
/// versions remain in unique backups until the caller confirms the operation
/// was not cancelled; `CancelCleanup::ReplaceFiles` can restore mid-commit.
pub(crate) fn commit_file_set(
    slot: &crate::cliwin::CancelSlot,
    temporary: Vec<PathBuf>,
    writes: &[(PathBuf, PathBuf)],
    retire: &[PathBuf],
) -> Result<Vec<crate::cliwin::FileReplacement>, String> {
    let mut targets = Vec::new();
    for target in retire.iter().chain(writes.iter().map(|(_, target)| target)) {
        let target = normalize_path(target);
        if !targets.contains(&target) {
            targets.push(target);
        }
    }

    let mut replacements = Vec::with_capacity(targets.len());
    for target in targets {
        let had_original = match std::fs::symlink_metadata(&target) {
            Ok(metadata) if metadata.file_type().is_dir() => {
                return Err(format!(
                    "Путь назначения является каталогом: {}",
                    target.display()
                ));
            }
            Ok(_) => true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                return Err(format!(
                    "Не удалось проверить {}: {error}",
                    target.display()
                ));
            }
        };
        replacements.push(crate::cliwin::FileReplacement {
            backup: unique_sibling_path(&target, "backup", None),
            target,
            had_original,
        });
    }

    *slot.lock_recover() = crate::cliwin::CancelCleanup::ReplaceFiles {
        temporary: temporary.clone(),
        replacements: replacements.clone(),
    };

    // Move every existing output aside before installing the new set. This
    // also preserves stale high-numbered volumes until the new set is complete.
    for replacement in replacements
        .iter()
        .filter(|replacement| replacement.had_original)
    {
        if let Err(error) = std::fs::rename(&replacement.target, &replacement.backup) {
            crate::cliwin::run_slot_cleanup(slot);
            return Err(format!(
                "Не удалось сохранить прежний файл {}: {error}",
                replacement.target.display()
            ));
        }
    }
    for (source, target) in writes {
        if let Err(error) = std::fs::rename(source, target) {
            crate::cliwin::run_slot_cleanup(slot);
            return Err(format!(
                "Не удалось установить {}: {error}",
                target.display()
            ));
        }
    }
    Ok(replacements)
}

/// Volume filenames emitted by aura-arc for a given base output.
pub(crate) fn volume_output_path(base: &Path, index: u32) -> PathBuf {
    let stem = if base.extension().and_then(|extension| extension.to_str()) == Some("aura") {
        base.with_extension("")
    } else {
        base.to_path_buf()
    };
    normalize_path(&auraarc_core::volumes::volume_path(&stem, index))
}

/// Find every existing volume belonging to `base`, including non-contiguous
/// leftovers from an older, larger set.
pub(crate) fn existing_volume_paths(base: &Path) -> Vec<PathBuf> {
    let parent = base
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let expected = if base.extension().and_then(|extension| extension.to_str()) == Some("aura") {
        base.to_path_buf()
    } else {
        let mut name = base.file_name().unwrap_or_default().to_os_string();
        name.push(".aura");
        parent.join(name)
    };
    let expected = normalize_path(&expected);
    let mut found = std::fs::read_dir(parent)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = normalize_path(&entry.path());
            let (stem, index) = auraarc_core::volumes::parse_volume_name(&path)?;
            (normalize_path(&stem) == expected).then_some((index, path))
        })
        .collect::<Vec<_>>();
    found.sort_by_key(|(index, _)| *index);
    found.into_iter().map(|(_, path)| path).collect()
}

// ---------------------------------------------------------------------------
// Операции
// ---------------------------------------------------------------------------

/// Выполнить работу с учётом отмены: паника отмены перехватывается, после
/// развёртывания чистка выполняется повторно (воркер мог успеть создать
/// файлы после первой чистки в потоке окна).
pub(crate) fn run_tracked<F>(
    cancel: &CancelToken,
    slot: &crate::cliwin::CancelSlot,
    work: F,
) -> Result<String, String>
where
    F: FnOnce() -> Result<String, String>,
{
    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
        crate::cliwin::run_slot_cleanup(slot);
        return Ok("Операция отменена".into());
    }
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
        crate::cliwin::run_slot_cleanup(slot);
        return Ok("Операция отменена".into());
    }
    match res {
        Ok(result) => result,
        Err(_) => {
            crate::cliwin::run_slot_cleanup(slot);
            Err("Фоновая операция завершилась аварийно".into())
        }
    }
}

fn check_cancel_pause(cancel: &CancelToken, pause: &PauseToken) -> Result<(), String> {
    while pause.load(std::sync::atomic::Ordering::SeqCst) {
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("Операция отменена".into());
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
        Err("Операция отменена".into())
    } else {
        Ok(())
    }
}

/// Раунд 58 (44): аудит K-9 — сборка установщика БЕЗ удержания архива в
/// памяти: стаб + потоковый архив из файла + конфиг + трейлер, прогресс и
/// отмена по блокам (аналог прежней write_output_with_progress (удалена — единственный её вызов перешёл на потоковую сборку)).
fn write_installer_stream_with_progress(
    tx: &mpsc::Sender<OpEvent>,
    path: &Path,
    display_path: &Path,
    stub: &[u8],
    archive_path: &Path,
    archive_len: u64,
    cfg: &auraarc_core::sfx::SfxConfig,
    cancel: &CancelToken,
    pause: &PauseToken,
) -> Result<(), String> {
    use std::io::{Read, Write};
    let name = display_path.to_string_lossy().to_string();
    let cfg_text = cfg.serialize().into_bytes();
    let total = stub.len() as u64
        + archive_len
        + cfg_text.len() as u64
        + auraarc_core::sfx::TRAILER_SIZE as u64;
    let mut output = std::fs::File::create(path)
        .map_err(|error| format!("Не удалось создать {}: {error}", path.display()))?;
    let mut archive = std::fs::File::open(archive_path)
        .map_err(|error| format!("{}: {error}", archive_path.display()))?;
    let mut offset = 0u64;
    let mut last_reported = Instant::now() - Duration::from_secs(1);
    let mut report = |offset: u64, done: bool| {
        if last_reported.elapsed() >= Duration::from_millis(100) || done {
            last_reported = Instant::now();
            let _ = tx.send(OpEvent::Progress(ProgressMsg {
                stage: "Сборка".into(),
                file: name.clone(),
                index: u64::from(done),
                bytes_done: if done { total } else { 0 },
                file_size: Some(total),
                file_bytes_done: offset,
                done,
                bytes_total: Some(total),
                entries_total: Some(1),
            }));
        }
    };
    let mut write_report = |chunk: &[u8], offset: &mut u64| -> Result<(), String> {
        output
            .write_all(chunk)
            .map_err(|error| format!("Не удалось записать {}: {error}", path.display()))?;
        *offset += chunk.len() as u64;
        report(*offset, false);
        Ok(())
    };
    check_cancel_pause(cancel, pause)?;
    write_report(stub, &mut offset)?;
    // dll не встраивается (None): crc32_feed на пустом срезе корректен
    let mut crc_state = auraarc_core::sfx::crc32_begin();
    let mut buf = vec![0u8; 1024 * 1024];
    let mut copied = 0u64;
    while copied < archive_len {
        check_cancel_pause(cancel, pause)?;
        let want = buf.len().min((archive_len - copied) as usize);
        archive
            .read_exact(&mut buf[..want])
            .map_err(|error| format!("{}: {error}", archive_path.display()))?;
        write_report(&buf[..want], &mut offset)?;
        auraarc_core::sfx::crc32_feed(&mut crc_state, &buf[..want]);
        copied += want as u64;
    }
    write_report(&cfg_text, &mut offset)?;
    auraarc_core::sfx::crc32_feed(&mut crc_state, &cfg_text);
    let flags = 0u32; // dll не встраивается
    let trailer = auraarc_core::sfx::Trailer {
        dll_offset: 0,
        dll_len: 0,
        arc_offset: stub.len() as u64,
        arc_len: archive_len,
        cfg_offset: stub.len() as u64 + archive_len,
        cfg_len: cfg_text.len() as u64,
        flags,
        crc32: auraarc_core::sfx::crc32_finish(crc_state),
        sig_len: 0,
    };
    check_cancel_pause(cancel, pause)?;
    write_report(&trailer.to_bytes(), &mut offset)?;
    output.flush().map_err(|error| error.to_string())?;
    output.sync_all().map_err(|error| error.to_string())?;
    drop(output);
    report(total, true);
    Ok(())
}

/// Тоталы прогресса из уже загруженного листинга (без повторного парса).
fn totals_of(entries: &[auraarc_core::archives::ArchiveEntry]) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    for e in entries {
        if !e.is_dir {
            bytes += e.size;
            files += 1;
        }
    }
    (bytes, files)
}

fn target_rel(p: &str, flat: bool) -> PathBuf {
    let pb = PathBuf::from(p);
    if flat {
        pb.file_name().map(PathBuf::from).unwrap_or(pb)
    } else {
        pb
    }
}

/// Целевые пути извлечения относительно каталога назначения. Выбранная
/// папка разворачивается на всех потомков из листинга: в плоском режиме —
/// под листом папки, иначе — по полному пути архива. Потомки нужны и для
/// `keep` (предсуществующие файлы под папкой не должны удаляться при
/// отмене), и для области очистки.
fn extract_targets(
    entries: &[auraarc_core::archives::ArchiveEntry],
    selected: Option<&[u32]>,
    flat: bool,
) -> Vec<PathBuf> {
    fn norm_path(p: &Path) -> PathBuf {
        let mut out = PathBuf::new();
        for c in p.components() {
            out.push(c.as_os_str());
        }
        out
    }
    let norm_slash = |s: &str| s.replace('\\', "/");
    let mut out: Vec<PathBuf> = Vec::new();
    match selected {
        None => {
            for e in entries {
                out.push(norm_path(&target_rel(&e.path, flat)));
            }
        }
        Some(idx) => {
            for &i in idx {
                let Some(e) = entries.get(i as usize) else {
                    continue;
                };
                out.push(norm_path(&target_rel(&e.path, flat)));
                if !e.is_dir {
                    continue;
                }
                let dir_path = norm_slash(&e.path);
                let prefix = format!("{}/", dir_path.trim_end_matches('/'));
                let leaf = Path::new(dir_path.trim_end_matches('/'))
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_default();
                for o in entries {
                    let op = norm_slash(&o.path);
                    let Some(under) = op.strip_prefix(&prefix) else {
                        continue;
                    };
                    if under.is_empty() {
                        continue;
                    }
                    if flat {
                        out.push(norm_path(&Path::new(&leaf).join(under)));
                    } else {
                        out.push(norm_path(&target_rel(&o.path, flat)));
                    }
                }
            }
        }
    }
    out
}

/// `keep` и `targets` для Dest-очистки из листинга: один парс даёт и тоталы,
/// и целевые пути (статы только по ним), вместо обхода всего дерева
/// назначения. Листинг не прочитался — прежний фолбэк полным снапшотом
/// (целей тогда нет — журнальный режим).
fn extract_keep(
    dir: &Path,
    entries: &Option<Vec<auraarc_core::archives::ArchiveEntry>>,
    selected: Option<&[u32]>,
    flat: bool,
) -> (
    Arc<std::collections::HashSet<PathBuf>>,
    Arc<std::collections::HashSet<PathBuf>>,
) {
    let Some(entries) = entries else {
        return (
            Arc::new(crate::cliwin::snapshot_dest(dir)),
            Arc::new(std::collections::HashSet::new()),
        );
    };
    let targets: Vec<PathBuf> = extract_targets(entries, selected, flat);
    let keep = crate::cliwin::dest_keep(dir, &targets);
    let target_set: std::collections::HashSet<PathBuf> = targets.into_iter().collect();
    (Arc::new(keep), Arc::new(target_set))
}

fn run_extract_job(
    tx: &mpsc::Sender<OpEvent>,
    slot: &crate::cliwin::CancelSlot,
    cancel: &CancelToken,
    pause: &PauseToken,
    path: PathBuf,
    dir: PathBuf,
    password: Option<String>,
    done_text: String,
) {
    // общий объём для процентов и целевые пути для keep — один парс листинга
    let entries =
        auraarc_core::archives::list_entries_with_password(&path, password.as_deref()).ok();
    let totals = entries.as_ref().map(|es| totals_of(es));
    // Раунд 58 (43): аудит A-1 — журнал записей операции для очистки отмены
    let journal: ExtractJournal = Arc::new(Mutex::new(std::collections::HashSet::new()));
    let _guard = install_progress_journal(
        tx.clone(),
        "Извлечение",
        totals.map(|t| t.0),
        totals.map(|t| t.1),
        cancel,
        pause,
        Some(journal.clone()),
    );
    // политика отмены: keep/targets по листингу — удаляем только созданное
    let (keep, targets) = extract_keep(&dir, &entries, None, false);
    *slot.lock_recover() = crate::cliwin::CancelCleanup::Dest {
        dir: dir.clone(),
        keep,
        targets,
        journal,
    };
    let res = run_tracked(cancel, slot, || {
        match password {
            Some(p) => auraarc_core::archives::extract_with_password(&path, &dir, Some(&p)),
            None => auraarc_core::archives::extract(&path, &dir),
        }
        .map(|_| done_text.clone())
    });
    let _ = tx.send(OpEvent::Done(res));
}

/// Извлечение всего архива в каталог.
/// Раунд 58 (39): извлечение .aura с ML-KEM-ключом (полный архив).
pub fn run_extract_secret(
    path: PathBuf,
    dir: PathBuf,
    sk: auraarc_core::kem::MlKemSecretKey,
) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| {
        // Листинг с секретом: запечатанный .aura без ключа не читается,
        // прежний list_totals(None) давал прогресс без процентов.
        let entries = auraarc_core::archives::list_entries_with_secret(
            &path,
            Some(&auraarc_core::aura::AuraSecret::MlKem(sk.clone())),
        )
        .ok();
        let totals = entries.as_ref().map(|es| totals_of(es));
        // Раунд 58 (43): аудит A-1 — журнал записей операции для очистки
        // отмены (как в run_extract_job).
        let journal: ExtractJournal = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let _guard = install_progress_journal(
            tx.clone(),
            "Извлечение",
            totals.map(|t| t.0),
            totals.map(|t| t.1),
            cancel,
            pause,
            Some(journal.clone()),
        );
        let (keep, targets) = extract_keep(&dir, &entries, None, false);
        *slot.lock_recover() = crate::cliwin::CancelCleanup::Dest {
            dir: dir.clone(),
            keep,
            targets,
            journal,
        };
        let res = run_tracked(cancel, slot, || {
            auraarc_core::archives::extract_with_secret(&path, &dir, &sk)
                .map(|_| "Готово".to_string())
        });
        let _ = tx.send(OpEvent::Done(res));
    })
}

/// Извлечение выбранных записей с ML-KEM-ключом (плоский/полный).
pub fn run_extract_selected_secret_ex(
    path: PathBuf,
    dir: PathBuf,
    indices: Vec<u32>,
    sk: auraarc_core::kem::MlKemSecretKey,
    flat: bool,
    overwrite: bool,
) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| {
        let entries = auraarc_core::archives::list_entries_with_secret(
            &path,
            Some(&auraarc_core::aura::AuraSecret::MlKem(sk.clone())),
        )
        .ok();
        let totals = entries.as_ref().map(|es| totals_of(es));
        // Раунд 58 (43): аудит A-1 — журнал записей операции
        let journal: ExtractJournal = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let _guard = install_progress_journal(
            tx.clone(),
            "Извлечение",
            totals.map(|t| t.0),
            totals.map(|t| t.1),
            cancel,
            pause,
            Some(journal.clone()),
        );
        let n = indices.len();
        let (keep, targets) = extract_keep(&dir, &entries, Some(&indices), flat);
        *slot.lock_recover() = crate::cliwin::CancelCleanup::Dest {
            dir: dir.clone(),
            keep,
            targets,
            journal,
        };
        let res = run_tracked(cancel, slot, || {
            if flat {
                auraarc_core::archives::extract_selected_flat_with_secret(
                    &path, &dir, &indices, &sk, overwrite,
                )
            } else {
                auraarc_core::archives::extract_selected_with_secret(&path, &dir, &indices, &sk)
            }
            .map(|_| format!("Извлечено записей: {} → {}", n, dir.display()))
        });
        let _ = tx.send(OpEvent::Done(res));
    })
}

/// Проверка целостности .aura с ML-KEM-ключом.
pub fn run_test_secret(path: PathBuf, sk: auraarc_core::kem::MlKemSecretKey) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| {
        let totals = auraarc_core::archives::list_totals(&path, None);
        let _guard = install_progress(
            tx.clone(),
            "Проверка",
            totals.map(|t| t.0),
            totals.map(|t| t.1),
            cancel,
            pause,
        );
        let res = run_tracked(cancel, slot, || {
            auraarc_core::archives::test_with_secret(&path, &sk)
                .map(|_| "Целостность подтверждена".to_string())
        });
        let _ = tx.send(OpEvent::Done(res));
    })
}

pub fn run_extract(path: PathBuf, dir: PathBuf) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| {
        run_extract_job(
            tx,
            slot,
            cancel,
            pause,
            path,
            dir,
            None,
            "Готово".to_string(),
        );
    })
}

/// Извлечение с паролем.
pub fn run_extract_pw(path: PathBuf, dir: PathBuf, password: String) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| {
        run_extract_job(
            tx,
            slot,
            cancel,
            pause,
            path,
            dir,
            Some(password),
            "Готово".to_string(),
        );
    })
}

/// Извлечение выбранных записей: с паролем, без структуры папок и с режимом
/// замены (overwrite — «Заменить всё» в диалоге конфликта).
pub fn run_extract_selected_ex(
    path: PathBuf,
    dir: PathBuf,
    indices: Vec<u32>,
    password: Option<String>,
    flat: bool,
    overwrite: bool,
) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| {
        let entries =
            auraarc_core::archives::list_entries_with_password(&path, password.as_deref()).ok();
        let totals = entries.as_ref().map(|es| totals_of(es));
        // Раунд 58 (43): аудит A-1 — журнал записей операции
        let journal: ExtractJournal = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let _guard = install_progress_journal(
            tx.clone(),
            "Извлечение",
            totals.map(|t| t.0),
            totals.map(|t| t.1),
            cancel,
            pause,
            Some(journal.clone()),
        );
        let n = indices.len();
        // политика отмены: keep по целевым путям листинга — удаляем только созданное
        let (keep, targets) = extract_keep(&dir, &entries, Some(&indices), flat);
        *slot.lock_recover() = crate::cliwin::CancelCleanup::Dest {
            dir: dir.clone(),
            keep,
            targets,
            journal,
        };
        let res = run_tracked(cancel, slot, || {
            match (&password, flat) {
                (None, false) => auraarc_core::archives::extract_selected(&path, &dir, &indices),
                (None, true) => auraarc_core::archives::extract_selected_flat_ex(
                    &path, &dir, &indices, None, overwrite,
                ),
                (Some(p), false) => auraarc_core::archives::extract_selected_with_password(
                    &path,
                    &dir,
                    &indices,
                    Some(p),
                ),
                (Some(p), true) => auraarc_core::archives::extract_selected_flat_ex(
                    &path,
                    &dir,
                    &indices,
                    Some(p),
                    overwrite,
                ),
            }
            .map(|_| format!("Извлечено записей: {} → {}", n, dir.display()))
        });
        let _ = tx.send(OpEvent::Done(res));
    })
}

/// Извлечение «рядом с номером»: существующие файлы не трогаются, новые
/// получают «имя (2).ext» (для плоского режима — тот же дедуп по корню).
/// Раунд 58 (42): обёртка без ключа оставлена для совместимости внешних
/// вызовов; внутри всегда идёт через _ex (ML-KEM-ключ из кэша не нужен).
#[allow(dead_code)]
pub fn run_extract_rename(
    path: PathBuf,
    dir: PathBuf,
    indices: Vec<u32>,
    password: Option<String>,
    flat: bool,
) -> OpHandle {
    run_extract_rename_ex(path, dir, indices, password, flat, None)
}

/// Раунд 58 (39): извлечение-рядом с ML-KEM-ключом (KEM-архив .aura).
pub fn run_extract_rename_ex(
    path: PathBuf,
    dir: PathBuf,
    indices: Vec<u32>,
    password: Option<String>,
    flat: bool,
    kem_key: Option<auraarc_core::kem::MlKemSecretKey>,
) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| {
        let entries = match &kem_key {
            Some(sk) => auraarc_core::archives::list_entries_with_secret(
                &path,
                Some(&auraarc_core::aura::AuraSecret::MlKem(sk.clone())),
            )
            .ok(),
            None => {
                auraarc_core::archives::list_entries_with_password(&path, password.as_deref()).ok()
            }
        };
        let totals = entries.as_ref().map(|es| totals_of(es));
        // Раунд 58 (43): аудит A-1 — журнал записей операции
        let journal: ExtractJournal = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let _guard = install_progress_journal(
            tx.clone(),
            "Извлечение",
            totals.map(|t| t.0),
            totals.map(|t| t.1),
            cancel,
            pause,
            Some(journal.clone()),
        );
        let n = indices.len();
        // политика отмены: keep по целевым путям листинга — удаляем только созданное
        let (keep, targets) = extract_keep(&dir, &entries, Some(&indices), flat);
        *slot.lock_recover() = crate::cliwin::CancelCleanup::Dest {
            dir: dir.clone(),
            keep,
            targets,
            journal,
        };
        let res = run_tracked(cancel, slot, || {
            // Раунд 58 (39): KEM-ключ перекрывает пароль (только .aura)
            if let Some(sk) = &kem_key {
                return if flat {
                    auraarc_core::archives::extract_selected_flat_with_secret(
                        &path, &dir, &indices, sk, false,
                    )
                } else {
                    auraarc_core::archives::extract_selected_with_secret(&path, &dir, &indices, sk)
                }
                .map(|_| format!("Извлечено записей: {} → {}", n, dir.display()));
            }
            match (&password, flat) {
                (None, true) | (Some(_), true) => auraarc_core::archives::extract_selected_flat_ex(
                    &path,
                    &dir,
                    &indices,
                    password.as_deref(),
                    false,
                ),
                (None, false) => {
                    auraarc_core::archives::extract_selected_dedup(&path, &dir, &indices)
                }
                (Some(_), false) => auraarc_core::archives::extract_selected_dedup_with_password(
                    &path,
                    &dir,
                    &indices,
                    password.as_deref(),
                ),
            }
            .map(|_| format!("Извлечено записей: {} → {}", n, dir.display()))
        });
        let _ = tx.send(OpEvent::Done(res));
    })
}

fn run_test_job(
    tx: &mpsc::Sender<OpEvent>,
    slot: &crate::cliwin::CancelSlot,
    cancel: &CancelToken,
    pause: &PauseToken,
    path: PathBuf,
    password: Option<String>,
) {
    let totals = auraarc_core::archives::list_totals(&path, password.as_deref());
    let _guard = install_progress(
        tx.clone(),
        "Проверка",
        totals.map(|t| t.0),
        totals.map(|t| t.1),
        cancel,
        pause,
    );
    // проверка идёт во временный каталог tempfile (самочистится при панике)
    let res = run_tracked(cancel, slot, || {
        match password {
            Some(p) => auraarc_core::archives::test_archive_with_password(&path, Some(&p)),
            None => auraarc_core::archives::test_archive(&path),
        }
        .map(|_| "Тест пройден: ошибок нет".to_string())
    });
    let _ = tx.send(OpEvent::Done(res));
}

pub fn run_test(path: PathBuf) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| run_test_job(tx, slot, cancel, pause, path, None))
}

/// Раунд 58 (41): GC tombstones — перепаковка архива без удалённых записей.
fn run_gc_job(
    tx: &mpsc::Sender<OpEvent>,
    slot: &crate::cliwin::CancelSlot,
    cancel: &CancelToken,
    pause: &PauseToken,
    path: PathBuf,
    secret: Option<auraarc_core::aura::AuraSecret>,
) {
    let _guard = install_progress(tx.clone(), "Сжатие (GC)", None, None, cancel, pause);
    let res = run_tracked(cancel, slot, || {
        auraarc_core::aura::gc_aura_secret(
            &path,
            &path,
            6,
            secret.as_ref(),
            auraarc_core::archives::CompressMethod::Hybr,
        )
        .map(|(new_b, old_b)| {
            format!(
                "Сжато: {} → {}",
                auraarc_ui::fmt::fmt_size(old_b),
                auraarc_ui::fmt::fmt_size(new_b)
            )
        })
    });
    let _ = tx.send(OpEvent::Done(res));
}

/// GC без секрета (незашифрованный архив).
pub fn run_gc(path: PathBuf) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| run_gc_job(tx, slot, cancel, pause, path, None))
}

/// GC с паролем.
pub fn run_gc_pw(path: PathBuf, password: String) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| {
        run_gc_job(
            tx,
            slot,
            cancel,
            pause,
            path,
            Some(auraarc_core::aura::AuraSecret::Password(password)),
        )
    })
}

/// GC с ML-KEM-ключом.
pub fn run_gc_secret(path: PathBuf, sk: auraarc_core::kem::MlKemSecretKey) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| {
        run_gc_job(
            tx,
            slot,
            cancel,
            pause,
            path,
            Some(auraarc_core::aura::AuraSecret::MlKem(sk)),
        )
    })
}

/// Проверка целостности с паролем.
pub fn run_test_pw(path: PathBuf, password: String) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| {
        run_test_job(tx, slot, cancel, pause, path, Some(password))
    })
}

pub fn run_compress(files: Vec<PathBuf>, out: PathBuf, opts: CompressOptions) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| {
        let (bytes, count) = match source_totals(&files, cancel, pause) {
            Ok(totals) => totals,
            Err(error) => {
                let result = if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                    Ok("Операция отменена".into())
                } else {
                    Err(error)
                };
                let _ = tx.send(OpEvent::Done(result));
                return;
            }
        };
        let _guard = install_progress(
            tx.clone(),
            "Упаковка",
            Some(bytes),
            Some(count),
            cancel,
            pause,
        );

        if opts.format == auraarc_core::archives::Format::Aura && opts.volume_size.is_some() {
            // Многотомник сначала собирается в изолированном каталоге рядом
            // с назначением. Только готовый набор заменяет старые тома.
            let stage_dir = unique_sibling_path(&out, "stage", None);
            let file_name = out
                .file_name()
                .map(|name| name.to_os_string())
                .unwrap_or_else(|| std::ffi::OsString::from("archive.aura"));
            let stage_base = stage_dir.join(file_name);
            *slot.lock_recover() = crate::cliwin::CancelCleanup::Files(vec![stage_dir.clone()]);
            let mut backups = Vec::new();
            let mut volume_count = 0u32; // для записи uid после commit
                                         // Раунд 58 (64): секрет нужен и после закрытия замыкания —
                                         // для set_archive_uid запечатанного архива (MAC футера)
            let mut uid_secret: Option<auraarc_core::aura::AuraSecret> = None;
            let mut res = run_tracked(cancel, slot, || {
                std::fs::create_dir(&stage_dir)
                    .map_err(|error| format!("Не удалось создать временный каталог: {error}"))?;
                // Раунд 58 (49): аудит K1 — auth (ML-KEM) учитывался только
                // однотомной веткой: многотомник молча создавался без шифрования
                let secret: Option<auraarc_core::aura::AuraSecret> = match &opts.auth {
                    Some(auraarc_core::archives::AuraAuth::MlKem(sk)) => {
                        Some(auraarc_core::aura::AuraSecret::MlKem(sk.clone()))
                    }
                    // Раунд 58 (57), аудит K-8: чужой публичный ключ
                    Some(auraarc_core::archives::AuraAuth::MlKemPk(pk)) => {
                        Some(auraarc_core::aura::AuraSecret::MlKemPk(pk.clone()))
                    }
                    Some(auraarc_core::archives::AuraAuth::Password(p)) => {
                        Some(auraarc_core::aura::AuraSecret::Password(p.clone()))
                    }
                    None => opts
                        .password
                        .as_deref()
                        .map(|pw| auraarc_core::aura::AuraSecret::Password(pw.to_string())),
                };
                uid_secret = secret.clone();
                volume_count = auraarc_core::aura::compress_aura_volumes_secret(
                    &files,
                    &stage_base,
                    opts.level,
                    secret.as_ref(),
                    opts.method,
                    opts.dedup,
                    opts.volume_size.ok_or("Не задан размер тома")?,
                )?;
                let writes = (1..=volume_count)
                    .map(|index| {
                        (
                            volume_output_path(&stage_base, index),
                            volume_output_path(&out, index),
                        )
                    })
                    .collect::<Vec<_>>();
                let mut old_outputs = existing_volume_paths(&out);
                if out.exists() {
                    old_outputs.push(out.clone());
                }
                // Замена набора томов — отдельная тихая фаза: старый набор
                // уходит в бэкап, готовый встаёт на место.
                aura_arc::progress::report_progress_partial(
                    &progress_display_name(&out),
                    crate::op_status::STAGE_VOLUME_COMMIT,
                    None,
                    0,
                );
                backups = commit_file_set(slot, vec![stage_dir.clone()], &writes, &old_outputs)?;
                Ok(format!(
                    "Создан многотомный архив ({volume_count} томов): {}",
                    out.display()
                ))
            });
            if res.is_ok() && !is_cancelled_result(&res) {
                remove_replacement_backups(&backups);
                // Раунд 58 (50): uid архива (16 байт). Раунд 58 (52),
                // аудит K-14: футер есть ТОЛЬКО в последнем томе (сплит —
                // сырая нарезка), пишем один раз туда — открытие любого
                // тома читает футер последнего, привязка переживает перенос
                let mut uid = [0u8; 16];
                // Аудит 2026-12-13: сбой RNG нельзя глотать — нулевой uid
                // клеит привязки нескольких архивов в один ключ.
                let uid_err = getrandom::getrandom(&mut uid).err();
                let last_volume = volume_output_path(&out, volume_count);
                report_link_stage(&last_volume);
                let uid_result: Result<(), String> = match uid_err {
                    Some(e) => Err(format!("getrandom (uid): {e}")),
                    None => {
                        auraarc_core::aura::set_archive_uid(&last_volume, uid, uid_secret.as_ref())
                    }
                };
                if let Err(e) = uid_result {
                    // Раунд 58 (54), аудит K-7: отказ uid виден в статусе
                    if let Ok(msg) = &res {
                        let mut note = msg.clone();
                        note.push_str(&format!(" — примечание: без uid (привязка по пути): {e}"));
                        res = Ok(note);
                    }
                    crate::startup::log(&format!("uid тома {volume_count}: {e}"));
                }
            }
            let _ = std::fs::remove_dir_all(&stage_dir);
            let _ = tx.send(OpEvent::Done(res));
            return;
        }

        // Пишем рядом с назначением, затем заменяем его атомарно: отмена или
        // ошибка упаковки никогда не удалит прежний архив пользователя.
        let temporary = unique_sibling_path(&out, "partial", Some(opts.format.ext()));
        *slot.lock_recover() = crate::cliwin::CancelCleanup::Files(vec![temporary.clone()]);
        let mut backups = Vec::new();
        let mut res = run_tracked(cancel, slot, || {
            auraarc_core::archives::compress(&files, &temporary, &opts)?;
            let old_volumes = if opts.format == auraarc_core::archives::Format::Aura {
                existing_volume_paths(&out)
            } else {
                Vec::new()
            };
            backups = commit_file_set(
                slot,
                vec![temporary.clone()],
                &[(temporary.clone(), out.clone())],
                &old_volumes,
            )?;
            Ok(format!("Создан архив: {}", out.display()))
        });
        if res.is_ok() && !is_cancelled_result(&res) {
            remove_replacement_backups(&backups);
            // Раунд 58 (50): uid архива — привязка «архив → ключ» по uid
            if opts.format == auraarc_core::archives::Format::Aura {
                let uid_secret = match &opts.auth {
                    Some(auraarc_core::archives::AuraAuth::MlKem(sk)) => {
                        Some(auraarc_core::aura::AuraSecret::MlKem(sk.clone()))
                    }
                    Some(auraarc_core::archives::AuraAuth::MlKemPk(pk)) => {
                        Some(auraarc_core::aura::AuraSecret::MlKemPk(pk.clone()))
                    }
                    Some(auraarc_core::archives::AuraAuth::Password(p)) => {
                        Some(auraarc_core::aura::AuraSecret::Password(p.clone()))
                    }
                    None => opts
                        .password
                        .as_deref()
                        .map(|pw| auraarc_core::aura::AuraSecret::Password(pw.to_string())),
                };
                let mut uid = [0u8; 16];
                let uid_err = getrandom::getrandom(&mut uid).err();
                report_link_stage(&out);
                let uid_result: Result<(), String> = match uid_err {
                    Some(e) => Err(format!("getrandom (uid): {e}")),
                    None => auraarc_core::aura::set_archive_uid(&out, uid, uid_secret.as_ref()),
                };
                if let Err(e) = uid_result {
                    // Раунд 58 (54), аудит K-7: отказ uid виден в статусе
                    if let Ok(msg) = &res {
                        let mut note = msg.clone();
                        note.push_str(&format!(" — примечание: без uid (привязка по пути): {e}"));
                        res = Ok(note);
                    }
                    crate::startup::log(&format!("uid архива: {e}"));
                }
            }
        }
        let _ = std::fs::remove_file(&temporary);
        let _ = tx.send(OpEvent::Done(res));
    })
}

/// Короткое имя файла для подписи прогресса (без длинного пути).
fn progress_display_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Последняя запись операции: uid привязки в уже готовый архив.
///
/// Размер готового файла передаём, чтобы финальный экран «Готово» не
/// показывал «Записано 0 Б» после смены этапа.
fn report_link_stage(path: &Path) {
    let size = path.metadata().ok().map(|meta| meta.len());
    aura_arc::progress::report_progress_partial(
        &progress_display_name(path),
        crate::op_status::STAGE_AURA_LINK,
        size,
        size.unwrap_or(0),
    );
}

fn is_cancelled_result(result: &Result<String, String>) -> bool {
    matches!(result, Ok(message) if message == "Операция отменена")
}

pub(crate) fn remove_replacement_backups(replacements: &[crate::cliwin::FileReplacement]) {
    for replacement in replacements {
        if replacement.had_original {
            let _ = std::fs::remove_file(&replacement.backup);
        }
    }
}

/// Сборка SFX-установщика: архив в памяти + заглушка + конфиг + трейлер.
/// Раунд 57 (10.2): `ico` — байты выбранного .ico; непустой → иконка
/// вставляется в КОПИЮ ЗАГЛУШКИ через UpdateResourceW (RT_GROUP_ICON/
/// RT_ICON) ещё ДО конкатенации: UpdateResourceW переписывает PE и
/// затирает данные за последней секцией (оверлей с payload и трейлером
/// был бы уничтожен — поэтому в готовый установщик вставлять нельзя).
/// Ошибка вставки НЕ срывает сборку: установщик остаётся со стандартной
/// иконкой, а предупреждение уходит в журнал и в итоговый статус.
/// Раунд 58 (53): обновить конфиг + содержимое готового установщика:
/// замена/добавление/удаление записей payload, затем пересборка.
pub fn run_edit_sfx_payload(
    path: PathBuf,
    cfg: auraarc_core::sfx::SfxConfig,
    level: u32,
    password: Option<String>,
    edit: auraarc_core::sfx::PayloadEdit,
) -> OpHandle {
    spawn_job(move |tx, slot, cancel, _pause| {
        // Атомарная замена (atomic_replace_from_temp) сама чистит временный файл
        // при ошибке, поэтому cleanup не требуется — оригинальный файл не трогаем.
        *slot.lock_recover() = crate::cliwin::CancelCleanup::None;
        let res = crate::ops::run_tracked(cancel, slot, || -> Result<String, String> {
            let _ = tx.send(OpEvent::Progress(ProgressMsg {
                stage: "Правка содержимого".into(),
                file: path.display().to_string(),
                index: 0,
                bytes_done: 0,
                file_size: None,
                file_bytes_done: 0,
                done: false,
                bytes_total: None,
                entries_total: None,
            }));
            auraarc_core::sfx::edit_installer_payload(
                &path,
                &cfg,
                level,
                password.as_deref(),
                &edit,
            )
            .map(|_| format!("Установщик обновлён: {}", path.display()))
        });
        let _ = tx.send(OpEvent::Done(res));
    })
}

/// Раунд 58 (51): обновить конфиг готового SFX-установщика без перепаковки
/// payload (sfx::write_installer_config): payload и dll не трогаются.
pub fn run_update_sfx(path: PathBuf, cfg: auraarc_core::sfx::SfxConfig) -> OpHandle {
    spawn_job(move |tx, slot, _cancel, _pause| {
        // Атомарная замена (atomic_replace_from_temp) сама чистит временный файл
        // при ошибке, поэтому cleanup не требуется — оригинальный файл не трогаем.
        *slot.lock_recover() = crate::cliwin::CancelCleanup::None;
        let _ = tx.send(OpEvent::Progress(ProgressMsg {
            stage: "Обновление конфига".into(),
            file: path.display().to_string(),
            index: 0,
            bytes_done: 0,
            file_size: None,
            file_bytes_done: 0,
            done: false,
            bytes_total: None,
            entries_total: None,
        }));
        let res = auraarc_core::sfx::write_installer_config(&path, &cfg)
            .map(|_| format!("Конфиг установщика обновлён: {}", path.display()));
        let _ = tx.send(OpEvent::Done(res));
    })
}

/// Раунд 59 (10.4a): источник payload сборки SFX.
#[derive(Clone, Debug)]
pub enum SfxBuildSource {
    /// Упаковать файлы/папки в новый .aura (прежнее поведение).
    Files(Vec<PathBuf>),
    /// Готовый .aura: тома по порядку, склеиваются без перекомпрессии.
    Aura(Vec<PathBuf>),
}

/// Раунд 59 (10.5): план разрезанной сборки (None — обычный встроенный exe).
#[derive(Clone, Debug)]
pub struct SfxSplitPlan {
    pub placement: auraarc_core::sfx::PayloadPlacement,
    /// Размер среза, байт; 0 — один срез (External) / как в slice_sizes.
    pub volume_size: u64,
    pub slice_sizes: Option<Vec<u64>>,
    pub part_names: Option<Vec<String>>,
}

pub fn run_build_sfx(
    source: SfxBuildSource,
    stub_path: PathBuf,
    out_path: PathBuf,
    opts: CompressOptions,
    cfg: SfxConfig,
    ico: Vec<u8>,
    split: Option<SfxSplitPlan>,
    signer: Option<Box<dyn Signer>>,
) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| {
        let extension = out_path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("exe");
        let temporary = unique_sibling_path(&out_path, "partial", Some(extension));
        *slot.lock_recover() = crate::cliwin::CancelCleanup::Files(vec![temporary.clone()]);
        let mut backups = Vec::new();
        let res = run_tracked(cancel, slot, || {
            (|| -> Result<String, String> {
                // Раунд 58 (44): аудит K-9/A-4 — архив НЕ держится в памяти:
                // упаковка идёт в файл во временном каталоге (tempfile с
                // уникальным именем), сборка установщика — потоково из файла
                let (bytes, count) = match &source {
                    SfxBuildSource::Files(files) => source_totals(files, cancel, pause)?,
                    SfxBuildSource::Aura(vols) => {
                        let total: u64 = vols
                            .iter()
                            .map(|p| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))
                            .sum();
                        (total, vols.len() as u64)
                    }
                };
                let temp_arc_dir = tempfile::Builder::new()
                    .prefix("AuraArcSfxBuild.")
                    .tempdir()
                    .map_err(|e| e.to_string())?;
                let temp_arc = temp_arc_dir
                    .path()
                    .join(format!("payload.{}", opts.format.ext()));
                match &source {
                    SfxBuildSource::Files(files) => {
                        let _guard = install_progress(
                            tx.clone(),
                            "Упаковка",
                            Some(bytes),
                            Some(count),
                            cancel,
                            pause,
                        );
                        auraarc_core::archives::compress(files, &temp_arc, &opts)?;
                    }
                    SfxBuildSource::Aura(vols) => {
                        // Раунд 59 (10.4a): готовый .aura не перепаковывается —
                        // валидируем набор и склеиваем тома в единый поток.
                        let first = vols.first().ok_or("не выбран .aura")?;
                        auraarc_core::sfx::validate_aura_source(first, opts.password.as_deref())?;
                        let pairs: Vec<(PathBuf, u64)> = vols
                            .iter()
                            .map(|p| {
                                let len = std::fs::metadata(p)
                                    .map_err(|e| format!("{}: {e}", p.display()))?
                                    .len();
                                Ok((p.clone(), len))
                            })
                            .collect::<Result<_, String>>()?;
                        auraarc_core::volumes::join_volumes(&pairs, &temp_arc)?;
                    }
                }
                let _ = tx.send(OpEvent::Progress(ProgressMsg {
                    stage: "Сборка".into(),
                    file: out_path.display().to_string(),
                    index: 0,
                    bytes_done: 0,
                    file_size: None,
                    file_bytes_done: 0,
                    done: false,
                    bytes_total: None,
                    entries_total: None,
                }));
                let stub = std::fs::read(&stub_path).map_err(|e| {
                    format!("Не удалось прочитать заглушку {}: {e}", stub_path.display())
                })?;
                let arc_len = std::fs::metadata(&temp_arc)
                    .map_err(|e| format!("{}: {e}", temp_arc.display()))?
                    .len();
                // Раунд 57: своя иконка exe (UpdateResourceW) — в копию заглушки
                // ДО сборки (см. док-комментарий run_build_sfx). Негодный .ico —
                // не ошибка сборки: ставим без иконки, честное предупреждение.
                // Раунд 58 (44): аудит A-4 — tempfile с уникальным именем
                // вместо предсказуемого AuraArcSfxStub_<pid>.exe
                let mut note = String::new();
                let stub = if ico.is_empty() {
                    stub
                } else {
                    let tmp_stub_file = tempfile::Builder::new()
                        .prefix("AuraArcSfxStub.")
                        .suffix(".exe")
                        .tempfile()
                        .map_err(|e| e.to_string())?;
                    // Раунд 58 (76), жалоба: «файл занят» при вставке иконки.
                    // Причина 1: tempfile держал ОТКРЫТЫЙ ХЕНДЛ нашего же
                    // процесса, а BeginUpdateResourceW открывает файл на
                    // запись — sharing violation («занят другим процессом»).
                    // Хендл закрывается сразу, остаётся только путь.
                    let tmp_stub = tmp_stub_file.into_temp_path();
                    let tmp_stub_path = tmp_stub.to_path_buf();
                    let embedded = (|| -> Result<Vec<u8>, String> {
                        std::fs::write(&tmp_stub_path, &stub)
                            .map_err(|e| format!("{}: {e}", tmp_stub_path.display()))?;
                        // UpdateResourceW — только Windows; на прочих
                        // платформах иконка не встраивается (сборка идёт без неё)
                        #[cfg(windows)]
                        {
                            auraarc_sfx::embed::embed_icon_in_exe(&tmp_stub_path, &ico)?;
                            std::fs::read(&tmp_stub_path)
                                .map_err(|e| format!("{}: {e}", tmp_stub_path.display()))
                        }
                        #[cfg(not(windows))]
                        {
                            let _ = &ico;
                            Err("встраивание иконки в exe доступно только на Windows".into())
                        }
                    })();
                    drop(tmp_stub); // файл-времянка удаляется сама
                    match embedded {
                        Ok(s) => s,
                        Err(e) => {
                            let msg = format!("иконка не вставлена ({e})");
                            crate::startup::log(&format!("SFX-иконка: {msg}"));
                            note = format!(" ({msg})");
                            stub
                        }
                    }
                };
                // Раунд 58 (44): аудит K-9 — установщик пишется потоком:
                // архив читается из временного файла блоками, в памяти —
                // только стаб (пара МиБ максимум)
                // Раунд 59 (10.5): разрезанная сборка — главный exe атомарно
                // вместе со всеми соседними томами (commit_file_set набором).
                let mut result_suffix = String::new();
                if let Some(plan) = &split {
                    let stem = out_path
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "Setup".to_string());
                    let n_vols = plan.slice_sizes.as_ref().map_or_else(
                        || {
                            if plan.volume_size == 0 {
                                1
                            } else {
                                arc_len.div_ceil(plan.volume_size)
                            }
                        },
                        |sizes| sizes.len() as u64,
                    );
                    let names: Vec<String> = if let Some(names) = &plan.part_names {
                        names.clone()
                    } else if plan.placement == auraarc_core::sfx::PayloadPlacement::External
                        && n_vols <= 1
                    {
                        vec![format!("{stem}.aura")]
                    } else {
                        let start =
                            if plan.placement == auraarc_core::sfx::PayloadPlacement::External {
                                1
                            } else {
                                2
                            };
                        (start..=n_vols as u32)
                            .map(|n| auraarc_core::sfx::installer_volume_name(&stem, n))
                            .collect()
                    };
                    let out_dir = out_path
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .map(|p| p.to_path_buf())
                        .unwrap_or_else(|| PathBuf::from("."));
                    let part_finals: Vec<PathBuf> = names.iter().map(|n| out_dir.join(n)).collect();
                    let part_temps: Vec<PathBuf> = part_finals
                        .iter()
                        .map(|f| unique_sibling_path(f, "partial", None))
                        .collect();
                    // План очистки отмены — все временные файлы набора.
                    *slot.lock_recover() = crate::cliwin::CancelCleanup::Files(
                        std::iter::once(temporary.clone())
                            .chain(part_temps.iter().cloned())
                            .collect(),
                    );
                    let mut arc_file = std::fs::File::open(&temp_arc)
                        .map_err(|e| format!("{}: {e}", temp_arc.display()))?;
                    let mut main_file = std::fs::File::create(&temporary)
                        .map_err(|e| format!("{}: {e}", temporary.display()))?;
                    let mut part_iter = part_temps.iter().zip(names.iter());
                    let mut write_part = |name: &str, reader: &mut dyn std::io::Read, _len: u64| {
                        let (tmpfile, expected) = part_iter
                            .next()
                            .ok_or_else(|| "лишний том payload".to_string())?;
                        if *expected != name {
                            return Err(format!("имя тома: ожидался {expected}, строится {name}"));
                        }
                        let mut f = std::fs::File::create(tmpfile)
                            .map_err(|e| format!("{}: {e}", tmpfile.display()))?;
                        std::io::copy(reader, &mut f)
                            .map_err(|e| format!("{}: {e}", tmpfile.display()))?;
                        f.sync_all()
                            .map_err(|e| format!("{}: {e}", tmpfile.display()))?;
                        Ok(())
                    };
                    let total2 = arc_len.saturating_mul(2);
                    let tx_progress = tx.clone();
                    let mut last_report = Instant::now() - Duration::from_secs(1);
                    let mut progress_cb = |done: u64| -> Result<(), String> {
                        check_cancel_pause(cancel, pause)?;
                        if last_report.elapsed() >= Duration::from_millis(100) || done >= total2 {
                            last_report = Instant::now();
                            let _ = tx_progress.send(OpEvent::Progress(ProgressMsg {
                                stage: "Сборка".into(),
                                file: out_path.display().to_string(),
                                index: 0,
                                bytes_done: done.min(total2),
                                file_size: Some(total2),
                                file_bytes_done: done.min(total2),
                                done: false,
                                bytes_total: Some(total2),
                                entries_total: Some(1),
                            }));
                        }
                        Ok(())
                    };
                    let core_opts = auraarc_core::sfx::SplitBuildOptions {
                        volume_size: if plan.volume_size == 0 {
                            u64::MAX / 4
                        } else {
                            plan.volume_size
                        },
                        placement: plan.placement,
                        slice_sizes: plan.slice_sizes.clone(),
                        part_names: plan.part_names.clone(),
                    };
                    auraarc_core::sfx::build_installer_split_to_writers(
                        &mut main_file,
                        &stub,
                        &mut arc_file,
                        arc_len,
                        &cfg,
                        None,
                        &core_opts,
                        &stem,
                        &mut write_part,
                        &mut progress_cb,
                    )?;
                    main_file
                        .sync_all()
                        .map_err(|e| format!("{}: {e}", temporary.display()))?;
                    drop(main_file);
                    drop(arc_file);
                    let mut writes: Vec<(PathBuf, PathBuf)> =
                        vec![(temporary.clone(), out_path.clone())];
                    for (tmp, fin) in part_temps.iter().zip(part_finals.iter()) {
                        writes.push((tmp.clone(), fin.clone()));
                    }
                    let mut all_temps = vec![temporary.clone()];
                    all_temps.extend(part_temps.iter().cloned());
                    backups = commit_file_set(slot, all_temps, &writes, &[])?;
                    if n_vols > 1 {
                        result_suffix = format!(" (томов: {n_vols})");
                    }
                } else {
                    match signer {
                        Some(s) => {
                            // Раунд 69: подписанный установщик — собираем в
                            // памяти через build_installer (streaming-режим
                            // игнорирует подпись, см. build_installer_to_writer).
                            let archive_bytes = std::fs::read(&temp_arc)
                                .map_err(|e| format!("{}: {e}", temp_arc.display()))?;
                            let installer =
                                build_installer(&stub, &archive_bytes, &cfg, None, Some(s.as_ref()))
                                    .map_err(|e| format!("ошибка подписи установщика: {e}"))?;
                            std::fs::write(&temporary, &installer)
                                .map_err(|e| format!("{}: {e}", temporary.display()))?;
                        }
                        None => {
                            write_installer_stream_with_progress(
                                &tx, &temporary, &out_path, &stub, &temp_arc, arc_len, &cfg,
                                cancel, pause,
                            )?;
                        }
                    }
                    backups = commit_file_set(
                        slot,
                        vec![temporary.clone()],
                        &[(temporary.clone(), out_path.clone())],
                        &[],
                    )?;
                }
                Ok(format!(
                    "Установщик собран: {}{result_suffix}{note}",
                    out_path.display()
                ))
            })()
        });
        if res.is_ok() && !is_cancelled_result(&res) {
            remove_replacement_backups(&backups);
        }
        let _ = std::fs::remove_file(&temporary);
        let _ = tx.send(OpEvent::Done(res));
    })
}

#[cfg(test)]
mod progress_tests {
    use super::*;
    use auraarc_core as core;

    #[test]
    fn aura_compress_progress_reports_bytes() {
        // раунд 52 (кли): при упаковке .aura оверлей показывал 0% и
        // «время неизвестно» — проверяем, что события Progress несут
        // растущий bytes_done и bytes_total.
        let d = std::env::temp_dir().join("aura_ops_prog");
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let srcs: Vec<PathBuf> = (0..3)
            .map(|i| {
                let p = d.join(format!("f{i}.txt"));
                std::fs::write(&p, "данные для прогресса упаковки ".repeat(60_000)).unwrap();
                p
            })
            .collect();
        let handle = run_compress(
            srcs.clone(),
            d.join("p.aura"),
            core::archives::CompressOptions {
                format: core::archives::Format::Aura,
                level: 5,
                password: None,
                dedup: false,
                method: core::aura::CompressMethod::Hybr,
                volume_size: None,
                auth: None,
            },
        );
        let mut max_done = 0u64;
        let mut total_seen = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let mut done = false;
        while !done && std::time::Instant::now() < deadline {
            match handle
                .rx
                .recv_timeout(std::time::Duration::from_millis(200))
            {
                Ok(OpEvent::Progress(m)) => {
                    max_done = max_done.max(m.bytes_done);
                    if m.bytes_total.unwrap_or(0) > 0 {
                        total_seen = true;
                    }
                }
                Ok(OpEvent::Done(_)) => done = true,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => break,
            }
        }
        assert!(done, "операция не завершилась");
        assert!(total_seen, "bytes_total не передан");
        assert!(
            max_done > 0,
            "bytes_done ни разу не вырос — оверлей показывает 0%"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn tracked_worker_distinguishes_cancellation_from_unexpected_panic() {
        let slot = crate::cliwin::new_cancel_slot();
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let panic_result = run_tracked(&cancel, &slot, || -> Result<String, String> {
            panic!("unexpected worker panic");
        });
        assert_eq!(
            panic_result.unwrap_err(),
            "Фоновая операция завершилась аварийно"
        );

        cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        let cancel_result = run_tracked(&cancel, &slot, || -> Result<String, String> {
            panic!("cancelled work must not start");
        });
        assert_eq!(cancel_result.unwrap(), "Операция отменена");
    }

    #[test]
    fn cancellation_cleanup_runs_on_the_background_operation_worker() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!(
            "aura_cancel_worker_{}_{}",
            std::process::id(),
            nonce
        ));
        std::fs::create_dir_all(&d).unwrap();
        let partial = d.join("partial.out");
        std::fs::write(&partial, b"partial output").unwrap();

        let slot = crate::cliwin::new_cancel_slot();
        *slot.lock_recover() = crate::cliwin::CancelCleanup::Files(vec![partial.clone()]);
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let result = std::thread::spawn(move || {
            run_tracked(&worker_cancel, &slot, || {
                worker_cancel.store(true, std::sync::atomic::Ordering::SeqCst);
                Err("Операция отменена".into())
            })
        })
        .join()
        .unwrap();

        let cancellation = result.unwrap();
        let partial_exists = partial.exists();
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(cancellation, "Операция отменена");
        assert!(
            !partial_exists,
            "worker cleanup should remove partial output"
        );
    }
}
