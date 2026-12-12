//! Пересоздание архива: удаление записей, добавление файлов.
//! aura-arc не поддерживает инкрементальную правку, поэтому архив
//! распаковывается во временный каталог, меняется и собирается заново
//! (так же делают многие архиваторы для «удалить/добавить»).

use crate::cliwin::LockRecover;
use crate::ops::{install_progress, source_totals, OpEvent, OpHandle};
use auraarc_core::archives::{CompressOptions, Format};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

fn spawn_job<F>(job: F) -> OpHandle
where
    F: FnOnce(
            &mpsc::Sender<OpEvent>,
            &crate::cliwin::CancelSlot,
            &crate::ops::CancelToken,
            &crate::ops::PauseToken,
        ) + Send
        + 'static,
{
    crate::ops::spawn_job(job)
}

/// Уникальный временный каталог для пересборки.
fn rewrite_dir(tag: &str) -> PathBuf {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("AuraArcRewrite-{}-{}", tag, ms))
}

fn rebuild_temp_path(path: &Path, format: Format) -> PathBuf {
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "archive".to_string());
    path.with_file_name(format!(
        "{}.new.{}.{}.{}",
        file_name,
        std::process::id(),
        sequence,
        format.ext()
    ))
}

/// Прочитать список записей (с паролем, если нужен).
fn entries_of(
    path: &Path,
    password: Option<&str>,
) -> Result<Vec<auraarc_core::archives::ArchiveEntry>, String> {
    auraarc_core::archives::list_entries_with_password(path, password).map_err(|e| e.to_string())
}

/// Раунд 58 (64): список записей с явным секретом (запечатанный .aura).
fn entries_of_secret(
    path: &Path,
    secret: Option<&auraarc_core::aura::AuraSecret>,
) -> Result<Vec<auraarc_core::archives::ArchiveEntry>, String> {
    auraarc_core::archives::list_entries_with_secret(path, secret).map_err(|e| e.to_string())
}

/// Пароль из секрета (не-aura форматы умеют только пароль).
fn secret_password(secret: Option<&auraarc_core::aura::AuraSecret>) -> Option<&str> {
    match secret {
        Some(auraarc_core::aura::AuraSecret::Password(p)) => Some(p.as_str()),
        _ => None,
    }
}

/// Формат и опции пересборки: сохраняем формат исходника и пароль.
fn rebuild_opts(path: &Path, password: Option<&str>) -> Result<CompressOptions, String> {
    let format = auraarc_core::archives::detect_format(path)
        .ok_or_else(|| "Не удалось определить формат архива".to_string())?;
    // форматы без поддержки записи aura-arc править нельзя — иначе
    // rar/cab пересобирались бы в 7z
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if matches!(
        ext.as_str(),
        "rar" | "cab" | "cpio" | "lha" | "lzh" | "ar" | "a" | "lib"
    ) {
        return Err("Правка архивов этого формата не поддерживается".into());
    }
    // Раунд 58 (71), аудит: .aura нельзя пересобирать этой веткой —
    // auth/секрет (пароль, ML-KEM) здесь не переносится, и архив молча
    // стал бы незашифрованным. Штатно .aura правится через append/
    // tombstone, поэтому сюда попадать не должен.
    if format == auraarc_core::archives::Format::Aura {
        return Err("Пересборка .aura идёт через append/tombstone, а не перепаковку".into());
    }
    // пароль имеет смысл только для 7z/zip
    let password = match format {
        Format::SevenZip | Format::Zip => password.map(|p| p.to_string()),
        _ => None,
    };
    Ok(CompressOptions {
        format,
        level: 6,
        password,
        auth: None,
        dedup: false,
        method: auraarc_core::aura::CompressMethod::Auto,
        volume_size: None,
    })
}

/// Верхнеуровневые элементы временного каталога (источники для пересборки).
fn top_level(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .collect();
    out.sort();
    Ok(out)
}

