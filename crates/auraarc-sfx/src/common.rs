//! Общий код SFX-стабов: потоковые хелперы трейлера, окно прогресса,
//! разнос staging, политика отмены (CancelCleanup). Используется полным
//! стабом и лёгким (auraarc-sfx-lite, L1).

use crate::config::SfxSetup;
use crate::installer_ui;
use std::path::PathBuf;
use std::sync::mpsc;

/// HWND окна прогресса для воркера (HWND не Send — через isize).
static PROGRESS_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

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
        Some(p) => Some(
            std::fs::File::create(p)
                .map_err(|e| format!("{}: {e}", p.display()))?,
        ),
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

/// Хук прогресса воркера: обновляет окно и проверяет отмену (по образцу
/// cliwin.rs: отмена прерывает работу развёртыванием паники, пойманной
/// catch_unwind в extract_with_progress).
pub fn sfx_progress_hook(bytes_total: u64, entries_total: u64) {
    aura_arc::progress::set_progress_handler(Some(std::sync::Arc::new(
        move |info: &aura_arc::progress::ProgressInfo| {
            if installer_ui::progress_cancelled() {
                // граница файлов — рабочая точка прерывания, как в cliwin.rs
                panic!("AuraArc: установка отменена пользователем");
            }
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
            installer_ui::post_progress(
                windows::Win32::Foundation::HWND(
                    PROGRESS_HWND.load(std::sync::atomic::Ordering::SeqCst) as *mut core::ffi::c_void,
                ),
                permille,
                &text,
            );
        },
    )));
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
) -> Result<(), String> {
    extract_with_progress_ui(
        temp_arc,
        target,
        silent,
        setup,
        password,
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
    window_title: &str,
    initial_label: &str,
) -> Result<(), String> {
    if !silent && setup.progress {
        let (hwnd, _prog) =
            installer_ui::create_progress_window(window_title, initial_label, setup.light);
        let (result_tx, result_rx) = mpsc::channel::<Result<(), String>>();
        PROGRESS_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::SeqCst);
        let target2 = target.to_path_buf();
        let arc2 = temp_arc.to_path_buf();
        let pass_owned = password.map(|s| s.to_string());
        std::thread::spawn(move || {
            // SFX-03: детерминированный прогресс (по числу записей);
            // раунд 54: процент по байтам (гладкий) при известном объёме
            let totals = auraarc_core::archives::list_totals(&arc2, None);
            let (bytes_total, entries_total) = totals.unwrap_or((0, 0));
            sfx_progress_hook(bytes_total, entries_total);
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match pass_owned.as_deref() {
                    Some(p) => {
                        auraarc_core::archives::extract_with_password(&arc2, &target2, Some(p))
                    }
                    None => auraarc_core::archives::extract(&arc2, &target2),
                }
            }))
            .unwrap_or_else(|_| {
                if installer_ui::progress_cancelled() {
                    Err("Установка отменена".into())
                } else {
                    Err("Внутренняя ошибка распаковки (panic)".into())
                }
            });
            let _ = result_tx.send(res);
            let hwnd = windows::Win32::Foundation::HWND(
                PROGRESS_HWND.load(std::sync::atomic::Ordering::SeqCst) as *mut core::ffi::c_void,
            );
            installer_ui::post_finished(hwnd);
        });
        installer_ui::pump_until_finished();
        installer_ui::close_window(hwnd);
        result_rx
            .recv()
            .unwrap_or_else(|_| Err("Поток распаковки завершился аварийно".into()))
    } else {
        match password {
            Some(p) => auraarc_core::archives::extract_with_password(temp_arc, target, Some(p)),
            None => auraarc_core::archives::extract(temp_arc, target),
        }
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
pub fn cleanup_stale_sfx_temp() {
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
                let _ = std::fs::remove_dir_all(&p);
            } else {
                let _ = std::fs::remove_file(&p);
            }
        }
    }
}

/// Разнести файлы из staging в target: skip=true — существующие пропускаются.
pub fn stage_move(
    staging: &std::path::Path,
    target: &std::path::Path,
    skip_existing: bool,
) -> Result<(), String> {
    fn rec(src: &std::path::Path, dst: &std::path::Path, skip_existing: bool) -> Result<(), String> {
        for e in std::fs::read_dir(src).map_err(|e| e.to_string())?.flatten() {
            let d = dst.join(e.file_name());
            if e.path().is_dir() {
                std::fs::create_dir_all(&d).map_err(|err| format!("{}: {err}", d.display()))?;
                rec(&e.path(), &d, skip_existing)?;
            } else if !(skip_existing && d.exists()) {
                std::fs::copy(e.path(), &d)
                    .map_err(|err| format!("{}: {err}", e.path().display()))?;
            }
        }
        Ok(())
    }
    std::fs::create_dir_all(target).map_err(|e| e.to_string())?;
    rec(staging, target, skip_existing)
}

// ---------------------------------------------------------------------------
// Отмена установки (по образцу cliwin.rs CancelCleanup/snapshot_dest/
// delete_untracked): чистим только СОЗДАННЫЕ распаковкой файлы; каталог
// целиком не удаляем — в нём могли быть прежние файлы пользователя.
// ---------------------------------------------------------------------------

/// Снапшот существующего содержимого каталога (относительные пути).
pub fn snapshot_dest(dir: &std::path::Path) -> std::collections::HashSet<PathBuf> {
    let mut out = std::collections::HashSet::new();
    fn walk(base: &std::path::Path, cur: &std::path::Path, out: &mut std::collections::HashSet<PathBuf>) {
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
pub fn delete_untracked(
    base: &std::path::Path,
    dir: &std::path::Path,
    keep: &std::collections::HashSet<PathBuf>,
) {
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
