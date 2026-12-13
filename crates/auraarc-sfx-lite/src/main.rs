//! AuraArc SFX-Lite — лёгкая CLI-заглушка распаковки (раунд 56 / L1).
//!
//! Без графического интерфейса: диалог выбора папки, пароль и
//! overwrite-вопрос — строки на stdin, прогресс — проценты в stderr.
//! Тихий режим /S, /D=<путь>, /P=<пароль> — как у полного установщика.
//! Формат файла — тот же, что у полного установщика:
//! [заглушка][архив .aura][конфиг][трейлер 64Б].
//! Без установочных шагов (лицензии, ярлыки, RunProgram).
//!
//! Крейт автономен (без auraarc-sfx и GPUI): ради минимального размера
//! стаба потоковые хелперы трейлера/staging дублируют common.rs полного
//! стаба в урезанном виде (без снапшота отмены — у CLI нет кнопки отмены;
//! разнос из staging по-прежнему атомарен через stage_move с откатом).

use auraarc_core::sfx::Trailer;
use std::io::Write;
use std::path::PathBuf;

fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    // 1. Свой файл: трейлер в хвосте, секции читаем потоково (пик RAM
    //    не зависит от размера вшитого архива)
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => return fail("AuraArc", &format!("Не удалось определить путь: {e}")),
    };
    let Ok(mut exe_f) = std::fs::File::open(&exe) else {
        return fail("AuraArc", "Не удалось прочитать файл установщика");
    };
    let exe_len = match exe_f.metadata().map(|m| m.len()) {
        Ok(l) => l,
        Err(e) => return fail("AuraArc", &format!("Не удалось прочитать файл: {e}")),
    };
    const TAIL_MAX: u64 = 64 * 1024;
    let tail_len = exe_len.min(TAIL_MAX) as usize;
    let mut tail = vec![0u8; tail_len];
    if std::io::Seek::seek(
        &mut exe_f,
        std::io::SeekFrom::Start(exe_len - tail_len as u64),
    )
    .is_err()
        || std::io::Read::read_exact(&mut exe_f, &mut tail).is_err()
    {
        return fail("AuraArc", "Не удалось прочитать файл установщика");
    }
    let Some(trailer) = Trailer::parse(&tail) else {
        return fail(
            "AuraArc",
            "Это не установщик AuraArc: трейлер не найден.\nФайл должен быть собран приложением AuraArc (SFX).",
        );
    };

    // CRC32 по архиву+конфигу (защита от повреждённого файла)
    let mut crc_state = auraarc_core::sfx::crc32_begin();
    if let Err(e) = stream_range_crc(
        &mut exe_f,
        trailer.arc_offset,
        trailer.arc_len,
        &mut crc_state,
        None,
    ) {
        return fail("AuraArc", &e);
    }
    // CRC только по архиву (состояние до конфига) — им проверяется
    // временная копия при записи.
    let arc_only_crc = auraarc_core::sfx::crc32_finish(crc_state);
    if let Err(e) = stream_range_crc(
        &mut exe_f,
        trailer.cfg_offset,
        trailer.cfg_len,
        &mut crc_state,
        None,
    ) {
        return fail("AuraArc", &e);
    }
    let cfg_bytes = match read_range(&mut exe_f, trailer.cfg_offset, trailer.cfg_len) {
        Ok(b) => b,
        Err(e) => return fail("AuraArc", &e),
    };
    if auraarc_core::sfx::crc32_finish(crc_state) != trailer.crc32 {
        return fail(
            "AuraArc",
            "Файл установщика повреждён (не совпала контрольная сумма).\nПересоберите установщик или скачайте его заново.",
        );
    }
    let cfg_text = String::from_utf8_lossy(&cfg_bytes).to_string();
    // Раунд 59 (10.5): голова payload — из первого среза, где бы он ни лежал
    // (встроенный диапазон / внешний файл / первый том рядом). Точная
    // диагностика отсутствующего тома — на этапе сборки ниже.
    let payload_cfg = auraarc_core::sfx::SfxConfig::parse(&cfg_text);
    let arc_head =
        auraarc_core::sfx::read_sfx_payload_head(&exe, &trailer, &payload_cfg, 16 * 1024)
            .unwrap_or_default();

    // 2. Аргументы: /S (тихо — распаковать в каталог по умолчанию), /D=путь,
    //    /P=пароль payload, /?
    let mut silent = false;
    let mut dir_override: Option<PathBuf> = None;
    let mut arg_password: Option<String> = None;
    for a in std::env::args().skip(1) {
        let lower = a.to_lowercase();
        if lower == "/s" || lower == "--silent" || lower == "-s" {
            silent = true;
        } else if lower.starts_with("/d=") {
            // Снимаем кавычки (/D="C:\dir"), отбрасываем пустые значения,
            // относительный путь резолвим от каталога установщика.
            let raw = a[3..].trim();
            let unquoted = raw
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(raw);
            if unquoted.is_empty() {
                continue;
            }
            let p = PathBuf::from(unquoted);
            if p.is_absolute() {
                dir_override = Some(p);
            } else {
                let exe_dir = std::env::current_exe()
                    .ok()
                    .and_then(|e| e.parent().map(|d| d.to_path_buf()))
                    .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
                dir_override = Some(exe_dir.join(p));
            }
        } else if lower.starts_with("/p=") || lower.starts_with("/password=") {
            let eq = a.find('=').unwrap_or(0);
            arg_password = Some(a[eq + 1..].to_string());
        } else if lower == "/?" || lower == "--help" || lower == "-h" {
            println!(
                "AuraArc SFX (лёгкий) — распаковка архива\n\nКлючи:\n  /S          — распаковать без диалогов\n  /D=<путь>   — задать каталог распаковки\n  /P=<пароль> — пароль зашифрованного архива\n  /?          — эта справка"
            );
            return 0;
        }
    }

    let setup = auraarc_core::sfx::SfxConfig::parse(&cfg_text);
    let configured_title = setup.title.trim();
    let extraction_title = if configured_title.is_empty() {
        "Распаковка архива".to_string()
    } else {
        format!("Распаковка — {configured_title}")
    };
    if setup.silent {
        silent = true;
    }
    cleanup_stale_sfx_temp();

    // 3. Каталог распаковки: /D= → тихий (шаблон из конфига) → запрос.
    //    «*» в конце шаблона (как в полном установщике) — спрашивать.
    let (base, ask_user) = match setup.install_path.strip_suffix('*') {
        Some(b) => (b.to_string(), true),
        None => (setup.install_path.clone(), false),
    };
    let target: PathBuf = match dir_override {
        Some(d) => d,
        None if silent => PathBuf::from(expand_env_cli(&base)),
        None if ask_user => {
            let shown = expand_env_cli(&base);
            match prompt_target(&shown) {
                Some(dir) => dir,
                None => return 1602, // отмена
            }
        }
        None => PathBuf::from(expand_env_cli(&base)),
    };
    if let Err(e) = std::fs::create_dir_all(&target) {
        return fail(
            &extraction_title,
            &format!("Не удалось создать каталог {}: {e}", target.display()),
        );
    }

    // 4. Архив из тела установщика → временный файл (потоково, уникальное
    //    имя — tempfile удаляет файл сам на выходе/панике)
    let ext = archive_format_ext(&arc_head);
    let temp_arc_path = match tempfile::Builder::new()
        .prefix("AuraArcSfx.")
        .suffix(&format!(".{ext}"))
        .tempfile_in(std::env::temp_dir())
    {
        Ok(f) => f.into_temp_path(),
        Err(e) => {
            return fail(
                &extraction_title,
                &format!("Не удалось создать временный файл: {e}"),
            )
        }
    };
    let temp_arc = temp_arc_path.to_path_buf();
    // Раунд 59 (10.5): разрезанный/внешний payload собирается из срезов
    // (целостность каждого внешнего тома — BLAKE3 при сборке); CRC32 копии
    // сверяется только для встроенного однофайлового payload, как раньше.
    let split_payload = trailer.flags
        & (auraarc_core::sfx::FLAG_PAYLOAD_MULTI | auraarc_core::sfx::FLAG_PAYLOAD_EXTERNAL)
        != 0;
    if split_payload {
        let assembled = (|| -> Result<(), String> {
            let mut temp_file = std::fs::File::create(&temp_arc)
                .map_err(|e| format!("Не удалось создать временный файл: {e}"))?;
            auraarc_core::sfx::assemble_sfx_payload(&exe, &trailer, &setup, &mut temp_file)?;
            temp_file.sync_all().map_err(|e| e.to_string())?;
            Ok(())
        })();
        if let Err(e) = assembled {
            let _ = std::fs::remove_file(&temp_arc);
            return fail(&extraction_title, &e);
        }
    } else {
        // CRC копии сверяется с контрольной суммой архивного диапазона
        let mut arc_copy_crc = auraarc_core::sfx::crc32_begin();
        if let Err(e) = stream_range_crc(
            &mut exe_f,
            trailer.arc_offset,
            trailer.arc_len,
            &mut arc_copy_crc,
            Some(&temp_arc),
        ) {
            let _ = std::fs::remove_file(&temp_arc);
            return fail(
                &extraction_title,
                &format!("Не удалось создать временный файл: {e}"),
            );
        }
        if auraarc_core::sfx::crc32_finish(arc_copy_crc) != arc_only_crc {
            let _ = std::fs::remove_file(&temp_arc);
            return fail(
                &extraction_title,
                "Файл установщика повреждён (не совпала контрольная сумма копии архива).",
            );
        }
    }

    // 5. Пароль payload (зашифрованный архив): спросить до распаковки.
    //    Payload стаба — всегда .aura: проверяем флаг трейлера (aura_encrypted).
    let need_pw = auraarc_core::archives::aura_encrypted(&temp_arc);
    let payload_pass: Option<String> = if !need_pw {
        None
    } else {
        match arg_password {
            Some(p) if !p.is_empty() => Some(p),
            _ if silent => {
                let _ = std::fs::remove_file(&temp_arc);
                return fail(
                    &extraction_title,
                    "Архив защищён паролем. В тихом режиме укажите его ключом /P=<пароль>.",
                );
            }
            _ => {
                let mut pass = None;
                for _ in 0..3 {
                    match prompt_password() {
                        Some(p) if !p.is_empty() => {
                            pass = Some(p);
                            break;
                        }
                        _ => continue, // пустой ввод/EOF — ещё раз
                    }
                }
                let Some(p) = pass else {
                    let _ = std::fs::remove_file(&temp_arc);
                    return 1602;
                };
                Some(p)
            }
        }
    };

    // 6. Распаковка. overwrite: 1 — перезаписывать напрямую; 0 — спросить
    //    (да/нет/отмена); 2 — пропускать существующие. Варианты 0/2 идут
    //    через staging-каталог с ручным разносом.
    let overwrite_mode = setup.overwrite.min(2);
    let result = if overwrite_mode == 1 {
        extract_with_progress_cli(
            &temp_arc,
            &target,
            silent,
            setup.progress,
            payload_pass.as_deref(),
        )
    } else {
        let staging_dir = tempfile::Builder::new()
            .prefix("AuraArcSfxOut.")
            .tempdir_in(std::env::temp_dir());
        let staging_dir = match staging_dir {
            Ok(d) => d,
            Err(e) => {
                let _ = std::fs::remove_file(&temp_arc);
                return fail(
                    &extraction_title,
                    &format!("Не удалось создать временный каталог: {e}"),
                );
            }
        };
        let staging = staging_dir.path().to_path_buf();
        let res = extract_with_progress_cli(
            &temp_arc,
            &staging,
            silent,
            setup.progress,
            payload_pass.as_deref(),
        );
        if let Err(e) = res {
            let _ = std::fs::remove_dir_all(&staging);
            Err(e)
        } else {
            let mut skip_existing = overwrite_mode == 2;
            if overwrite_mode == 0 && dir_has_files(&target) && !silent {
                match prompt_overwrite(&target) {
                    Some(true) => skip_existing = false,
                    Some(false) => skip_existing = true,
                    None => {
                        // отмена: цель ещё не тронута (staging не разнесён)
                        let _ = std::fs::remove_dir_all(&staging);
                        let _ = std::fs::remove_file(&temp_arc);
                        println!("Распаковка отменена");
                        return 1602;
                    }
                }
            }
            let move_res = stage_move(&staging, &target, skip_existing);
            let _ = std::fs::remove_dir_all(&staging);
            move_res
        }
    };

    let _ = std::fs::remove_file(&temp_arc);

    if let Err(e) = result {
        return fail(&extraction_title, &format!("Ошибка распаковки: {e}"));
    }

    // 7. Финальное сообщение (только не в тихом режиме)
    if !silent && !setup.finish_message.is_empty() {
        println!("{}", setup.finish_message);
    }
    0
}

