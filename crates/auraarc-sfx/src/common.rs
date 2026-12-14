//! Общий код полного SFX-стаба: потоковые хелперы трейлера, окно прогресса,
//! разнос staging, политика отмены (CancelCleanup).
//! Лёгкий CLI-стаб (auraarc-sfx-lite) автономен и эти хелперы не использует.

use crate::config::SfxSetup;
use crate::installer_ui;
use std::path::PathBuf;
use std::sync::mpsc;

/// Расширение по магической сигнатуре (детекторы форматов смотрят на
/// расширение временного файла).
pub fn archive_format_ext(b: &[u8]) -> &'static str {
    if b.len() >= 6 && b[0..6] == [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C] {
        "7z"
    } else if b.len() >= 2 && b[0] == 0x50 && b[1] == 0x4B {
        "zip"
    } else if b.len() >= 4 && b[0..4] == [0x28, 0xB5, 0x2F, 0xFD] {
        "tar.zst"
    } else if b.len() >= 2 && b[0] == 0x1F && b[1] == 0x8B {
        "tar.gz"
    } else if b.len() >= 3 && b[0] == 0x42 && b[1] == 0x5A && b[2] == 0x68 {
        "tar.bz2"
    } else if b.len() >= 6 && b[0..6] == [0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00] {
        "tar.xz"
    } else if b.len() >= 262 && b[257..262] == *b"ustar" {
        "tar"
    } else {
        "zip"
    }
}

/// Прочитать секцию файла в память (для мелких секций: конфиг, голова архива).
pub fn read_range(f: &mut std::fs::File, off: u64, len: u64) -> Result<Vec<u8>, String> {
    use std::io::{Read, Seek, SeekFrom};
    f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; len as usize];
    f.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}

/// Потоково пройти секцию блоками по 64 КБ, обновляя CRC; при Some(path)
/// параллельно записывая в файл (SFX-02: пик RAM не зависит от размера секции).
pub fn stream_range_crc(
    f: &mut std::fs::File,
    off: u64,
    len: u64,
    state: &mut u32,
    dst: Option<&std::path::Path>,
) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom, Write};
    f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
    let mut w = match dst {
        Some(p) => Some(std::fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()))?),
        None => None,
    };
    let mut buf = vec![0u8; 64 * 1024];
    let mut remaining = len;
    while remaining > 0 {
        let n = buf.len().min(remaining as usize);
        f.read_exact(&mut buf[..n]).map_err(|e| e.to_string())?;
        auraarc_core::sfx::crc32_feed(state, &buf[..n]);
        if let Some(w) = w.as_mut() {
            w.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        }
        remaining -= n as u64;
    }
    Ok(())
}

/// Хук прогресса воркера: обновляет `shared` (карточка прогресса GPUI
/// опрашивает его); отмена — через scoped-сессию с cancel_check
/// (раунд 58 (46): аудит A-3/V-2 — без паники: читатели aura-arc
/// прерываются честной io::Error). Возвращает страж сессии.
pub fn sfx_progress_scope(
    bytes_total: u64,
    entries_total: u64,
    shared: &std::sync::Arc<installer_ui::ProgressShared>,
) -> aura_arc::progress::ProgressScope {
    let shared = shared.clone();
    let handler: aura_arc::progress::ProgressHandler =
        std::sync::Arc::new(move |info: &aura_arc::progress::ProgressInfo| {
            // раунд 54: процент по байтам (гладкий), подпись — файл + байты
            let permille = if bytes_total > 0 {
                (info.bytes_done.min(bytes_total) * 1000 / bytes_total) as u32
            } else if entries_total > 0 {
                (info.index.min(entries_total) * 1000 / entries_total) as u32
            } else {
                0
            };
            let file = if info.done {
                String::new()
            } else {
                let name = info
                    .file
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(&info.file)
                    .to_string();
                if name.is_empty() {
                    String::new()
                } else {
                    format!("{name} — ")
                }
            };
            let text = if info.bytes_done > 0 {
                format!(
                    "{}{} из {} ({},{}%)",
                    file,
                    fmt_bytes(info.bytes_done),
                    fmt_bytes(bytes_total),
                    permille / 10,
                    permille % 10
                )
            } else {
                format!("{}%", permille / 10)
            };
            shared.update(permille, &text);
        });
    let cancel_check: aura_arc::progress::CancelCheck =
        std::sync::Arc::new(installer_ui::progress_cancelled);
    aura_arc::progress::ProgressSession::with_cancel_check(handler, Some(cancel_check)).enter()
}