/// Удалить пустые каталоги-родители вверх до `stop`.
fn prune_empty_dirs(mut dir: PathBuf, stop: &Path) {
    while dir != stop.to_path_buf() {
        let empty = std::fs::read_dir(&dir)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false);
        if !empty {
            break;
        }
        if std::fs::remove_dir(&dir).is_err() {
            break;
        }
        dir = match dir.parent() {
            Some(p) => p.to_path_buf(),
            None => break,
        };
    }
}

/// Финальный шаг пересборки: собрать новый архив и заменить исходник.
/// Возвращает текст для «Готово».
fn rebuild(
    tx: &mpsc::Sender<OpEvent>,
    path: &Path,
    tmp: &Path,
    password: Option<&str>,
    action: &str,
    tmp_out: &Path,
    slot: &crate::cliwin::CancelSlot,
    cancel: &crate::ops::CancelToken,
    pause: &crate::ops::PauseToken,
) -> Result<(String, Vec<crate::cliwin::FileReplacement>), String> {
    let opts = rebuild_opts(path, password)?;
    let sources = top_level(tmp)?;
    if sources.is_empty() {
        return Err("После изменения архив оказался пустым".to_string());
    }
    // Временный файл уникален для каждой операции и сохраняет исходное
    // расширение в конце имени — архиватор выбирается по suffix.
    *slot.lock_recover() =
        crate::cliwin::CancelCleanup::Files(vec![tmp.to_path_buf(), tmp_out.to_path_buf()]);
    let (total_bytes, total_count) = source_totals(&sources, cancel, pause)?;
    {
        let _guard = install_progress(
            tx.clone(),
            "Упаковка",
            Some(total_bytes),
            Some(total_count),
            cancel,
            pause,
        );
        auraarc_core::archives::compress(&sources, tmp_out, &opts).map_err(|e| e.to_string())?;
    }
    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
        return Err("Операция отменена".into());
    }
    // Только после полной записи и закрытия временного архива заменяем исходник.
    let replacements = crate::ops::commit_file_set(
        slot,
        vec![tmp.to_path_buf(), tmp_out.to_path_buf()],
        &[(tmp_out.to_path_buf(), path.to_path_buf())],
        &[],
    )?;
    Ok((format!("{} — {}", action, path.display()), replacements))
}

/// Удалить записи из архива (indices — позиции записей).
pub fn run_delete(path: PathBuf, indices: Vec<u32>, password: Option<String>) -> OpHandle {
    run_delete_secret(
        path,
        indices,
        password.map(auraarc_core::aura::AuraSecret::Password),
    )
}