fn fail(title: &str, msg: &str) -> i32 {
    if title.is_empty() || title == "AuraArc" {
        eprintln!("Ошибка: {msg}");
    } else {
        eprintln!("{title}: {msg}");
    }
    1
}

// ---------------------------------------------------------------------------
// CLI-взаимодействие (stdin)
// ---------------------------------------------------------------------------

/// Прочитать одну строку с stdin после приглашения; None — EOF/ошибка.
fn prompt_line(label: &str) -> Option<String> {
    print!("{label}");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim().to_string()),
    }
}

/// Запрос каталога распаковки; пустой ввод — каталог по умолчанию.
fn prompt_target(default: &str) -> Option<PathBuf> {
    let label = format!("Выберите папку для распаковки архива [{default}]: ");
    let line = prompt_line(&label)?;
    if line.is_empty() {
        return Some(PathBuf::from(default));
    }
    let unquoted = line
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(&line);
    if unquoted.is_empty() {
        Some(PathBuf::from(default))
    } else {
        Some(PathBuf::from(unquoted))
    }
}

/// Запрос пароля. NB: ввод виден на экране (CLI без маскировки) —
/// для скрытности используйте /P=<пароль>.
fn prompt_password() -> Option<String> {
    prompt_line("Архив защищён паролем. Введите пароль: ")
}