/// Раунд 58 (48): payload стаба — всегда .aura (раунд 54): распаковка
/// напрямую через собственный движок. Генерический extract (aura-arc:
/// 7z/zip/rar/tar) в стаб не нужен — fat-LTO выбрасывает его из бинарника.
pub fn extract_sfx_payload(
    arc: &std::path::Path,
    target: &std::path::Path,
    password: Option<&str>,
    // Аудит 2026-12-13 (К-3): лицензионный ключ криптографически привязан к
    // DEK payload — эффективный пароль = password \x00 license_key, так что
    // без правильного ключа расшифровать .aura невозможно даже зная пароль.
    license_key: Option<&str>,
) -> Result<(), String> {
    let effective_pass: Option<String> = match (password, license_key) {
        (Some(pw), Some(lk)) => Some(format!("{}\x00{}", pw, lk)),
        (Some(pw), None) => Some(pw.to_string()),
        _ => None,
    };
    let secret = effective_pass
        .as_deref()
        .map(|p| auraarc_core::aura::AuraSecret::Password(p.to_string()));
    let (index, _, _) =
        auraarc_core::aura::open_index_secret(arc, secret.as_ref()).map_err(|e| e.to_string())?;
    auraarc_core::aura::extract_aura(arc, target, &index, effective_pass.as_deref())
}

/// Краткий размер (КиБ/МиБ) для подписи прогресса.
pub fn fmt_bytes(v: u64) -> String {
    if v >= 1024 * 1024 {
        format!("{:.1} МиБ", v as f64 / (1024.0 * 1024.0))
    } else if v >= 1024 {
        format!("{:.0} КиБ", v as f64 / 1024.0)
    } else {
        format!("{v} Б")
    }
}

/// Распаковка с окном прогресса (если включено) или напрямую.
pub fn extract_with_progress(
    temp_arc: &std::path::Path,
    target: &std::path::Path,
    silent: bool,
    setup: &SfxSetup,
    // раунд 56: пароль payload (зашифрованный установщик)
    password: Option<&str>,
    // Аудит 2026-12-13 (К-3): лицензионный ключ для привязки к DEK payload
    license_key: Option<&str>,
) -> Result<(), String> {
    extract_with_progress_ui(
        temp_arc,
        target,
        silent,
        setup,
        password,
        license_key,
        &setup.extract_title,
        &setup.title,
    )
}