/// Раунд 58 (64): удаление с явным секретом — зашифрованный .aura
/// запечатан: tombstone-перезапись футера требует ключа (MAC).
pub fn run_delete_secret(
    path: PathBuf,
    indices: Vec<u32>,
    secret: Option<auraarc_core::aura::AuraSecret>,
) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| {
        // Раунд 58 (38): .aura — удаление БЕЗ перепаковки: tombstone-секция
        // футера переписывается мгновенно, чанки остаются (дедуп живёт).
        // Не-aura форматы по-прежнему через извлечение + пересборку.
        if auraarc_core::archives::is_aura(&path) {
            let result = crate::ops::run_tracked(cancel, slot, || -> Result<String, String> {
                let entries = entries_of_secret(&path, secret.as_ref())?;
                let mut targets: Vec<String> = Vec::new();
                for i in &indices {
                    let Some(e) = entries.get(*i as usize) else {
                        continue;
                    };
                    if e.is_dir {
                        // папка — tombstone всех файлов внутри (сам префикс
                        // вычеркнутся естественным образом, файлов в индексе нет)
                        let prefix = format!("{}/", e.path.trim_end_matches('/'));
                        targets.extend(
                            entries
                                .iter()
                                .filter(|x| !x.is_dir && x.path.starts_with(&prefix))
                                .map(|x| x.path.clone()),
                        );
                    } else {
                        targets.push(e.path.clone());
                    }
                }
                targets.sort();
                targets.dedup();
                if targets.is_empty() {
                    return Err("Записи не найдены".to_string());
                }
                let n = targets.len();
                let _guard = install_progress(
                    tx.clone(),
                    "Удаление (без перепаковки)",
                    Some(1),
                    Some(n as u64),
                    cancel,
                    pause,
                );
                auraarc_core::aura::append_aura_secret_m_with_removals(
                    &path,
                    &[],
                    6,
                    secret.as_ref(),
                    auraarc_core::archives::CompressMethod::Hybr,
                    &targets,
                )
                .map_err(|e| e.to_string())?;
                Ok(format!("Удалено ({n}) — {}", path.display()))
            });
            let _ = tx.send(OpEvent::Done(result));
            return;
        }
        let tmp = rewrite_dir("del");
        let temp_output = auraarc_core::archives::detect_format(&path)
            .map(|format| rebuild_temp_path(&path, format));
        let mut cleanup = vec![tmp.clone()];
        if let Some(path) = &temp_output {
            cleanup.push(path.clone());
        }
        *slot.lock_recover() = crate::cliwin::CancelCleanup::Files(cleanup);
        let mut backups = Vec::new();

        let result = crate::ops::run_tracked(cancel, slot, || -> Result<String, String> {
            std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
            let pw = secret_password(secret.as_ref()).map(str::to_string);
            let entries = entries_of(&path, pw.as_deref())?;
            let targets: Vec<String> = indices
                .iter()
                .filter_map(|i| entries.get(*i as usize))
                .map(|e| e.path.trim_end_matches('/').to_string())
                .collect();
            if targets.is_empty() {
                return Err("Записи не найдены".to_string());
            }
            let totals = auraarc_core::archives::list_totals(&path, pw.as_deref());
            {
                let _guard = install_progress(
                    tx.clone(),
                    "Извлечение",
                    totals.map(|t| t.0),
                    totals.map(|t| t.1),
                    cancel,
                    pause,
                );
                auraarc_core::archives::extract_with_password(&path, &tmp, pw.as_deref())
                    .map_err(|e| e.to_string())?;
            }
            for rel in &targets {
                if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err("Операция отменена".into());
                }
                let target = tmp.join(rel.replace('/', "\\"));
                if target.is_dir() {
                    let _ = std::fs::remove_dir_all(&target);
                } else if target.is_file() {
                    let _ = std::fs::remove_file(&target);
                }
                if let Some(parent) = tmp.join(rel.replace('/', "\\")).parent() {
                    prune_empty_dirs(parent.to_path_buf(), &tmp);
                }
            }
            let (message, replacements) = rebuild(
                tx,
                &path,
                &tmp,
                pw.as_deref(),
                "Удалено",
                temp_output
                    .as_deref()
                    .ok_or_else(|| "Не удалось определить формат архива".to_string())?,
                slot,
                cancel,
                pause,
            )?;
            backups = replacements;
            let _ = std::fs::remove_dir_all(&tmp);
            Ok(message)
        });
        let cancelled = matches!(&result, Ok(message) if message == "Операция отменена");
        if result.is_ok() && !cancelled {
            crate::ops::remove_replacement_backups(&backups);
        }
        let _ = std::fs::remove_dir_all(&tmp);
        if let Some(path) = &temp_output {
            let _ = std::fs::remove_file(path);
        }
        let _ = tx.send(OpEvent::Done(result));
    })
}