/// Overwrite-вопрос: Some(true) — заменить, Some(false) — пропускать,
/// None — отмена (или EOF/нераспознанный ответ после повторов).
fn prompt_overwrite(target: &std::path::Path) -> Option<bool> {
    println!("Каталог распаковки не пуст: {}", target.display());
    for _ in 0..3 {
        let label = "Заменить существующие файлы? [да/нет/отмена] (Enter — да): ";
        let answer = prompt_line(label)?;
        let a = answer.to_lowercase();
        if a.is_empty() || a == "да" || a == "yes" || a == "y" || a == "д" {
            return Some(true);
        }
        if a == "нет" || a == "no" || a == "n" {
            return Some(false);
        }
        if a == "отмена" || a == "cancel" || a == "о" {
            return None;
        }
        println!("Не понял ответ — введите «да», «нет» или «отмена»");
    }
    None
}

// ---------------------------------------------------------------------------
// Потоковые хелперы трейлера (урезанная копия common.rs полного стаба)
// ---------------------------------------------------------------------------

/// Расширение по магической сигнатуре (детекторы форматов смотрят на
/// расширение временного файла).
fn archive_format_ext(b: &[u8]) -> &'static str {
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
fn read_range(f: &mut std::fs::File, off: u64, len: u64) -> Result<Vec<u8>, String> {
    use std::io::{Read, Seek, SeekFrom};
    f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; len as usize];
    f.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}