/// Распаковка с прогрессом и заданными заголовком/начальной подписью окна.
/// Обычный SFX использует значения из конфига; Lite может показать терминологию
/// распаковки, не меняя конфигурацию пакета.
pub fn extract_with_progress_ui(
    temp_arc: &std::path::Path,
    target: &std::path::Path,
    silent: bool,
    setup: &SfxSetup,
    password: Option<&str>,
    // Аудит 2026-12-13 (К-3): лицензионный ключ для привязки к DEK payload
    license_key: Option<&str>,
    window_title: &str,
    initial_label: &str,
) -> Result<(), String> {
    if !silent && setup.progress {
        // Карточка прогресса GPUI (installer_ui::progress_begin); воркер
        // пишет в shared, view опрашивает его. Отмена из UI — флаг
        // installer_ui::progress_cancelled (cancel_check ниже).
        let shared = installer_ui::progress_begin(window_title, initial_label, setup.light);
        let (result_tx, result_rx) = mpsc::channel::<Result<(), String>>();
        let target2 = target.to_path_buf();
        let arc2 = temp_arc.to_path_buf();
        let pass_owned = password.map(|s| s.to_string());
        let key_owned = license_key.map(|s| s.to_string());
        // Эффективный пароль для прогресса (totals) и распаковки:
        // password \x00 license_key (К-3).
        let effective_pass: Option<String> = match (&pass_owned, &key_owned) {
            (Some(pw), Some(lk)) => Some(format!("{}\x00{}", pw, lk)),
            (Some(pw), None) => Some(pw.clone()),
            _ => None,
        };
        std::thread::spawn(move || {
            // SFX-03: детерминированный прогресс (по числу записей);
            // раунд 54: процент по байтам (гладкий) при известном объёме
            // Раунд 58 (48): totals напрямую из индекса .aura (без list_totals,
            // тянущего aura-arc)
            // Раунд 58 (69): тоталы прогресса тоже требуют секрет для
            // зашифрованного payload (иначе окно показывает неопределённость).
            let progress_secret = effective_pass
                .as_deref()
                .map(|p| auraarc_core::aura::AuraSecret::Password(p.to_string()));
            let totals = auraarc_core::aura::open_index_secret(&arc2, progress_secret.as_ref())
                .ok()
                .map(|(idx, _, _)| {
                    let files = idx.files.iter().filter(|f| !f.is_dir);
                    let bytes: u64 = files.clone().map(|f| f.size).sum();
                    (bytes, files.count() as u64)
                });
            let (bytes_total, entries_total) = totals.unwrap_or((0, 0));
            // страж сессии держит scoped-обработчик до конца распаковки
            let _progress_scope = sfx_progress_scope(bytes_total, entries_total, &shared);
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                extract_sfx_payload(&arc2, &target2, effective_pass.as_deref(), key_owned.as_deref())
            }))
            .unwrap_or_else(|_| {
                if installer_ui::progress_cancelled() {
                    Err("Установка отменена".into())
                } else {
                    Err("Внутренняя ошибка распаковки (panic)".into())
                }
            });
            // Гонка на финише: «Отмена» нажата, когда распаковка уже
            // завершилась, но окно прогресса ещё не скрыто. Успех здесь —
            // всё равно отмена (частичные файлы в direct-режиме снесёт
            // политика очистки в main по флагу progress_cancelled).
            let res = if res.is_ok() && installer_ui::progress_cancelled() {
                Err("Установка отменена".into())
            } else {
                res
            };
            let _ = result_tx.send(res);
        });
        let result = result_rx
            .recv()
            .unwrap_or_else(|_| Err("Поток распаковки завершился аварийно".into()));
        installer_ui::progress_end();
        result
    } else {
        extract_sfx_payload(temp_arc, target, password, license_key)
    }
}

/// Есть ли в каталоге файлы/подкаталоги (не пуст ли он).
pub fn dir_has_files(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir)
        .map(|mut rd| rd.next().is_some())
        .unwrap_or(false)
}

/// Осиротевшие временные файлы прошлых установок (AuraArcSfx*): удаляем
/// всё старше часа — живая установка не пишет их дольше.
/// Раунд 58 (44): аудит S-6 — staging работающей установки (>1 ч) не
/// трогаем: если внутри каталога есть файл, записанный за последние
/// 15 минут, установка жива и пишет — пропускаем. Открытые файлы
/// (временный архив) Windows и так не даёт удалить (sharing mode).
pub fn cleanup_stale_sfx_temp() {
    const LIVE_WINDOW: std::time::Duration = std::time::Duration::from_secs(15 * 60);
    let tmp = std::env::temp_dir();
    if let Ok(rd) = std::fs::read_dir(&tmp) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if !name.starts_with("AuraArcSfx") {
                continue;
            }
            let old = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .map(|age| age > std::time::Duration::from_secs(3600))
                .unwrap_or(false);
            if !old {
                continue;
            }
            let p = e.path();
            if p.is_dir() {
                if dir_recently_written(&p, LIVE_WINDOW, 0) {
                    continue;
                }
                let _ = std::fs::remove_dir_all(&p);
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}

/// Есть ли в каталоге (с ограниченной глубиной) файл, записанный недавно.
fn dir_recently_written(dir: &std::path::Path, window: std::time::Duration, depth: u32) -> bool {
    if depth > 4 {
        return false;
    }
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten().any(|e| {
                let fresh = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .map(|age| age < window)
                    .unwrap_or(false);
                if fresh {
                    return true;
                }
                if e.path().is_dir() {
                    return dir_recently_written(&e.path(), window, depth + 1);
                }
                false
            })
        })
        .unwrap_or(false)
}