/// Переименовать запись (файл или папку целиком) с явным секретом.
/// .aura — перепись только футера (без перепаковки); прочие форматы —
/// извлечение во временный каталог, rename на месте, пересборка
/// (тот же конвейер, что у удаления).
pub fn run_rename_secret(
    path: PathBuf,
    old_name: String,
    new_name: String,
    secret: Option<auraarc_core::aura::AuraSecret>,
) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| {
        if auraarc_core::archives::is_aura(&path) {
            let result = crate::ops::run_tracked(cancel, slot, || -> Result<String, String> {
                let _guard = install_progress(
                    tx.clone(),
                    "Переименование",
                    Some(1),
                    Some(1),
                    cancel,
                    pause,
                );
                auraarc_core::aura::rename_aura_secret_m(
                    &path,
                    &old_name,
                    &new_name,
                    secret.as_ref(),
                )
                .map_err(|e| e.to_string())?;
                Ok(format!(
                    "Переименовано: {old_name} → {new_name} — {}",
                    path.display()
                ))
            });
            let _ = tx.send(OpEvent::Done(result));
            return;
        }
        let tmp = rewrite_dir("ren");
        let temp_output = auraarc_core::archives::detect_format(&path)
            .map(|format| rebuild_temp_path(&path, format));
        let mut cleanup = vec![tmp.clone()];
        if let Some(path) = &temp_output {
            cleanup.push(path.clone());
        }
        *slot.lock_recover() = crate::cliwin::CancelCleanup::Files(cleanup);
        let mut backups = Vec::new();

        let result = crate::ops::run_tracked(cancel, slot, || -> Result<String, String> {
            std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
            let pw = secret_password(secret.as_ref()).map(str::to_string);
            let old_trimmed = old_name.trim_end_matches('/');
            let new_trimmed = new_name.trim_end_matches('/');
            if old_trimmed.is_empty() || new_trimmed.is_empty() || old_trimmed == new_trimmed {
                return Err(if old_trimmed == new_trimmed {
                    "Новое имя совпадает со старым".to_string()
                } else {
                    "Пустое имя записи".to_string()
                });
            }
            // Источник существует, назначение свободно (та же семантика,
            // что в rename .aura: совпадение имени или папки с таким префиксом).
            let entries = entries_of(&path, pw.as_deref())?;
            let exists_old = entries
                .iter()
                .any(|e| e.path.trim_end_matches('/') == old_trimmed);
            if !exists_old {
                return Err(format!("Запись «{old_name}» не найдена в архиве"));
            }
            let new_prefix = format!("{new_trimmed}/");
            if entries.iter().any(|e| {
                let p = e.path.trim_end_matches('/');
                p == new_trimmed || e.path.starts_with(&new_prefix)
            }) {
                return Err(format!("Запись «{new_name}» уже есть в архиве"));
            }
            let totals = auraarc_core::archives::list_totals(&path, pw.as_deref());
            {
                let _guard = install_progress(
                    tx.clone(),
                    "Извлечение",
                    totals.map(|t| t.0),
                    totals.map(|t| t.1),
                    cancel,
                    pause,
                );
                auraarc_core::archives::extract_with_password(&path, &tmp, pw.as_deref())
                    .map_err(|e| e.to_string())?;
            }
            if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("Операция отменена".into());
            }
            let src = auraarc_core::archives::safe_rel(&tmp, &old_name)
                .ok_or_else(|| format!("Недопустимое имя записи: {old_name}"))?;
            let dst = auraarc_core::archives::safe_rel(&tmp, &new_name)
                .ok_or_else(|| format!("Недопустимое новое имя: {new_name}"))?;
            if !src.exists() {
                return Err(format!("Запись «{old_name}» не найдена в архиве"));
            }
            if dst.exists()
                && src.to_string_lossy().to_lowercase() != dst.to_string_lossy().to_lowercase()
            {
                // dst существует, но это не сам источник: коллизия
                // (в т.ч. регистронезависимая на Windows ФС). Переименование
                // только регистра того же файла — разрешено ниже.
                return Err(format!("Запись «{new_name}» уже есть в архиве"));
            }
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::rename(&src, &dst).map_err(|e| e.to_string())?;
            if let Some(parent) = src.parent() {
                prune_empty_dirs(parent.to_path_buf(), &tmp);
            }
            let (message, replacements) = rebuild(
                tx,
                &path,
                &tmp,
                pw.as_deref(),
                "Переименовано",
                temp_output
                    .as_deref()
                    .ok_or_else(|| "Не удалось определить формат архива".to_string())?,
                slot,
                cancel,
                pause,
            )?;
            backups = replacements;
            let _ = std::fs::remove_dir_all(&tmp);
            Ok(message)
        });
        let cancelled = matches!(&result, Ok(message) if message == "Операция отменена");
        if result.is_ok() && !cancelled {
            crate::ops::remove_replacement_backups(&backups);
        }
        let _ = std::fs::remove_dir_all(&tmp);
        if let Some(path) = &temp_output {
            let _ = std::fs::remove_file(path);
        }
        let _ = tx.send(OpEvent::Done(result));
    })
}