/// Потоково пройти секцию блоками по 64 КБ, обновляя CRC; при Some(path)
/// параллельно записывая в файл (пик RAM не зависит от размера секции).
fn stream_range_crc(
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

/// Раскрыть %VAR% (CLI-версия expand_env полного стаба, чистый Rust).
fn expand_env_cli(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// Краткий размер (КиБ/МиБ) для подписи прогресса.
fn fmt_bytes(v: u64) -> String {
    if v >= 1024 * 1024 {
        format!("{:.1} МиБ", v as f64 / (1024.0 * 1024.0))
    } else if v >= 1024 {
        format!("{:.0} КиБ", v as f64 / 1024.0)
    } else {
        format!("{v} Б")
    }
}

/// Распаковка payload (.aura напрямую через собственный движок; запечатанный
/// payload требует секрет — пароль открывает индекс).
fn extract_payload(
    arc: &std::path::Path,
    target: &std::path::Path,
    password: Option<&str>,
) -> Result<(), String> {
    let secret = password.map(|p| auraarc_core::aura::AuraSecret::Password(p.to_string()));
    let (index, _, _) =
        auraarc_core::aura::open_index_secret(arc, secret.as_ref()).map_err(|e| e.to_string())?;
    auraarc_core::aura::extract_aura(arc, target, &index, password)
}

/// Распаковка с CLI-прогрессом в stderr (если не тихо и progress включён в
/// конфиге): воркер печатает процент/файл по мере изменения permille.
fn extract_with_progress_cli(
    temp_arc: &std::path::Path,
    target: &std::path::Path,
    silent: bool,
    progress_enabled: bool,
    password: Option<&str>,
) -> Result<(), String> {
    if silent || !progress_enabled {
        return extract_payload(temp_arc, target, password);
    }
    let (result_tx, result_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let arc2 = temp_arc.to_path_buf();
    let target2 = target.to_path_buf();
    let pass_owned = password.map(|s| s.to_string());
    std::thread::spawn(move || {
        let progress_secret = pass_owned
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
        let _progress_scope = cli_progress_scope(bytes_total, entries_total);
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            extract_payload(&arc2, &target2, pass_owned.as_deref())
        }))
        .unwrap_or_else(|_| Err("Внутренняя ошибка распаковки (panic)".into()));
        let _ = result_tx.send(res);
    });
    let result = result_rx
        .recv()
        .unwrap_or_else(|_| Err("Поток распаковки завершился аварийно".into()));
    eprintln!();
    result
}