/// Разнести файлы из staging в target: skip=true — существующие пропускаются.
/// Раунд 58 (44): аудит L-3 — ошибка переноса больше не оставляет цель
/// частично обновлённой: перезаписанные файлы заранее переименовываются в
/// бэкап-имя рядом, при ошибке созданное удаляется, бэкапы возвращаются;
/// при успехе бэкапы стираются.
pub fn stage_move(
    staging: &std::path::Path,
    target: &std::path::Path,
    skip_existing: bool,
) -> Result<(), String> {
    struct Undo {
        created: Vec<std::path::PathBuf>,
        created_dirs: Vec<std::path::PathBuf>,
        // (бэкап-файл, цель) — цель была перезаписана, бэкап содержит оригинал
        backups: Vec<(std::path::PathBuf, std::path::PathBuf)>,
        next_bak: u64,
    }
    fn rec(
        src: &std::path::Path,
        dst: &std::path::Path,
        skip_existing: bool,
        undo: &mut Undo,
    ) -> Result<(), String> {
        for e in std::fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
            let d = dst.join(e.file_name());
            if e.path().is_dir() {
                let existed = d.exists();
                std::fs::create_dir_all(&d).map_err(|err| format!("{}: {err}", d.display()))?;
                if !existed {
                    undo.created_dirs.push(d.clone());
                }
                rec(&e.path(), &d, skip_existing, undo)?;
            } else if !(skip_existing && d.exists()) {
                if d.exists() {
                    // перезапись: оригинал сначала в бэкап (rename рядом)
                    let bak = d.with_file_name(format!(
                        "{}.aura_sfx_bak_{}",
                        e.file_name().to_string_lossy(),
                        undo.next_bak
                    ));
                    undo.next_bak += 1;
                    let _ = std::fs::remove_file(&bak);
                    std::fs::rename(&d, &bak)
                        .map_err(|err| format!("бэкап {}: {err}", d.display()))?;
                    undo.backups.push((bak, d.clone()));
                }
                std::fs::copy(e.path(), &d)
                    .map_err(|err| format!("{}: {err}", e.path().display()))?;
                undo.created.push(d);
            }
        }
        Ok(())
    }
    std::fs::create_dir_all(target).map_err(|e| e.to_string())?;
    let mut undo = Undo {
        created: Vec::new(),
        created_dirs: Vec::new(),
        backups: Vec::new(),
        next_bak: std::process::id() as u64,
    };
    match rec(staging, target, skip_existing, &mut undo) {
        Ok(()) => {
            // успех: бэкапы больше не нужны
            for (bak, _) in &undo.backups {
                let _ = std::fs::remove_file(bak);
            }
            Ok(())
        }
        Err(err) => {
            // откат: скопированное удаляем, оригиналы возвращаем,
            // созданные каталоги снимаем снизу вверх (пустые)
            for p in &undo.created {
                let _ = std::fs::remove_file(p);
            }
            for (bak, d) in &undo.backups {
                let _ = std::fs::remove_file(d);
                let _ = std::fs::rename(bak, d);
            }
            for dir in undo.created_dirs.iter().rev() {
                let _ = std::fs::remove_dir(dir);
            }
            Err(err)
        }
    }
}

// ---------------------------------------------------------------------------
// Отмена установки (по образцу cliwin.rs CancelCleanup/snapshot_dest/
// delete_untracked): чистим только СОЗДАННЫЕ распаковкой файлы; каталог
// целиком не удаляем — в нём могли быть прежние файлы пользователя.
// ---------------------------------------------------------------------------

