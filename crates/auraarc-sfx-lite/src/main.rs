// GUI-подсистема: заглушка не должна открывать консоль
#![cfg_attr(windows, windows_subsystem = "windows")]
//! AuraArc SFX-Lite — лёгкая заглушка распаковки (раунд 56 / L1).
//!
//! Стиль 7-Zip/WinRAR: диалог «Распаковать в…», окно прогресса с отменой,
//! overwrite-вопрос (Да/Нет/Отмена), тихий режим /S, /D=<путь>.
//! Формат файла — тот же, что у полного установщика:
//! [PE-заглушка][архив .aura][конфиг][трейлер 64Б].
//! Без установочных шагов (лицензии, ярлыки, RunProgram).

#[cfg(windows)]
use auraarc_core::sfx::Trailer;
#[cfg(windows)]
use auraarc_sfx::common::*;
#[cfg(windows)]
use auraarc_sfx::config;
#[cfg(windows)]
use auraarc_sfx::installer_ui;
#[cfg(windows)]
use std::path::PathBuf;

/// Не-Windows: лёгкая заглушка — Windows PE по построению.
#[cfg(not(windows))]
fn main() {
    eprintln!("AuraArc SFX-Lite: заглушка доступна только на Windows");
    std::process::exit(1);
}

#[cfg(windows)]
fn main() {
    let code = run();
    std::process::exit(code);
}