/// CLI-аналог sfx_progress_scope: процент по байтам, подпись — файл + байты;
/// печать в stderr при изменении permille. Отмены нет (Ctrl+C — обычный
/// терминальный механизм, staging при этом просто остаётся во временной
/// папке и вычищается следующим запуском).
fn cli_progress_scope(bytes_total: u64, entries_total: u64) -> aura_arc::progress::ProgressScope {
    use std::sync::atomic::{AtomicU32, Ordering};
    static LAST_PERMILLE: AtomicU32 = AtomicU32::new(u32::MAX);
    LAST_PERMILLE.store(0, Ordering::SeqCst);
    let handler: aura_arc::progress::ProgressHandler =
        std::sync::Arc::new(move |info: &aura_arc::progress::ProgressInfo| {
            let permille = if bytes_total > 0 {
                (info.bytes_done.min(bytes_total) * 1000 / bytes_total) as u32
            } else if entries_total > 0 {
                (info.index.min(entries_total) * 1000 / entries_total) as u32
            } else {
                0
            };
            if LAST_PERMILLE.swap(permille, Ordering::SeqCst) == permille {
                return;
            }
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
            eprint!("\r{text}");
            let _ = std::io::stderr().flush();
        });
    aura_arc::progress::ProgressSession::with_cancel_check(handler, None).enter()
}

/// Есть ли в каталоге файлы/подкаталоги (не пуст ли он).
fn dir_has_files(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir)
        .map(|mut rd| rd.next().is_some())
        .unwrap_or(false)
}

/// Разнести файлы из staging в target: skip=true — существующие пропускаются.
/// Ошибка переноса откатывает созданное и возвращает перезаписанное из
/// бэкапов (как в полном стабе).
fn stage_move(
    staging: &std::path::Path,
    target: &std::path::Path,
    skip_existing: bool,
) -> Result<(), String> {
    struct Undo {
        created: Vec<std::path::PathBuf>,
        created_dirs: Vec<std::path::PathBuf>,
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
            for (bak, _) in &undo.backups {
                let _ = std::fs::remove_file(bak);
            }
            Ok(())
        }
        Err(err) => {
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

/// Осиротевшие временные файлы прошлых установок (AuraArcSfx*): удаляем
/// всё старше часа, кроме живых staging (файл, записанный за последние
/// 15 минут внутри каталога, означает работающую установку).
fn cleanup_stale_sfx_temp() {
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

#[cfg(test)]
mod tests {
    use super::{expand_env_cli, stage_move};

    #[test]
    fn expand_env_cli_known_and_unknown() {
        std::env::set_var("AURAARC_SFXLITE_TEST_VAR", "v1");
        assert_eq!(expand_env_cli("a %AURAARC_SFXLITE_TEST_VAR% b"), "a v1 b");
        assert_eq!(
            expand_env_cli("%AURAARC_SFXLITE_NOPE_42%"),
            "%AURAARC_SFXLITE_NOPE_42%"
        );
        std::env::remove_var("AURAARC_SFXLITE_TEST_VAR");
    }

    #[test]
    fn stage_move_skip_and_replace() {
        let base = std::env::temp_dir().join(format!("aura_sfxlite_stage_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let staging = base.join("staging");
        let target = base.join("target");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("a.txt"), b"old").unwrap();
        std::fs::write(staging.join("a.txt"), b"new").unwrap();
        std::fs::write(staging.join("b.txt"), b"b").unwrap();
        // skip: существующий не трогаем, новый добавляется
        stage_move(&staging, &target, true).unwrap();
        assert_eq!(std::fs::read(target.join("a.txt")).unwrap(), b"old");
        assert_eq!(std::fs::read(target.join("b.txt")).unwrap(), b"b");
        // replace
        stage_move(&staging, &target, false).unwrap();
        assert_eq!(std::fs::read(target.join("a.txt")).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&base);
    }
}