/// Добавить файлы/каталоги в существующий архив (в корень).
pub fn run_add(path: PathBuf, sources: Vec<PathBuf>, password: Option<String>) -> OpHandle {
    run_add_ex(path, sources, password, None)
}

/// Раунд 58 (39): добавление с ML-KEM-ключом (kem_key из настроек GUI).
pub fn run_add_ex(
    path: PathBuf,
    sources: Vec<PathBuf>,
    password: Option<String>,
    kem_key: Option<auraarc_core::kem::MlKemSecretKey>,
) -> OpHandle {
    spawn_job(move |tx, slot, cancel, pause| {
        let tmp = rewrite_dir("add");
        let temp_output = auraarc_core::archives::detect_format(&path)
            .map(|format| rebuild_temp_path(&path, format));
        let mut cleanup = vec![tmp.clone()];
        if let Some(path) = &temp_output {
            cleanup.push(path.clone());
        }
        *slot.lock_recover() = crate::cliwin::CancelCleanup::Files(cleanup);
        let mut backups = Vec::new();

        let result = crate::ops::run_tracked(cancel, slot, || -> Result<String, String> {
            if auraarc_core::archives::is_aura(&path) {
                let totals = auraarc_core::archives::list_totals(&path, password.as_deref());
                let _guard = install_progress(
                    tx.clone(),
                    "Добавление",
                    totals.map(|t| t.0),
                    totals.map(|t| t.1),
                    cancel,
                    pause,
                );
                // Раунд 58 (39): ML-KEM-архив — добавление с ключом получателя
                if let Some(sk) = kem_key {
                    auraarc_core::aura::append_aura_secret_m_with_removals(
                        &path,
                        &sources,
                        6,
                        Some(&auraarc_core::aura::AuraSecret::MlKem(sk)),
                        auraarc_core::archives::CompressMethod::Hybr,
                        &[],
                    )
                    .map_err(|e| e.to_string())?;
                } else {
                    auraarc_core::aura::append_aura(&path, &sources, 6, password.as_deref())
                        .map_err(|e| e.to_string())?;
                }
                return Ok(format!("Добавлено — {}", path.display()));
            }

            std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
            let totals = auraarc_core::archives::list_totals(&path, password.as_deref());
            {
                let _guard = install_progress(
                    tx.clone(),
                    "Извлечение",
                    totals.map(|t| t.0),
                    totals.map(|t| t.1),
                    cancel,
                    pause,
                );
                auraarc_core::archives::extract_with_password(&path, &tmp, password.as_deref())
                    .map_err(|e| e.to_string())?;
            }

            let (new_bytes, new_count) = source_totals(&sources, cancel, pause)?;
            let mut bytes_done = 0u64;
            let mut entries_done = 0u64;
            for source in &sources {
                let target = tmp.join(
                    source
                        .file_name()
                        .map(|name| name.to_os_string())
                        .unwrap_or_default(),
                );
                copy_tree_tracked(
                    tx,
                    source,
                    &target,
                    cancel,
                    pause,
                    &mut bytes_done,
                    &mut entries_done,
                    new_bytes,
                    new_count,
                )?;
            }
            let (message, replacements) = rebuild(
                tx,
                &path,
                &tmp,
                password.as_deref(),
                "Добавлено",
                temp_output
                    .as_deref()
                    .ok_or_else(|| "Не удалось определить формат архива".to_string())?,
                slot,
                cancel,
                pause,
            )?;
            backups = replacements;
            let _ = std::fs::remove_dir_all(&tmp);
            Ok(message)
        });
        let cancelled = matches!(&result, Ok(message) if message == "Операция отменена");
        if result.is_ok() && !cancelled {
            crate::ops::remove_replacement_backups(&backups);
        }
        let _ = std::fs::remove_dir_all(&tmp);
        if let Some(path) = &temp_output {
            let _ = std::fs::remove_file(path);
        }
        let _ = tx.send(OpEvent::Done(result));
    })
}