#[cfg(windows)]
fn run() -> i32 {
    unsafe {
        use windows::Win32::UI::HiDpi::*;
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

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
    // Раунд 58 (44): аудит L-5 — CRC только по архиву (состояние до
    // конфига) запоминаем: им проверяется временная копия при записи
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
    let arc_head = match read_range(
        &mut exe_f,
        trailer.arc_offset,
        trailer.arc_len.min(16 * 1024),
    ) {
        Ok(b) => b,
        Err(e) => return fail("AuraArc", &e),
    };
    let cfg_text = String::from_utf8_lossy(&cfg_bytes).to_string();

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
            // Раунд 58 (44): аудит L-2 — снимаем кавычки (/D="C:\dir"),
            // отбрасываем пустые значения, относительный путь резолвим
            // от каталога установщика (при elevate CWD — System32)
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
            installer_ui::info_box(
                "AuraArc SFX",
                "AuraArc SFX (лёгкий) — распаковка архива\n\nКлючи:\n  /S          — распаковать без диалогов\n  /D=<путь>   — задать каталог распаковки\n  /P=<пароль> — пароль зашифрованного архива\n  /?          — эта справка",
            );
            return 0;
        }
    }

    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
    }

    let setup = config::parse(&cfg_text);
    let configured_title = setup.title.trim();
    let extraction_title = if configured_title.is_empty() {
        "Распаковка архива".to_string()
    } else {
        format!("Распаковка — {configured_title}")
    };
    // раунд 57: иконка окон установщика из конфига (base64 PNG/ICO)
    installer_ui::set_window_icon_bytes(&setup.icon_bytes);
    if setup.silent {
        silent = true;
    }
    cleanup_stale_sfx_temp();

    // 3. Каталог распаковки: /D= → тихий (шаблон из конфига) → диалог.
    //    «*» в конце шаблона (как в полном установщике) — спрашивать.
    let (base, ask_user) = match setup.install_path.strip_suffix('*') {
        Some(b) => (b.to_string(), true),
        None => (setup.install_path.clone(), false),
    };
    let target: PathBuf = match dir_override {
        Some(d) => d,
        None if silent => PathBuf::from(installer_ui::expand_env(&base)),
        None if ask_user => {
            let shown = installer_ui::expand_env(&base);
            match installer_ui::ask_extract(
                &extraction_title,
                "Выберите папку для распаковки архива:",
                &shown,
                setup.light,
                &setup.image_bmp,
            ) {
                Some(dir) => PathBuf::from(dir),
                None => return 1602, // отмена
            }
        }
        None => PathBuf::from(installer_ui::expand_env(&base)),
    };
    if let Err(e) = std::fs::create_dir_all(&target) {
        return fail(
            &extraction_title,
            &format!("Не удалось создать каталог {}: {e}", target.display()),
        );
    }

    // 4. Архив из тела установщика → временный файл (потоково)
    // Раунд 58 (44): аудит L-1 — предсказуемое имя AuraArcSfx_<pid> —
    // TOCTOU и конфликт параллельных экземпляров; tempfile с уникальным
    // именем, файл удаляется сам при выходе (в т.ч. при панике)
    let ext = archive_format_ext(&arc_head);
    // TempPath живёт до конца main: удаляет файл на выходе/панике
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
    // Раунд 58 (44): аудит L-5 — CRC копии сверяется с контрольной суммой
    // архивного диапазона, а не пишется в нулевой буфер впустую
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

    // 5. Пароль payload (зашифрованный архив): спросить до распаковки.
    // Раунд 58 (48): payload стаба — всегда .aura (раунд 54): проверяем
    // только флаг трейлера (aura_encrypted). Генерический password_required
    // тянет aura-arc (7z/cab/tar-экстракторы) в бинарник — стаб разжирался
    // вдвое против полного установщика.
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
                    match installer_ui::input_card(
                        &extraction_title,
                        "Архив защищён паролем. Введите пароль:",
                        true,
                        setup.light,
                    ) {
                        Some(p) if !p.is_empty() => {
                            pass = Some(p);
                            break;
                        }
                        _ => continue, // пустой ввод — ещё раз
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
    //    (Да/Нет/Отмена, 7z-стиль); 2 — пропускать существующие. Варианты 0/2
    //    идут через staging-каталог с ручным разносом.
    let overwrite_mode = setup.overwrite.min(2);
    let cancellable = !silent && setup.progress;
    // Раунд 58 (44): аудит L-4 — старый флаг отмены не трактуется как
    // отмена новой операции
    installer_ui::reset_progress_cancelled();
    let keep = if cancellable {
        snapshot_dest(&target)
    } else {
        std::collections::HashSet::new()
    };
    let result = if overwrite_mode == 1 {
        extract_with_progress_ui(
            &temp_arc,
            &target,
            silent,
            &setup,
            payload_pass.as_deref(),
            &extraction_title,
            "Подготовка распаковки…",
        )
    } else {
        // Раунд 58 (44): аудит L-1 — staging-каталог тоже уникальный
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
        let res = extract_with_progress_ui(
            &temp_arc,
            &staging,
            silent,
            &setup,
            payload_pass.as_deref(),
            &extraction_title,
            "Подготовка распаковки…",
        );
        if let Err(e) = res {
            let _ = std::fs::remove_dir_all(&staging);
            Err(e)
        } else {
            let mut skip_existing = overwrite_mode == 2;
            if overwrite_mode == 0 && dir_has_files(&target) && !silent {
                match installer_ui::ask3(
                    &extraction_title,
                    "Каталог распаковки не пуст.\n\n«Да» — заменить существующие файлы,\n«Нет» — пропускать существующие,\n«Отмена» — прервать распаковку.",
                ) {
                    Some(true) => skip_existing = false,
                    Some(false) => skip_existing = true,
                    None => {
                        // отмена: чистим staging и созданное (пока ничего
                        // не разнесено — цель не тронута)
                        let _ = std::fs::remove_dir_all(&staging);
                        let _ = std::fs::remove_file(&temp_arc);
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
        if installer_ui::progress_cancelled() {
            // отмена из окна прогресса: удаляем только созданные файлы
            delete_untracked(&target, &target, &keep);
            return 1602;
        }
        return fail(&extraction_title, &format!("Ошибка распаковки: {e}"));
    }

    // 7. Финальная карточка (только не в тихом режиме)
    if !silent && !setup.finish_message.is_empty() {
        installer_ui::finish_card(
            &extraction_title,
            &setup.finish_message,
            setup.light,
            &setup.image_bmp,
        );
    }
    0
}

#[cfg(windows)]
fn fail(title: &str, msg: &str) -> i32 {
    installer_ui::error_box(title, msg);
    1
}
