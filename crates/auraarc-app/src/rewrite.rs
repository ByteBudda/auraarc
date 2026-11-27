//! Пересоздание архива: удаление записей, добавление файлов.
//! aura-arc не поддерживает инкрементальную правку, поэтому архив
//! распаковывается во временный каталог, меняется и собирается заново
//! (так же делают многие архиваторы для «удалить/добавить»).

use crate::ops::{install_progress, source_totals, OpEvent, OpHandle};
use auraarc_core::archives::{CompressOptions, Format};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

fn spawn_job<F>(job: F) -> OpHandle
where
    F: FnOnce(&mpsc::Sender<OpEvent>, &crate::cliwin::CancelSlot) + Send + 'static,
{
    use std::sync::mpsc::channel;
    let (tx, rx) = channel::<OpEvent>();
    let slot = crate::cliwin::new_cancel_slot();
    let slot2 = slot.clone();
    std::thread::spawn(move || job(&tx, &slot2));
    OpHandle { rx, cleanup: slot }
}

/// Уникальный временный каталог для пересборки.
fn rewrite_dir(tag: &str) -> PathBuf {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    std::env::temp_dir().join(format!("AuraArcRewrite-{}-{}", tag, ms))
}

/// Прочитать список записей (с паролем, если нужен).
fn entries_of(path: &Path, password: Option<&str>) -> Result<Vec<auraarc_core::archives::ArchiveEntry>, String> {
    auraarc_core::archives::list_entries_with_password(path, password).map_err(|e| e.to_string())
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
    // пароль имеет смысл только для 7z/zip
    let password = match format {
        Format::SevenZip | Format::Zip => password.map(|p| p.to_string()),
        _ => None,
    };
    Ok(CompressOptions {
        format,
        level: 6,
        password,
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
) -> Result<String, String> {
    let opts = rebuild_opts(path, password)?;
    let sources = top_level(tmp)?;
    if sources.is_empty() {
        return Err("После изменения архив оказался пустым".to_string());
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "archive".to_string());
    // aura-arc выбирает архиватор по расширению пути вывода — поэтому
    // временный файл должен нести настоящее расширение формата
    // («имя.zip.new.zip»), иначе «no suitable archiver»
    let tmp_out = path.with_file_name(format!("{}.new.{}", file_name, opts.format.ext()));
    let _ = std::fs::remove_file(&tmp_out);
    let totals = source_totals(&sources);
    let _guard = install_progress(tx.clone(), "Упаковка", Some(totals.0), Some(totals.1));
    auraarc_core::archives::compress(&sources, &tmp_out, &opts).map_err(|e| e.to_string())?;
    // замена: исходник → резервная копия → новый файл на место исходника
    let backup = path.with_file_name(format!("{}.bak", file_name));
    let _ = std::fs::remove_file(&backup);
    std::fs::rename(path, &backup).map_err(|e| format!("Не удалось заменить архив: {e}"))?;
    if let Err(e) = std::fs::rename(&tmp_out, path) {
        // вернуть исходник на место
        let _ = std::fs::rename(&backup, path);
        return Err(format!("Не удалось заменить архив: {e}"));
    }
    let _ = std::fs::remove_file(&backup);
    let _ = tx.send(OpEvent::Done(Ok(format!(
        "{} — {}",
        action,
        path.display()
    ))));
    Ok(String::new())
}

/// Удалить записи из архива (indices — позиции записей).
pub fn run_delete(path: PathBuf, indices: Vec<u32>, password: Option<String>) -> OpHandle {
    spawn_job(move |tx, _slot| {
        let res = (|| -> Result<(), String> {
            let tmp = rewrite_dir("del");
            std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
            let entries = entries_of(&path, password.as_deref())?;
            let targets: Vec<String> = indices
                .iter()
                .filter_map(|i| entries.get(*i as usize))
                .map(|e| e.path.trim_end_matches('/').to_string())
                .collect();
            if targets.is_empty() {
                return Err("Записи не найдены".to_string());
            }
            let totals = auraarc_core::archives::list_totals(&path, password.as_deref());
            let _guard = install_progress(tx.clone(), "Извлечение", totals.map(|t| t.0), totals.map(|t| t.1));
            auraarc_core::archives::extract_with_password(&path, &tmp, password.as_deref())
                .map_err(|e| e.to_string())?;
            // удалить выбранные пути
            for rel in &targets {
                let p = tmp.join(rel.replace('/', "\\"));
                if p.is_dir() {
                    let _ = std::fs::remove_dir_all(&p);
                } else if p.is_file() {
                    let _ = std::fs::remove_file(&p);
                }
                // чистим опустевшие родительские каталоги
                if let Some(parent) = tmp.join(rel.replace('/', "\\")).parent() {
                    prune_empty_dirs(parent.to_path_buf(), &tmp);
                }
            }
            rebuild(tx, &path, &tmp, password.as_deref(), "Удалено")?;
            let _ = std::fs::remove_dir_all(&tmp);
            Ok(())
        })();
        if let Err(e) = res {
            let _ = tx.send(OpEvent::Done(Err(e)));
        }
    })
}

/// Добавить файлы/каталоги в существующий архив (в корень).
pub fn run_add(path: PathBuf, sources: Vec<PathBuf>, password: Option<String>) -> OpHandle {
    spawn_job(move |tx, _slot| {
        let res = (|| -> Result<(), String> {
            // этап 4: .aura добавляет файлы без пересборки (append-only) —
            // полный extract→rebuild не нужен, в разы быстрее
            if auraarc_core::archives::is_aura(&path) {
                let totals = auraarc_core::archives::list_totals(&path, password.as_deref());
                let _guard = install_progress(
                    tx.clone(),
                    "Добавление",
                    totals.map(|t| t.0),
                    totals.map(|t| t.1),
                );
                auraarc_core::aura::append_aura(&path, &sources, 6, password.as_deref())
                    .map_err(|e| e.to_string())?;
                let _ = tx.send(OpEvent::Done(Ok(format!(
                    "Добавлено — {}",
                    path.display()
                ))));
                return Ok(());
            }
            let tmp = rewrite_dir("add");
            std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
            let totals = auraarc_core::archives::list_totals(&path, password.as_deref());
            let _guard = install_progress(tx.clone(), "Извлечение", totals.map(|t| t.0), totals.map(|t| t.1));
            auraarc_core::archives::extract_with_password(&path, &tmp, password.as_deref())
                .map_err(|e| e.to_string())?;
            // скопировать новые источники во временный каталог
            for src in &sources {
                let dest = tmp.join(
                    src.file_name()
                        .map(|n| n.to_os_string())
                        .unwrap_or_default(),
                );
                if src.is_dir() {
                    copy_dir(src, &dest)?;
                } else {
                    std::fs::copy(src, &dest).map_err(|e| e.to_string())?;
                }
            }
            rebuild(tx, &path, &tmp, password.as_deref(), "Добавлено")?;
            let _ = std::fs::remove_dir_all(&tmp);
            Ok(())
        })();
        if let Err(e) = res {
            let _ = tx.send(OpEvent::Done(Err(e)));
        }
    })
}

/// Рекурсивное копирование каталога.
fn copy_dir(src: &Path, dst: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for e in std::fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
        let from = e.path();
        let to = dst.join(e.file_name());
        if from.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            std::fs::copy(&from, &to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::OpEvent;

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
        let base = std::env::temp_dir().join(format!(
            "auraarc-rt-{}",
            std::process::id()
        ));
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
            dedup: false,
            method: auraarc_core::aura::CompressMethod::Auto,
            volume_size: None,
        };
        auraarc_core::archives::compress(&[src1.clone(), subdir.clone()], &arc, &opts).unwrap();
        let entries = auraarc_core::archives::list_entries(&arc).unwrap();
        assert!(entries.iter().any(|e| e.path == "a.txt"));

        // удалить a.txt
        let idx = entries
            .iter()
            .position(|e| e.path == "a.txt")
            .unwrap() as u32;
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