fn check_cancel_pause(
    cancel: &crate::ops::CancelToken,
    pause: &crate::ops::PauseToken,
) -> Result<(), String> {
    while pause.load(std::sync::atomic::Ordering::SeqCst) {
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("Операция отменена".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(60));
    }
    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
        Err("Операция отменена".into())
    } else {
        Ok(())
    }
}

fn copy_tree_tracked(
    tx: &mpsc::Sender<OpEvent>,
    source: &Path,
    target: &Path,
    cancel: &crate::ops::CancelToken,
    pause: &crate::ops::PauseToken,
    bytes_done: &mut u64,
    entries_done: &mut u64,
    bytes_total: u64,
    entries_total: u64,
) -> Result<(), String> {
    check_cancel_pause(cancel, pause)?;
    if source.is_dir() {
        if crate::ops::is_reparse(source) {
            return Ok(());
        }
        std::fs::create_dir_all(target).map_err(|e| e.to_string())?;
        for entry in std::fs::read_dir(source).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            copy_tree_tracked(
                tx,
                &entry.path(),
                &target.join(entry.file_name()),
                cancel,
                pause,
                bytes_done,
                entries_done,
                bytes_total,
                entries_total,
            )?;
        }
        Ok(())
    } else if crate::ops::is_reparse(source) {
        Ok(())
    } else {
        let size = copy_file_tracked(
            tx,
            source,
            target,
            cancel,
            pause,
            *bytes_done,
            *entries_done,
            bytes_total,
            entries_total,
        )?;
        *bytes_done = bytes_done.saturating_add(size);
        *entries_done = entries_done.saturating_add(1);
        Ok(())
    }
}