/// Снапшот существующего содержимого каталога (относительные пути).
pub fn snapshot_dest(dir: &std::path::Path) -> std::collections::HashSet<PathBuf> {
    let mut out = std::collections::HashSet::new();
    fn walk(
        base: &std::path::Path,
        cur: &std::path::Path,
        out: &mut std::collections::HashSet<PathBuf>,
    ) {
        let Ok(rd) = std::fs::read_dir(cur) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(rel) = p.strip_prefix(base) else {
                continue;
            };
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
pub fn delete_untracked(
    base: &std::path::Path,
    dir: &std::path::Path,
    keep: &std::collections::HashSet<PathBuf>,
) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(rel) = p.strip_prefix(base) else {
            continue;
        };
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

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("aura_sfx_stage_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn sealed_payload_requires_and_uses_password() {
        let base = tmp("sealed");
        let src = base.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.txt"), b"secret payload").unwrap();
        let arc = base.join("payload.aura");
        auraarc_core::aura::compress_aura_pw(&[src], &arc, 4, Some("pw1")).unwrap();
        let out = base.join("out");
        std::fs::create_dir_all(&out).unwrap();
        // Раунд 58 (69): без пароля футер запечатан — честная ошибка
        assert!(extract_sfx_payload(&arc, &out, None, None).is_err());
        // с паролем — индекс открывается, данные извлекаются
        extract_sfx_payload(&arc, &out, Some("pw1"), None).unwrap();
        assert_eq!(
            std::fs::read(out.join("src").join("a.txt")).unwrap(),
            b"secret payload"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn stage_move_rollback_restores_overwritten() {
        // Раунд 58 (44): аудит L-3 — ошибка переноса откатывает и созданное,
        // и перезаписанное
        let base = tmp("rb");
        let staging = base.join("staging");
        let target = base.join("target");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::create_dir_all(&target).unwrap();

        // прежний файл пользователя
        std::fs::write(target.join("a.txt"), b"original").unwrap();
        // в staging: перезапись a.txt + новый b.txt
        std::fs::write(staging.join("a.txt"), b"new content").unwrap();
        std::fs::write(staging.join("b.txt"), b"created").unwrap();

        // 1) счастливый путь: перенос проходит, бэкапы стираются
        let res = stage_move(&staging, &target, false);
        assert!(res.is_ok(), "перенос должен пройти: {res:?}");
        assert_eq!(std::fs::read(target.join("a.txt")).unwrap(), b"new content");
        assert!(
            !target
                .join(format!("a.txt.aura_sfx_bak_{}", std::process::id()))
                .exists(),
            "бэкап удалён после успеха"
        );
        assert_eq!(std::fs::read(target.join("b.txt")).unwrap(), b"created");

        // 2) ошибка посреди переноса: в target уже есть ФАЙЛ sub, а в
        // staging — каталог sub (create_dir_all падает); откат должен
        // вернуть перезаписанный файл и удалить созданное
        std::fs::write(staging.join("a.txt"), b"v2").unwrap();
        std::fs::create_dir_all(staging.join("sub")).unwrap();
        std::fs::write(staging.join("sub").join("c.bin"), b"x").unwrap();
        std::fs::write(target.join("sub"), b"not a dir").unwrap();
        let res = stage_move(&staging, &target, false);
        assert!(res.is_err(), "перенос должен упасть на sub");
        assert_eq!(
            std::fs::read(target.join("a.txt")).unwrap(),
            b"new content",
            "перезаписанный a.txt восстановлен из бэкапа"
        );
        assert!(
            target.join("b.txt").exists(),
            "откат вернул состояние ДО этого переноса: b.txt существовал (из 1-го переноса)"
        );
        assert_eq!(std::fs::read(target.join("sub")).unwrap(), b"not a dir");
        let _ = std::fs::remove_dir_all(&base);
    }
}
