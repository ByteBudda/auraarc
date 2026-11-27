// GUI-подсистема: установщик не должен открывать консоль
#![windows_subsystem = "windows"]
//! AuraArc SFX — заглушка установщика.
//!
//! Формат файла: [PE-заглушка][7z/zip-архив][конфиг][трейлер 64Б]
//! (см. auraarc-core/src/sfx.rs). Запускается, спрашивает каталог,
//! распаковывает через totebag (чистый Rust, без 7z.dll), выполняет
//! RunProgram, создаёт ярлыки.

mod config;
mod installer_ui;

use auraarc_core::sfx::Trailer;
use std::path::PathBuf;
use std::sync::mpsc;

fn main() {
    let code = run();
    std::process::exit(code);
}

fn run() -> i32 {
    // DPI-aware: иначе система масштабирует отрисовку наших окон (размытие
    // и съехавшая раскладка на системах с DPI ≠ 96)
    unsafe {
        use windows::Win32::UI::HiDpi::*;
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    // 1. Открыть собственный файл: трейлер — в последних байтах, секции
    //    (7z.dll/архив/конфиг) читаются потоково блоками — пик RAM
    //    НЕ зависит от размера вшитого архива (SFX-02).
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => return fail("AuraArc", &format!("Не удалось определить путь: {e}")),
    };
    let mut exe_f = match std::fs::File::open(&exe) {
        Ok(f) => f,
        Err(e) => return fail("AuraArc", &format!("Не удалось прочитать файл: {e}")),
    };
    let exe_len = match exe_f.metadata().map(|m| m.len()) {
        Ok(l) => l,
        Err(e) => return fail("AuraArc", &format!("Не удалось прочитать файл: {e}")),
    };
    const TAIL_MAX: u64 = 64 * 1024;
    let tail_len = exe_len.min(TAIL_MAX) as usize;
    let mut tail = vec![0u8; tail_len];
    if std::io::Seek::seek(&mut exe_f, std::io::SeekFrom::Start(exe_len - tail_len as u64)).is_err()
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

    // Проверка CRC32 по dll+архив+конфиг (защита от повреждённого файла):
    // секции читаем блоками, обновляя CRC на лету — без копий в памяти
    let mut crc_state = auraarc_core::sfx::crc32_begin();
    if let Err(e) = stream_range_crc(&mut exe_f, trailer.dll_offset, trailer.dll_len, &mut crc_state, None) {
        return fail("AuraArc", &e);
    }
    if let Err(e) = stream_range_crc(&mut exe_f, trailer.arc_offset, trailer.arc_len, &mut crc_state, None) {
        return fail("AuraArc", &e);
    }
    let cfg_bytes = match read_range(&mut exe_f, trailer.cfg_offset, trailer.cfg_len) {
        Ok(b) => b,
        Err(e) => return fail("AuraArc", &e),
    };
    auraarc_core::sfx::crc32_feed(&mut crc_state, &cfg_bytes);
    if auraarc_core::sfx::crc32_finish(crc_state) != trailer.crc32 {
        return fail(
            "AuraArc",
            "Файл установщика повреждён (не совпала контрольная сумма).\nПересоберите установщик или скачайте его заново.",
        );
    }
    // голова архива — для детектора формата (первая запись секции)
    let arc_head = match read_range(&mut exe_f, trailer.arc_offset, trailer.arc_len.min(16 * 1024)) {
        Ok(b) => b,
        Err(e) => return fail("AuraArc", &e),
    };
    let cfg_text = String::from_utf8_lossy(&cfg_bytes).to_string();

    // 2. Аргументы: /S (тихо), /D=путь, /P=пароль payload, /KEY=ключ,
    //    /? — справка
    let mut silent = false;
    let mut dir_override: Option<PathBuf> = None;
    let mut elevated = false;
    let mut arg_password: Option<String> = None;
    let mut arg_key: Option<String> = None;
    for a in std::env::args().skip(1) {
        let lower = a.to_lowercase();
        if lower == "/s" || lower == "--silent" || lower == "-s" {
            silent = true;
        } else if lower == "/elevated" {
            elevated = true;
        } else if lower.starts_with("/d=") {
            // путь берём из исходного аргумента: регистр сохраняется
            dir_override = Some(PathBuf::from(&a[3..]));
        } else if lower.starts_with("/p=") || lower.starts_with("/password=") {
            // пароль payload берём из исходного аргумента (регистр)
            let eq = a.find('=').unwrap_or(0);
            arg_password = Some(a[eq + 1..].to_string());
        } else if lower.starts_with("/key=") {
            let eq = a.find('=').unwrap_or(0);
            arg_key = Some(a[eq + 1..].to_string());
        } else if lower == "/?" || lower == "--help" || lower == "-h" {
            installer_ui::info_box(
                "AuraArc SFX",
                "AuraArc SFX-установщик\n\nКлючи:\n  /S          — тихая установка без диалогов\n  /D=<путь>   — задать каталог установки\n  /P=<пароль> — пароль payload (зашифрованный установщик)\n  /KEY=<ключ> — лицензионный ключ\n  /?          — эта справка",
            );
            return 0;
        }
    }

    // 3. COM (диалоги, ярлыки)
    unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
    }

    // 4. Конфигурация
    let setup = config::parse(&cfg_text);
    if setup.silent {
        silent = true;
    }
    // DeleteTemp: чистим осиротевшие временные файлы прошлых установок
    // (от упавших/убитых копий), если флаг включён в конфигурации
    if setup.delete_temp {
        cleanup_stale_sfx_temp();
    }

    // 5. Права администратора: перезапуск с runas (один раз)
    if setup.elevation && !elevated {
        let self_path = exe.to_string_lossy().to_string();
        // перекавычиваем аргументы по правилам CommandLineToArgvW:
        // 1) с пробелами — в кавычках;
        // 2) хвостовые «\» перед закрывающей кавычкой удваиваются
        //    (иначе «\"» воспринимается как экранированная кавычка и
        //    /ELEVATED склеивается со значением пути);
        // 3) внутренние «"» экранируются как \"
        fn quote_arg(a: &str) -> String {
            if !a.contains(' ') && !a.contains('"') && !a.ends_with('\\') {
                return a.to_string();
            }
            let mut out = String::from("\"");
            let mut backslashes = 0usize;
            for ch in a.chars() {
                if ch == '\\' {
                    backslashes += 1;
                } else {
                    if ch == '"' {
                        // \" — экранируем кавычку вместе с накопленными \.
                        out.push_str("\\".repeat(backslashes + 1).as_str());
                        out.push('"');
                    } else {
                        out.push_str("\\".repeat(backslashes).as_str());
                        out.push(ch);
                    }
                    backslashes = 0;
                }
            }
            // хвостовые \ перед закрывающей кавычкой удваиваем
            out.push_str("\\".repeat(backslashes * 2).as_str());
            out.push('"');
            out
        }
        let params = std::env::args()
            .skip(1)
            .map(|a| quote_arg(&a))
            .collect::<Vec<_>>()
            .join(" ");
        let cmd = format!("\"{self_path}\" {params} /ELEVATED");
        return match installer_ui::run_program_verb("", &cmd, true, Some("runas")) {
            Ok(()) => 0,
            Err(e) => {
                // пользователь отменил UAC — код отмены 1602 (MSI)
                if e.contains("0x800704C7") || e.contains("отменена пользователем") {
                    return 1602;
                }
                fail(
                    &setup.title,
                    &format!("Не удалось получить права администратора: {e}"),
                )
            }
        };
    }

    // 5b. Лицензия (если задана): карточка «Принимаю/Отмена»
    if !silent && !setup.license.is_empty() {
        if !installer_ui::license_card(&setup.title, &setup.license, setup.light, &setup.image_bmp) {
            return 1602; // отмена установки пользователем
        }
    }

    // 5c. Лицензионный ключ (раунд 56): сравнение BLAKE3-хэшей нормализо-
    // ванного ввода. В тихом режиме без /KEY или с неверным /KEY — 1602.
    if !setup.license_keys.is_empty() {
        let ok = arg_key
            .as_deref()
            .map(|k| auraarc_core::sfx::license_key_ok(&setup.license_keys, k))
            .unwrap_or(false);
        if !ok && silent {
            // втихую с ключами не ставим
            return 1602;
        }
        let mut tries = 0usize;
        while !ok {
            let Some(input) = installer_ui::input_card(
                &setup.title,
                "Для установки введите лицензионный ключ:",
                false,
                setup.light,
            ) else {
                return 1602; // отмена/Esc
            };
            if auraarc_core::sfx::license_key_ok(&setup.license_keys, &input) {
                break;
            }
            tries += 1;
            if tries >= 3 {
                installer_ui::error_box(
                    &setup.title,
                    "Неверный лицензионный ключ. Установка прервана.",
                );
                return 1602;
            }
            let left = 3 - tries;
            installer_ui::error_box(
                &setup.title,
                &format!("Неверный лицензионный ключ. Попробуйте ещё раз (осталось попыток: {left})."),
            );
        }
    }

    // 5d. Пароль payload (раунд 56): спрашиваем ДО распаковки. В тихом
    // режиме без /P — установка прерывается (код 1602).
    let payload_pass: Option<String> = if setup.password_hint.is_empty() {
        None
    } else {
        match arg_password {
            Some(p) if !p.is_empty() => Some(p),
            _ if silent => return 1602,
            _ => {
                let prompt = if setup.password_hint == "1" {
                    "Установщик защищён паролем. Введите пароль:".to_string()
                } else {
                    setup.password_hint.clone()
                };
                let mut tries = 0usize;
                loop {
                    match installer_ui::input_card(&setup.title, &prompt, true, setup.light) {
                        Some(p) if !p.is_empty() => break Some(p),
                        _ => {
                            // пустой ввод/Отмена — с уточнением
                            tries += 1;
                            if tries >= 3 {
                                return 1602;
                            }
                        }
                    }
                }
            }
        }
    };

    // 6. Вопрос перед установкой (стилизованная карточка AuraArc).
    // Каталог, выбранный в карточке через «Обзор…», имеет приоритет
    // над шаблоном из конфига — повторный диалог не показываем.
    let mut card_dir: Option<PathBuf> = None;
    if !silent && !setup.begin_prompt.is_empty() {
        let shown = installer_ui::expand_env(setup.install_path.trim_end_matches('*'));
        match installer_ui::ask_install(&setup.title, &setup.begin_prompt, &shown, setup.light, &setup.image_bmp) {
            Some(dir) => card_dir = Some(PathBuf::from(dir)),
            None => return 1602, // отмена установки пользователем
        }
    }

    // 7. Каталог установки
    let target: PathBuf = match dir_override {
        Some(d) => d,
        None => match card_dir {
            Some(d) => d,
            None => {
                let raw = setup.install_path.clone();
                let (base, ask_user) = match raw.strip_suffix('*') {
                    Some(b) => (b.to_string(), true),
                    None => (raw.clone(), false),
                };
                let base = installer_ui::expand_env(&base);
                if ask_user && !silent {
                    match installer_ui::pick_folder("Выберите каталог установки") {
                        Some(p) => p,
                        None => return 1602, // отмена выбора каталога = отмена установки
                    }
                } else {
                    PathBuf::from(base)
                }
            }
        },
    };
    if let Err(e) = std::fs::create_dir_all(&target) {
        return fail(&setup.title, &format!("Не удалось создать каталог {}: {e}", target.display()));
    }

    // 8. Распаковка: архив из тела установщика → временный файл (потоково,
    //    блоками — SFX-02) → totebag
    let ext = archive_format_ext(&arc_head);
    let temp_arc = std::env::temp_dir().join(format!("AuraArcSfx_{}.{}", std::process::id(), ext));
    if let Err(e) = stream_range_crc(
        &mut exe_f,
        trailer.arc_offset,
        trailer.arc_len,
        &mut 0,
        Some(&temp_arc),
    ) {
        let _ = std::fs::remove_file(&temp_arc);
        return fail(&setup.title, &format!("Не удалось создать временный файл: {e}"));
    }
    let temp_arc2 = temp_arc.clone();

    // overwrite: 0 — спрашивать, 1 — перезаписывать, 2 — пропускать.
    // Прежде флаг игнорировался (extract всегда перезаписывал).
    // Для 0/2 извлекаем во временный каталог и разносим записи вручную.
    let overwrite_mode = setup.overwrite.min(2);
    // Политика отмены (по образцу cliwin.rs CancelCleanup): снапшот цели
    // ДО распаковки — при отмене удаляются только СОЗДАННЫЕ операцией
    // файлы/каталоги (см. delete_untracked), каталог целиком не трогаем.
    // Снапшот нужен только там, где отмена возможна (окно прогресса);
    // в тихом режиме обход цели не делаем.
    let cancellable = !silent && setup.progress;
    let keep = std::sync::Arc::new(if cancellable {
        snapshot_dest(&target)
    } else {
        std::collections::HashSet::new()
    });
    let result = if overwrite_mode == 1 {
        extract_with_progress(&temp_arc2, &target, silent, &setup, payload_pass.as_deref())
    } else {
        let staging = std::env::temp_dir().join(format!(
            "AuraArcSfxOut_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&staging);
        let res = extract_with_progress(&temp_arc2, &staging, silent, &setup, payload_pass.as_deref());
        if let Err(e) = res {
            let _ = std::fs::remove_dir_all(&staging);
            Err(e)
        } else {
            let mut replace_all = overwrite_mode == 0;
            if overwrite_mode == 0 && dir_has_files(&target) && !silent {
                replace_all = installer_ui::ask(
                    &setup.extract_title,
                    "Каталог установки не пуст. Заменить существующие файлы?\n\n«Нет» — существующие файлы будут пропущены.",
                );
            }
            let move_res = stage_move(&staging, &target, !replace_all);
            let _ = std::fs::remove_dir_all(&staging);
            move_res
        }
    };

    let _ = std::fs::remove_file(&temp_arc);

    if let Err(e) = result {
        // Отмена из окна прогресса: частичные файлы чистим (только созданные)
        // и выходим с кодом 1602 (отмена установки), без error box.
        if installer_ui::progress_cancelled() {
            if overwrite_mode == 1 {
                delete_untracked(&target, &target, &keep);
            }
            // для 0/2 staging-каталог уже удалён веткой выше; temp_arc удалён
            return 1602;
        }
        return fail(&setup.title, &format!("Ошибка распаковки: {e}"));
    }

    // 9. Ярлыки
    for (loc, name, tgt, args) in &setup.shortcuts {
        let dir = match loc.as_str() {
            "desktop" => installer_ui::expand_env("%USERPROFILE%\\Desktop"),
            "startmenu" => installer_ui::expand_env("%APPDATA%\\Microsoft\\Windows\\Start Menu\\Programs"),
            other => installer_ui::expand_env(other),
        };
        // %TARGET% — путь установки (ExpandEnvironmentStrings его не знает):
        // заменяем до раскрытия переменных окружения, как для RunProgram
        let replace_target = |s: &str| s.replace("%TARGET%", &target.to_string_lossy());
        let tgt = installer_ui::expand_env(&replace_target(tgt));
        let args = installer_ui::expand_env(&replace_target(args));
        if let Err(e) = installer_ui::create_shortcut(&dir, name, &tgt, &args) {
            if !silent {
                installer_ui::error_box(&setup.title, &format!("Не удалось создать ярлык «{name}»:\n{e}"));
            }
        }
    }

    // 10. RunProgram (относительно каталога установки, %TARGET% — путь установки).
    // auto_start: запуск ПОСЛЕ финальной карточки (пользователь видит «Готово»,
    // затем стартует программа); при run_wait — до карточки, как раньше.
    let run_programs = || {
        for prog_cmd in &setup.run_programs {
            // %TARGET% подставляем в кавычках: без них путь с пробелами
            // (C:\Program Files\…) ломал split_cmdline — prog отрезался
            // по первому пробелу
            let target_q = format!(
                "\\\"{}\\\"",
                target.to_string_lossy().trim_end_matches('\\')
            );
            let cmd = prog_cmd
                .replace("%TARGET%\\", &target_q)
                .replace("%TARGET%", &target_q);
            if let Err(e) = installer_ui::run_program(&target.to_string_lossy(), &cmd, setup.run_wait) {
                if !silent {
                    installer_ui::error_box(&setup.title, &e);
                }
            }
        }
    };
    let run_after = setup.auto_start && !setup.run_wait;
    if !run_after {
        run_programs();
    }

    // 11. Финальное сообщение + README (стилизованные карточки)
    if !silent && !setup.readme.is_empty() {
        installer_ui::readme_card(&setup.title, &setup.readme, setup.light, &setup.image_bmp);
    } else if !silent && !setup.finish_message.is_empty() {
        installer_ui::finish_card(&setup.title, &setup.finish_message, setup.light, &setup.image_bmp);
    }
    if run_after {
        run_programs();
    }
    0
}

/// Расширение по магической сигнатуре (детектор totebag смотрит на
/// расширение, поэтому временный файл обязан получить правильное).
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
/// параллельно записывая в файл (SFX-02: пик RAM не зависит от размера секции).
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
fn sfx_progress_hook(bytes_total: u64, entries_total: u64) {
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
                format!("{}{} из {} ({},{}%)",
                    file,
                    fmt_bytes(info.bytes_done),
                    fmt_bytes(bytes_total),
                    permille / 10,
                    permille % 10)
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
fn fmt_bytes(v: u64) -> String {
    if v >= 1024 * 1024 {
        format!("{:.1} МиБ", v as f64 / (1024.0 * 1024.0))
    } else if v >= 1024 {
        format!("{:.0} КиБ", v as f64 / 1024.0)
    } else {
        format!("{v} Б")
    }
}

/// HWND окна прогресса для воркера (HWND не Send — через isize).
static PROGRESS_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Распаковка с окном прогресса (если включено) или напрямую.
fn extract_with_progress(
    temp_arc: &std::path::Path,
    target: &std::path::Path,
    silent: bool,
    setup: &crate::config::SfxSetup,
    // раунд 56: пароль payload (зашифрованный установщик)
    password: Option<&str>,
) -> Result<(), String> {
    if !silent && setup.progress {
        let (hwnd, _prog) = installer_ui::create_progress_window(&setup.extract_title, &setup.title, setup.light);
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
fn dir_has_files(dir: &std::path::Path) -> bool {
    std::fs::read_dir(dir).map(|mut rd| rd.next().is_some()).unwrap_or(false)
}

/// Осиротевшие временные файлы прошлых установок (AuraArcSfx_*): удаляем
/// всё старше часа — живая установка не пишет их дольше.
fn cleanup_stale_sfx_temp() {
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
fn stage_move(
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

fn fail(title: &str, msg: &str) -> i32 {
    installer_ui::error_box(title, msg);
    1
}

// ---------------------------------------------------------------------------
// Отмена установки (по образцу cliwin.rs CancelCleanup/snapshot_dest/
// delete_untracked): чистим только СОЗДАННЫЕ распаковкой файлы; каталог
// целиком не удаляем — в нём могли быть прежние файлы пользователя.
// ---------------------------------------------------------------------------

/// Снапшот существующего содержимого каталога (относительные пути).
fn snapshot_dest(dir: &std::path::Path) -> std::collections::HashSet<PathBuf> {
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
fn delete_untracked(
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