fn copy_file_tracked(
    tx: &mpsc::Sender<OpEvent>,
    source: &Path,
    target: &Path,
    cancel: &crate::ops::CancelToken,
    pause: &crate::ops::PauseToken,
    prior_bytes: u64,
    prior_entries: u64,
    bytes_total: u64,
    entries_total: u64,
) -> Result<u64, String> {
    use std::io::{Read, Write};
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut input = std::fs::File::open(source).map_err(|e| e.to_string())?;
    let file_size = input.metadata().map_err(|e| e.to_string())?.len();
    let mut output = std::fs::File::create(target).map_err(|e| e.to_string())?;
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut file_done = 0u64;
    loop {
        check_cancel_pause(cancel, pause)?;
        let count = input.read(&mut buffer).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        output
            .write_all(&buffer[..count])
            .map_err(|e| e.to_string())?;
        file_done = file_done.saturating_add(count as u64);
        let _ = tx.send(OpEvent::Progress(crate::ops::ProgressMsg {
            stage: "Добавление".into(),
            file: source.to_string_lossy().to_string(),
            index: prior_entries,
            bytes_done: prior_bytes,
            file_size: Some(file_size),
            file_bytes_done: file_done,
            done: false,
            bytes_total: Some(bytes_total),
            entries_total: Some(entries_total),
        }));
    }
    output.flush().map_err(|e| e.to_string())?;
    drop(output);
    let _ = tx.send(OpEvent::Progress(crate::ops::ProgressMsg {
        stage: "Добавление".into(),
        file: source.to_string_lossy().to_string(),
        index: prior_entries.saturating_add(1),
        bytes_done: prior_bytes.saturating_add(file_size),
        file_size: Some(file_size),
        file_bytes_done: file_size,
        done: true,
        bytes_total: Some(bytes_total),
        entries_total: Some(entries_total),
    }));
    Ok(file_size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::OpEvent;

    /// Раунд 58 (61): жалоба «удалить из архива не работает» — то же,
    /// что делает UI: .aura → tombstone без перепаковки.
    #[test]
    fn delete_aura_tombstone() {
        let base = std::env::temp_dir().join(format!("auraarc-rt-aura-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let f1 = base.join("one.txt");
        std::fs::write(&f1, b"one").unwrap();
        let f2 = base.join("two.txt");
        std::fs::write(&f2, b"two").unwrap();
        let arc = base.join("t.aura");
        let opts = auraarc_core::archives::CompressOptions {
            format: auraarc_core::archives::Format::Aura,
            level: 6,
            password: None,
            auth: None,
            dedup: false,
            method: auraarc_core::aura::CompressMethod::Hybr,
            volume_size: None,
        };
        auraarc_core::archives::compress(&[f1.clone(), f2.clone()], &arc, &opts).unwrap();
        let entries = auraarc_core::archives::list_entries(&arc).unwrap();
        let idx = entries.iter().position(|e| e.path == "one.txt").unwrap() as u32;
        let res = wait_done(run_delete(arc.clone(), vec![idx], None));
        assert!(res.is_ok(), "удаление .aura: {res:?}");
        let entries2 = auraarc_core::archives::list_entries(&arc).unwrap();
        assert!(
            !entries2.iter().any(|e| e.path == "one.txt"),
            "one.txt должен исчезнуть"
        );
        assert!(entries2.iter().any(|e| e.path == "two.txt"));
        // повторное удаление второй записи — тоже работает
        let idx2 = entries2.iter().position(|e| e.path == "two.txt").unwrap() as u32;
        let res2 = wait_done(run_delete(arc.clone(), vec![idx2], None));
        assert!(res2.is_ok(), "повторное удаление: {res2:?}");
        let entries3 = auraarc_core::archives::list_entries(&arc).unwrap();
        assert!(entries3.iter().all(|e| e.is_dir || e.path != "two.txt"));
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Переименование записи внешнего формата: файл и папка целиком
    /// (extract → rename → rebuild), коллизия — ошибка без изменения.
    #[test]
    fn rename_external_roundtrip() {
        let base = std::env::temp_dir().join(format!("auraarc-rt-ren-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let src1 = base.join("a.txt");
        std::fs::write(&src1, b"hello-rename").unwrap();
        let subdir = base.join("docs");
        std::fs::create_dir_all(&subdir).unwrap();
        std::fs::write(subdir.join("inner.txt"), b"inner-data").unwrap();
        let arc = base.join("t.7z");
        let opts = auraarc_core::archives::CompressOptions {
            format: auraarc_core::archives::Format::SevenZip,
            level: 6,
            password: None,
            auth: None,
            dedup: false,
            method: auraarc_core::aura::CompressMethod::Auto,
            volume_size: None,
        };
        auraarc_core::archives::compress(&[src1.clone(), subdir.clone()], &arc, &opts).unwrap();

        let res = wait_done(run_rename_secret(
            arc.clone(),
            "a.txt".to_string(),
            "renamed.txt".to_string(),
            None,
        ));
        assert!(res.is_ok(), "rename файла: {res:?}");
        let entries = auraarc_core::archives::list_entries(&arc).unwrap();
        assert!(entries.iter().any(|e| e.path == "renamed.txt"));
        assert!(!entries.iter().any(|e| e.path == "a.txt"));

        let res = wait_done(run_rename_secret(
            arc.clone(),
            "docs".to_string(),
            "papers".to_string(),
            None,
        ));
        assert!(res.is_ok(), "rename папки: {res:?}");
        let entries = auraarc_core::archives::list_entries(&arc).unwrap();
        assert!(
            entries.iter().any(|e| e.path == "papers/inner.txt"),
            "вложенный файл переехал: {:?}",
            entries.iter().map(|e| &e.path).collect::<Vec<_>>()
        );
        assert!(!entries.iter().any(|e| e.path.starts_with("docs/")));

        // коллизия: целевое имя занято — ошибка, архив не меняется
        let res = wait_done(run_rename_secret(
            arc.clone(),
            "renamed.txt".to_string(),
            "papers/inner.txt".to_string(),
            None,
        ));
        assert!(res.is_err(), "коллизия обязана быть ошибкой: {res:?}");
        let entries = auraarc_core::archives::list_entries(&arc).unwrap();
        assert!(entries.iter().any(|e| e.path == "renamed.txt"));

        // содержимое доступно по новым путям
        let out = base.join("out");
        auraarc_core::archives::extract(&arc, &out).unwrap();
        assert_eq!(
            std::fs::read(out.join("renamed.txt")).unwrap(),
            b"hello-rename"
        );
        assert_eq!(
            std::fs::read(out.join("papers").join("inner.txt")).unwrap(),
            b"inner-data"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    fn wait_done(h: OpHandle) -> Result<String, String> {
        loop {
            match h.rx.recv() {
                Ok(OpEvent::Done(res)) => return res,
                Ok(OpEvent::Progress(_)) => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    /// Удаление записи из 7z и добавление её обратно (пересборка).
    #[test]
    fn delete_then_add_roundtrip() {
        let base = std::env::temp_dir().join(format!("auraarc-rt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let src1 = base.join("a.txt");
        std::fs::write(&src1, b"hello").unwrap();
        let subdir = base.join("подпапка");
        std::fs::create_dir_all(&subdir).unwrap();
        std::fs::write(subdir.join("b.bin"), vec![1u8; 2048]).unwrap();
        let arc = base.join("t.7z");
        let opts = auraarc_core::archives::CompressOptions {
            format: auraarc_core::archives::Format::SevenZip,
            level: 6,
            password: None,
            auth: None,
            dedup: false,
            method: auraarc_core::aura::CompressMethod::Auto,
            volume_size: None,
        };
        auraarc_core::archives::compress(&[src1.clone(), subdir.clone()], &arc, &opts).unwrap();
        let entries = auraarc_core::archives::list_entries(&arc).unwrap();
        assert!(entries.iter().any(|e| e.path == "a.txt"));

        // удалить a.txt
        let idx = entries.iter().position(|e| e.path == "a.txt").unwrap() as u32;
        let res = wait_done(run_delete(arc.clone(), vec![idx], None));
        assert!(res.is_ok(), "удаление: {res:?}");
        let entries2 = auraarc_core::archives::list_entries(&arc).unwrap();
        assert!(!entries2.iter().any(|e| e.path == "a.txt"));
        assert!(entries2.iter().any(|e| e.path.contains("b.bin")));

        // добавить a.txt обратно
        let res = wait_done(run_add(arc.clone(), vec![src1.clone()], None));
        assert!(res.is_ok(), "добавление: {res:?}");
        let entries3 = auraarc_core::archives::list_entries(&arc).unwrap();
        assert!(entries3.iter().any(|e| e.path == "a.txt"));
        assert!(entries3.iter().any(|e| e.path.contains("b.bin")));

        let _ = std::fs::remove_dir_all(&base);
    }
}
