// GUI-подсистема: установщик не должен открывать консоль
#![cfg_attr(windows, windows_subsystem = "windows")]
//! AuraArc SFX — заглушка установщика.
//!
//! Формат файла: [PE-заглушка][7z/zip-архив][конфиг][трейлер 64Б]
//! (см. auraarc-core/src/sfx.rs). Запускается, спрашивает каталог,
//! распаковывает через totebag (чистый Rust, без 7z.dll), выполняет
//! RunProgram, создаёт ярлыки.

use auraarc_sfx::common::*;
use auraarc_sfx::config;
use auraarc_sfx::installer_ui;

use auraarc_core::sfx::{Trailer, verify_sfx_signature, SfxSignatureStatus};
use std::path::{Path, PathBuf};

fn main() {
    std::process::exit(installer_ui::run_flow(run));
}

fn run() -> i32 {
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

    // Проверка CRC32 по dll+архив+конфиг (защита от повреждённого файла):
    // секции читаем блоками, обновляя CRC на лету — без копий в памяти
    let mut crc_state = auraarc_core::sfx::crc32_begin();
    if let Err(e) = stream_range_crc(
        &mut exe_f,
        trailer.dll_offset,
        trailer.dll_len,
        &mut crc_state,
        None,
    ) {
        return fail("AuraArc", &e);
    }
    if let Err(e) = stream_range_crc(
        &mut exe_f,
        trailer.arc_offset,
        trailer.arc_len,
        &mut crc_state,
        None,
    ) {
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
    // Раунд 68: проверка подписи установщика (если есть).
    match verify_sfx_signature(&exe) {
        SfxSignatureStatus::Valid(_cert_der) => {
            // Подпись валидна — можно показать инфу о сертификате в UI позже.
            // Пока просто логируем успех (в debug-билде).
            #[cfg(debug_assertions)]
            eprintln!("[SFX] Подпись валидна, сертификат: {} байт", _cert_der.len());
        }
        SfxSignatureStatus::Invalid(e) => {
            return fail(
                "AuraArc",
                &format!("Подпись установщика невалидна: {e}\nФайл мог быть изменён после подписания."),
            );
        }
        SfxSignatureStatus::Unsupported(e) => {
            return fail(
                "AuraArc",
                &format!("Алгоритм подписи не поддерживается: {e}\nДля ГОСТ-подписей нужен PKCS#11 токен."),
            );
        }
        SfxSignatureStatus::Error(e) => {
            return fail(
                "AuraArc",
                &format!("Ошибка проверки подписи: {e}"),
            );
        }
        SfxSignatureStatus::None => {
            // Установщик не подписан — это нормально для V1 или неподписанных V2.
            #[cfg(debug_assertions)]
            eprintln!("[SFX] Установщик не подписан (V1 или без флага подписи)");
        }
    }
    let cfg_text = String::from_utf8_lossy(&cfg_bytes).to_string();
    // Аудит 2026-12-13 (К-4): проверить MAC конфига перед использованием.
    // MAC считается от байт конфига без поля ConfigMac — подмена конфига с
    // пересчётом CRC32 insufficient: нужен ключ MAC (константа ядра SFX).
    let cfg_no_mac = auraarc_core::sfx::strip_config_mac_line(&cfg_text);
    let core_cfg = auraarc_core::sfx::SfxConfig::parse(&cfg_text);
    if let Err(e) = auraarc_core::sfx::verify_config_mac(
        cfg_no_mac.as_bytes(),
        &core_cfg.config_mac,
    ) {
        return fail("AuraArc", &e);
    }
    let arc_head = auraarc_core::sfx::read_sfx_payload_head(&exe, &trailer, &core_cfg, 16 * 1024)
        .unwrap_or_default();

    // 2. Аргументы: /S (тихо), /D=путь, /? — справка.
    //    Секреты (пароль payload, лицензионный ключ) НЕ принимаются из
    //    командной строки (аудит 2026-12-13, В-9): они читаются из
    //    переменных окружения AURA_SFX_PAYLOAD_PASS / AURA_SFX_LICENSE_KEY
    //    или, при указании "-", из stdin. Это устраняет утечку секретов в
    //    аргументы процесса (видимые через Process Explorer/WMI) и в
    //    аргументы elevated-перезапуска (runas/UAC).
    let mut silent = false;
    let mut dir_override: Option<PathBuf> = None;
    let mut elevated = false;
    let mut uninstall_mode = false;
    // Секреты из env (наследуются дочерним процессом при elevated-перезапуске).
    let env_password = std::env::var("AURA_SFX_PAYLOAD_PASS").ok();
    let env_key = std::env::var("AURA_SFX_LICENSE_KEY").ok();
    // Флаг "читать секрет из stdin" (аргумент без значения, например /P или /KEY).
    let mut stdin_password = false;
    let mut stdin_key = false;
    for a in std::env::args().skip(1) {
        let lower = a.to_lowercase();
        if lower == "/s" || lower == "--silent" || lower == "-s" {
            silent = true;
        } else if lower == "/uninstall" {
            uninstall_mode = true;
        } else if lower == "/elevated" {
            elevated = true;
        } else if lower == "/p" || lower == "/password" {
            stdin_password = true;
        } else if lower == "/key" {
            stdin_key = true;
        } else if lower.starts_with("/d=") {
            // путь берём из исходного аргумента: регистр сохраняется
            dir_override = Some(PathBuf::from(&a[3..]));
        } else if lower.starts_with("/p=") || lower.starts_with("/password=") {
            return fail(
                "AuraArc",
                "/P= больше не принимается в командной строке (В-9).\nЗадайте пароль через переменную окружения AURA_SFX_PAYLOAD_PASS\nили используйте /P без значения для чтения из stdin.",
            );
        } else if lower.starts_with("/key=") {
            return fail(
                "AuraArc",
                "/KEY= больше не принимается в командной строке (В-9).\nЗадайте ключ через переменную окружения AURA_SFX_LICENSE_KEY\nили используйте /KEY без значения для чтения из stdin.",
            );
        } else if lower == "/?" || lower == "--help" || lower == "-h" {
            installer_ui::info_box(
                "AuraArc SFX",
                "AuraArc SFX-установщик\n\nКлючи:\n  /S              — тихая установка без диалогов\n  /D=<путь>       — задать каталог установки\n  /P              — пароль payload из stdin (зашифрованный установщик)\n  /KEY            — лицензионный ключ из stdin\n  AURA_SFX_PAYLOAD_PASS  — пароль payload через переменную окружения\n  AURA_SFX_LICENSE_KEY   — лицензионный ключ через переменную окружения\n  /?              — эта справка",
            );
            return 0;
        }
    }

    // Секреты: env имеет приоритет; stdin — fallback для /P /KEY без значения.
    let payload_pass: Option<String> = if !stdin_password {
        env_password
    } else {
        read_secret_stdin("Пароль payload:").ok().filter(|p| !p.is_empty())
    };
    let license_key: Option<String> = if !stdin_key {
        env_key
    } else {
        read_secret_stdin("Лицензионный ключ:").ok().filter(|k| !k.is_empty())
    };

    // 3. Конфигурация (COM для диалогов/ярлыков инициализируется точечно
    //    в платформенных операциях installer_ui на их потоках)
    let setup = config::parse(&cfg_text);
    // раунд 57: иконка окон установщика из конфига (base64 PNG/ICO)
    installer_ui::set_window_icon_bytes(&setup.icon_bytes);
    // Раунд 59 (10.8): язык карточек из конфига ("" — авто по локали)
    auraarc_ui::i18n::set_lang(auraarc_ui::i18n::resolve_lang(&setup.language));
    if setup.silent {
        silent = true;
    }
    installer_ui::set_ui_silent(silent);
    // Раунд 66 (10.6): режим деинсталляции — запуск uninstall.exe (или того же
    // стаба с ключом /UNINSTALL). Читаем manifest.json из каталога установки
    // и откатываем всё, что было установлено: файлы, ярлыки, ключ реестра.
    if uninstall_mode {
        return run_uninstall(&setup, &exe);
    }
    // DeleteTemp: чистим осиротевшие временные файлы прошлых установок
    // (от упавших/убитых копий), если флаг включён в конфигурации
    if setup.delete_temp {
        cleanup_stale_sfx_temp();
    }

    // 5. Права администратора: перезапуск с повышением (Windows — runas/UAC,
    //    unix — pkexec), один раз (маркер /ELEVATED в аргументах).
    if setup.elevation && !elevated {
        #[cfg(not(windows))]
        {
            let mut cmd = std::process::Command::new("pkexec");
            cmd.arg(&exe);
            for a in std::env::args().skip(1) {
                cmd.arg(a);
            }
            cmd.arg("/ELEVATED");
            return match cmd.status() {
                Ok(st) if st.success() => 0,
                // pkexec: 126 — диалог отклонён, 127 — не найден
                Ok(st) if matches!(st.code(), Some(126) | Some(127)) => 1602,
                Ok(st) => fail(
                    &setup.title,
                    &format!(
                        "Не удалось получить права администратора (pkexec завершился с кодом {:?})",
                        st.code()
                    ),
                ),
                Err(e) => fail(
                    &setup.title,
                    &format!("Не удалось получить права администратора: {e}"),
                ),
            };
        }
        #[cfg(windows)]
        {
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
                    if e.contains("0x800704C7") || e.contains("отменена пользователем")
                    {
                        return 1602;
                    }
                    fail(
                        &setup.title,
                        &format!("Не удалось получить права администратора: {e}"),
                    )
                }
            };
        }
    }

    // 5b. Лицензия (если задана): карточка «Принимаю/Отмена»
    if !silent
        && !setup.license.is_empty()
        && !installer_ui::license_card(&setup.title, &setup.license, setup.light, &setup.image_bmp)
    {
        return 1602; // отмена установки пользователем
    }

    // 5c. Лицензионный ключ (раунд 56): сравнение BLAKE3-хэшей нормализо-
    // ванного ввода. В тихом режиме без /KEY или с неверным /KEY — 1602.
    if !setup.license_keys.is_empty() {
        let ok = license_key
            .as_deref()
            .map(|k| auraarc_core::sfx::license_key_ok(&setup.license_keys, k))
            .unwrap_or(false);
        if !ok && silent {
            // втихую с ключами не ставим
            return 1602;
        }
        if !ok {
            let mut tries = 0usize;
            // Раунд 58 (43): clippy while_immutable_condition (deny).
            loop {
                // Аудит 2026-12-13 (Н-1): ключ вводится под маской, как пароль.
                let Some(input) = installer_ui::input_card(
                    &setup.title,
                    "Для установки введите лицензионный ключ:",
                    true,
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
                    &format!(
                        "Неверный лицензионный ключ. Попробуйте ещё раз (осталось попыток: {left})."
                    ),
                );
            }
        }
    }

    // 5d. Пароль payload (раунд 56): спрашиваем ДО распаковки. В тихом
    // режиме без пароля — установка прерывается (код 1602).
    // Пароль берётся из env AURA_SFX_PAYLOAD_PASS (или stdin при /P),
    // интерактивный ввод — только если секрет не задан и не silent.
    let prompt_pass = if setup.password_hint == "1" {
        "Установщик защищён паролем. Введите пароль:".to_string()
    } else {
        setup.password_hint.clone()
    };
    let final_payload_pass = if setup.password_hint.is_empty() {
        None
    } else {
        match payload_pass {
            Some(p) if !p.is_empty() => Some(p),
            _ if silent => return 1602,
            _ => {
                let mut tries = 0usize;
                loop {
                    match installer_ui::input_card(&setup.title, &prompt_pass, true, setup.light) {
                        Some(p) if !p.is_empty() => break Some(p),
                        _ => {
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
        match installer_ui::ask_install(
            &setup.title,
            &setup.begin_prompt,
            &shown,
            setup.light,
            &setup.image_bmp,
        ) {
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
                    match installer_ui::pick_folder("Выберите каталог установки")
                    {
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
        return fail(
            &setup.title,
            &format!("Не удалось создать каталог {}: {e}", target.display()),
        );
    }

    // 8. Распаковка: архив из тела установщика → временный файл (потоково,
    //    блоками — SFX-02) → totebag
    // Раунд 58 (44): аудит L-1 — tempfile с уникальным именем (TOCTOU,
    // конфликт параллельных экземпляров); TempPath удаляет файл сам
    let ext = archive_format_ext(&arc_head);
    let temp_arc_path = match tempfile::Builder::new()
        .prefix("AuraArcSfx.")
        .suffix(&format!(".{ext}"))
        .tempfile_in(std::env::temp_dir())
    {
        Ok(f) => f.into_temp_path(),
        Err(e) => {
            return fail(
                &setup.title,
                &format!("Не удалось создать временный файл: {e}"),
            )
        }
    };
    let temp_arc = temp_arc_path.to_path_buf();
    // Раунд 59 (10.5): единый .aura собирается из срезов payload (встроенный
    // диапазон — прежнее поведение; MULTI/EXTERNAL — первый срез в exe,
    // остальные файлы рядом; каждый внешний срез проверяется по размеру
    // и BLAKE3, ошибка называет конкретный файл).
    let assembled = (|| -> Result<(), String> {
        let mut temp_file = std::fs::File::create(&temp_arc)
            .map_err(|e| format!("Не удалось создать временный файл: {e}"))?;
        auraarc_core::sfx::assemble_sfx_payload(&exe, &trailer, &core_cfg, &mut temp_file)?;
        temp_file.sync_all().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = assembled {
        let _ = std::fs::remove_file(&temp_arc);
        return fail(&setup.title, &e);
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
    // Раунд 58 (44): аудит L-4 — сброс флага отмены перед операцией
    installer_ui::reset_progress_cancelled();
    let keep = std::sync::Arc::new(if cancellable {
        snapshot_dest(&target)
    } else {
        std::collections::HashSet::new()
    });
    let result = if overwrite_mode == 1 {
        extract_with_progress(&temp_arc2, &target, silent, &setup, final_payload_pass.as_deref(), license_key.as_deref())
    } else {
        // Раунд 58 (44): аудит L-1 — staging-каталог уникальный (TempDir
        // удаляется сам при выходе из области видимости)
        let staging_dir = match tempfile::Builder::new()
            .prefix("AuraArcSfxOut.")
            .tempdir_in(std::env::temp_dir())
        {
            Ok(d) => d,
            Err(e) => {
                return fail(
                    &setup.title,
                    &format!("Не удалось создать временный каталог: {e}"),
                )
            }
        };
        let staging = staging_dir.path().to_path_buf();
        let res = extract_with_progress(
            &temp_arc2,
            &staging,
            silent,
            &setup,
            final_payload_pass.as_deref(),
            license_key.as_deref(),
        );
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
    for (loc, name, tgt, args, sc_icon) in setup
        .shortcuts
        .iter()
        .map(|s| {
            (
                s.loc.clone(),
                s.name.clone(),
                s.target.clone(),
                s.args.clone(),
                s.icon.clone(),
            )
        })
        .collect::<Vec<_>>()
    {
        let dir = installer_ui::shortcut_dir(&loc);
        // %TARGET% — путь установки (ExpandEnvironmentStrings его не знает):
        // заменяем до раскрытия переменных окружения, как для RunProgram
        let replace_target = |s: &str| s.replace("%TARGET%", &target.to_string_lossy());
        let tgt = installer_ui::expand_env(&replace_target(&tgt));
        let args = installer_ui::expand_env(&replace_target(&args));
        // раунд 57: иконка ярлыка (%TARGET%\файл + индекс)
        let sc_icon = installer_ui::expand_env(&replace_target(&sc_icon));
        if let Err(e) = installer_ui::create_shortcut(&dir, &name, &tgt, &args, &sc_icon) {
            if !silent {
                installer_ui::error_box(
                    &setup.title,
                    &format!("Не удалось создать ярлык «{name}»:\n{e}"),
                );
            } else {
                eprintln!("AuraArcSfx: не удалось создать ярлык «{name}\": {e}");
            }
        }
    }

    // Раунд 66 (10.6): скопировать себя как uninstall.exe в каталог установки.
    if setup.uninstall {
        // Раунд 66 (10.6): uninstall.exe уже извлечён из payload (архива)
        // как обычный файл — копировать ничего не нужно. Только генерируем
        // manifest.json и ключ реестра.
        if let Err(e) = write_install_manifest(&target, &setup) {
            if !silent {
                installer_ui::error_box(
                    &setup.title,
                    &format!("Не удалось записать manifest.json: {e}"),
                );
            } else {
                eprintln!("AuraArcSfx: не удалось записать manifest.json: {e}");
            }
        }
        if let Err(e) = installer_ui::write_uninstall_registry(&target, &setup.uninstall_name, &setup.title) {
            if !silent {
                installer_ui::error_box(
                    &setup.title,
                    &format!("Не удалось зарегистрировать деинсталлятор: {e}"),
                );
            } else {
                eprintln!("AuraArcSfx: не удалось зарегистрировать деинсталлятор: {e}");
            }
        }
    }

    // Раунд 67 (10.7): применить записи реестра.
    if !setup.registry.is_empty() {
        let errors = installer_ui::apply_registry_entries(&setup.registry);
        for e in &errors {
            if !silent {
                installer_ui::error_box(&setup.title, e);
            } else {
                eprintln!("AuraArcSfx: {e}");
            }
        }
    }

    // 10. RunProgram (относительно каталога установки, %TARGET% — путь установки).
    // auto_start: запуск ПОСЛЕ финальной карточки (пользователь видит «Готово»,
    // затем стартует программа); при run_wait — до карточки, как раньше.
    let run_programs = || {
        for prog_cmd in &setup.run_programs {
            // Заменяем макрос сырым путём: кавычки должны охватывать весь
            // executable path, включая вложенные каталоги, а не только корень.
            let target_path = target
                .to_string_lossy()
                .trim_end_matches(['\\', '/'])
                .to_string();
            let cmd = prog_cmd.replace("%TARGET%", &target_path);
            if let Err(e) =
                installer_ui::run_program(&target.to_string_lossy(), &cmd, setup.run_wait)
            {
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
        installer_ui::finish_card(
            &setup.title,
            &setup.finish_message,
            setup.light,
            &setup.image_bmp,
        );
    }
    if run_after {
        run_programs();
    }
    0
}

/// Прочитать секрет из stdin (без эхо, где платформа позволяет).
/// Возвращает строку без завершающего перевода строки.
fn read_secret_stdin(prompt: &str) -> Result<String, String> {
    use std::io::Write;
    // Пишем подсказку в stderr (stdin/stdout могут быть перенаправлены
    // или недоступны в GUI-режиме windows_subsystem).
    eprint!("{prompt} ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| format!("Не удалось прочитать stdin: {e}"))?;
    // Убираем завершающий \r\n или \n.
    let secret = line.trim_end_matches(['\r', '\n']).to_string();
    if secret.is_empty() {
        return Err("пустой ввод".into());
    }
    Ok(secret)
}

fn fail(title: &str, msg: &str) -> i32 {
    installer_ui::error_box(title, msg);
    1
}

// ---------------------------------------------------------------------------
// Раунд 66 (10.6): деинсталляция — manifest.json и откат установки
// ---------------------------------------------------------------------------

/// Раунд 66 (10.6): записать manifest.json для деинсталляции.
/// Перечисляет все файлы в каталоге установки (относительные пути),
/// ярлыки и имя uninstall.exe.
fn write_install_manifest(install_dir: &Path, setup: &config::SfxSetup) -> Result<(), String> {
    let mut files: Vec<String> = Vec::new();
    collect_files_recursive(install_dir, "", &mut files)?;

    fn json_str(s: &str) -> String {
        let escaped = s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "\\r");
        format!("\"{escaped}\"")
    }

    let uninstall_name = if setup.uninstall_name.is_empty() {
        "uninstall.exe"
    } else {
        &setup.uninstall_name
    };

    let mut json = String::new();
    json.push_str("{\n");
    json.push_str("  \"version\": 1,\n");
    json.push_str(&format!("  \"install_dir\": {},\n", json_str(&install_dir.to_string_lossy())));
    json.push_str(&format!("  \"uninstall_name\": {},\n", json_str(uninstall_name)));

    json.push_str("  \"shortcuts\": [\n");
    for (i, sc) in setup.shortcuts.iter().enumerate() {
        let comma = if i < setup.shortcuts.len() - 1 { "," } else { "" };
        json.push_str(&format!(
            "    {{\"loc\": {}, \"name\": {}, \"target\": {}}}{comma}\n",
            json_str(&sc.loc),
            json_str(&sc.name),
            json_str(&sc.target),
        ));
    }
    json.push_str("  ],\n");

    json.push_str("  \"files\": [\n");
    for (i, f) in files.iter().enumerate() {
        let comma = if i < files.len() - 1 { "," } else { "" };
        json.push_str(&format!("    {}{comma}\n", json_str(f)));
    }
    json.push_str("  ]\n");
    json.push_str("}\n");

    let manifest_path = install_dir.join("manifest.json");
    std::fs::write(&manifest_path, json)
        .map_err(|e| format!("Не удалось записать {}: {e}", manifest_path.display()))
}

/// Рекурсивно собрать относительные пути всех файлов под `dir`.
fn collect_files_recursive(dir: &Path, prefix: &str, out: &mut Vec<String>) -> Result<(), String> {
    for entry in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let rel = format!("{}{}", prefix, entry.file_name().to_string_lossy());
        if path.is_dir() {
            collect_files_recursive(&path, &format!("{rel}/"), out)?;
        } else {
            out.push(rel);
        }
    }
    Ok(())
}

/// Раунд 66 (10.6): режим деинсталляции.
/// Читает manifest.json из каталога установки (родитель exe) и откатывает
/// установку: удаляет ярлыки, файлы, ключ реестра Uninstall, каталог.
fn run_uninstall(setup: &config::SfxSetup, exe: &Path) -> i32 {
    let silent = setup.silent;
    let title = &setup.title;

    // Каталог установки — родитель uninstall.exe
    let install_dir = match exe.parent() {
        Some(d) => d.to_path_buf(),
        None => {
            return fail(title, "Не удалось определить каталог установки");
        }
    };

    // Читать manifest.json
    let manifest_path = install_dir.join("manifest.json");
    let manifest = match std::fs::read_to_string(&manifest_path) {
        Ok(content) => match parse_manifest(&content) {
            Ok(m) => m,
            Err(e) => return fail(title, &format!("Повреждённый manifest.json: {e}")),
        },
        Err(e) => {
            return fail(
                title,
                &format!("Не найден manifest.json ({e}) — деинсталляция невозможна"),
            );
        }
    };

    let mut errors: Vec<String> = Vec::new();

    // 1. Удалить ярлыки
    for sc in &manifest.shortcuts {
        let dir = installer_ui::shortcut_dir(&sc.loc);
        let lnk_path = Path::new(&dir).join(&sc.name);
        if lnk_path.exists() {
            if let Err(e) = std::fs::remove_file(&lnk_path) {
                errors.push(format!("Не удалось удалить ярлык «{}»: {e}", sc.name));
            }
        }
    }

    // 2. Удалить файлы (от глубоких к корню — чтобы не остались пустые подкаталоги)
    let mut files_sorted = manifest.files.clone();
    files_sorted.sort_by_key(|a| std::cmp::Reverse(a.len()));
    for rel in &files_sorted {
        let path = install_dir.join(Path::new(rel));
        if path.exists() {
            if let Err(e) = std::fs::remove_file(&path) {
                errors.push(format!("Не удалось удалить «{rel}\": {e}"));
            }
        }
    }

    // 3. Удалить ключ реестра Uninstall
    if let Err(e) = installer_ui::remove_uninstall_registry() {
        errors.push(format!("Не удалось удалить ключ реестра: {e}"));
    }

    // 4. Удалить self: manifest.json и uninstall.exe
    let _ = std::fs::remove_file(&manifest_path);
    let _ = std::fs::remove_file(exe);

    // 5. Попытаться удалить каталог установки (если пуст)
    if install_dir.read_dir().map(|d| d.count()).unwrap_or(0) == 0 {
        let _ = std::fs::remove_dir(&install_dir);
    }

    // Сообщить о результате
    if errors.is_empty() {
        if silent {
            eprintln!("AuraArcSfx: деинсталляция завершена");
        } else {
            installer_ui::info_box(title, "Деинсталляция завершена.\nПрограмма удалена.");
        }
        0
    } else {
        let msg = format!("Деинсталляция завершена с ошибками:\n\n{}", errors.join("\n"));
        if silent {
            eprintln!("AuraArcSfx: {msg}");
        } else {
            installer_ui::error_box(title, &msg);
        }
        1
    }
}

struct ManifestShortcut {
    loc: String,
    name: String,
    #[allow(dead_code)]
    target: String,
}

struct Manifest {
    shortcuts: Vec<ManifestShortcut>,
    files: Vec<String>,
}

/// Раунд 66 (10.6): упрощённый парсер manifest.json (без serde — формат строгий,
/// генерируется своими же write_install_manifest).
fn parse_manifest(content: &str) -> Result<Manifest, String> {
    let mut shortcuts: Vec<ManifestShortcut> = Vec::new();
    let mut files: Vec<String> = Vec::new();

    let shortcuts_marker = "\"shortcuts\": [";
    let files_marker = "\"files\": [";

    let shortcuts_start = content
        .find(shortcuts_marker)
        .ok_or("manifest.json: не найдена секция shortcuts")?;
    let shortcuts_end = content[shortcuts_start..]
        .find(']')
        .map(|i| shortcuts_start + i)
        .ok_or("manifest.json: не найден конец секции shortcuts")?;
    let shortcuts_section = &content[shortcuts_start + shortcuts_marker.len()..shortcuts_end];

    for line in shortcuts_section.lines() {
        let line = line.trim();
        if line.is_empty() || line == "{" || line == "}" {
            continue;
        }
        let loc = extract_json_field(line, "loc").unwrap_or_default();
        let name = extract_json_field(line, "name").unwrap_or_default();
        let target = extract_json_field(line, "target").unwrap_or_default();
        if !loc.is_empty() && !name.is_empty() {
            shortcuts.push(ManifestShortcut {
                loc,
                name,
                target,
            });
        }
    }

    let files_start = content
        .find(files_marker)
        .ok_or("manifest.json: не найдена секция files")?;
    let files_end = content[files_start..]
        .find(']')
        .map(|i| files_start + i)
        .ok_or("manifest.json: не найден конец секции files")?;
    let files_section = &content[files_start + files_marker.len()..files_end];

    for line in files_section.lines() {
        let line = line.trim();
        if line.is_empty() || line == "[" || line == "]" {
            continue;
        }
        let f = line
            .trim()
            .trim_matches('"')
            .trim_end_matches(',')
            .trim()
            .to_string();
        if !f.is_empty() {
            files.push(f);
        }
    }

    Ok(Manifest { shortcuts, files })
}

/// Извлечь значение строкового поля JSON по ключу (упрощённый).
fn extract_json_field(line: &str, key: &str) -> Option<String> {
    let pattern = format!("\"{key}\": \"");
    if let Some(start) = line.find(&pattern) {
        let after = &line[start + pattern.len()..];
        if let Some(end) = after.find('"') {
            return Some(after[..end].to_string());
        }
    }
    None
}
