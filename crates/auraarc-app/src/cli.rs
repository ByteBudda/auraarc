//! Команды контекстного меню Проводника (раунд 9): сжатие и извлечение
//! без открытия главного окна AuraArc; операции показывают отдельное окно
//! прогресса. Результат — код выхода, ошибка видна в MessageBox
//! (startup::fatal), успех извлечения открывает папку в Проводнике.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use auraarc_core::archives::{self, CompressOptions, Format};

use crate::cliwin;
use crate::settings::Settings;
use crate::startup;

/// MessageBox поверх GUI-приложения (windows_subsystem = "windows").
fn mb_error(text: &str) {
    startup::fatal("AuraArc", text);
}

/// Свободное имя назначения: «имя.ext», затем «имя (2).ext», «имя (3).ext»…
fn unique_dest(dir: &Path, stem: &str, suffix: &str) -> PathBuf {
    let mut i = 1u32;
    loop {
        let name = if i == 1 {
            format!("{stem}{suffix}")
        } else {
            format!("{stem} ({i}){suffix}")
        };
        let p = dir.join(name);
        if !p.exists() {
            return p;
        }
        i += 1;
    }
}

/// `AuraArc.exe --extract архив` — извлечь рядом, в папку с именем архива.
/// Один аргумент на вызов: Проводник вызывает команду для каждого архива.
/// Раунд 58 (56), UX-6: ML-KEM-ключ из хранилища для контекстного меню.
/// Хранилище «не требовать пароль» открывается пустым паролем; если
/// заблокировано — просим мастер-пароль нативным диалогом.
fn cli_saved_kem_key(path: &Path) -> Option<auraarc_core::kem::MlKemSecretKey> {
    if !crate::keystore::vault_exists() {
        return None;
    }
    // уже расшифровано раньше в этом процессе (пароль архивных кандидатов)
    if let Some(vault) = crate::keystore::cached_cli_vault() {
        return saved_kem_key_from(&vault, path);
    }
    let mut pw = String::new();
    loop {
        match crate::keystore::load(&pw) {
            Ok(vault) => {
                crate::keystore::cache_cli_vault(vault.clone());
                return saved_kem_key_from(&vault, path);
            }
            Err(_) => {
                if !pw.is_empty() {
                    // неверный мастер-пароль или ошибка — отдаём наверх
                    return None;
                }
                pw = cliwin::prompt_password(
                    "AuraArc — Хранилище ключей",
                    "Менеджер ключей заблокирован. Введите мастер-пароль:",
                )?;
            }
        }
    }
}

/// Ключ привязки из уже расшифрованного хранилища.
fn saved_kem_key_from(
    vault: &auraarc_core::vault::Vault,
    path: &Path,
) -> Option<auraarc_core::kem::MlKemSecretKey> {
    let uid = auraarc_core::aura::read_archive_uid(path);
    let norm = path.to_string_lossy().to_lowercase().replace('\\', "/");
    let binding = vault.binding_for(uid.as_deref(), &norm)?;
    let entry = vault
        .data
        .entries
        .iter()
        .find(|e| e.fingerprint == binding.key_fingerprint)?;
    let seed = entry.private_key.as_deref()?;
    let mut arr = [0u8; 64];
    if seed.len() < 64 {
        return None;
    }
    arr.copy_from_slice(&seed[..64]);
    Some(auraarc_core::kem::MlKemSecretKey::from_seed(arr))
}

/// Раунд 58 (56), UX-6: сохранённый пароль архива из хранилища
/// (контекстное меню; хранилище уже разблокировано cli_saved_kem_key
/// или открывается пустым паролем в режиме «не требовать»).
fn cli_saved_password(path: &Path) -> Option<String> {
    if !crate::keystore::vault_exists() {
        return None;
    }
    // приоритет: уже расшифрованное в этом процессе; затем попытка с
    // пустым паролем (режим «не требовать пароль при входе»)
    let vault = match crate::keystore::cached_cli_vault() {
        Some(v) => v,
        None => match crate::keystore::load("") {
            Ok(v) => v,
            Err(_) => return None,
        },
    };
    let uid = auraarc_core::aura::read_archive_uid(path);
    let norm = path.to_string_lossy().to_lowercase().replace('\\', "/");
    let cands = vault.passwords_for(uid.as_deref(), &norm);
    cands
        .iter()
        .filter_map(|p| String::from_utf8(p.password.clone()).ok())
        .next()
}

/// Все сохранённые пароли архива (для перебора при неудаче).
fn cli_saved_passwords(path: &Path) -> Vec<String> {
    if !crate::keystore::vault_exists() {
        return Vec::new();
    }
    let vault = match crate::keystore::cached_cli_vault() {
        Some(v) => v,
        None => match crate::keystore::load("") {
            Ok(v) => v,
            Err(_) => return Vec::new(),
        },
    };
    let uid = auraarc_core::aura::read_archive_uid(path);
    let norm = path.to_string_lossy().to_lowercase().replace('\\', "/");
    vault
        .passwords_for(uid.as_deref(), &norm)
        .iter()
        .filter_map(|p| String::from_utf8(p.password.clone()).ok())
        .collect()
}

pub fn run_extract(args: &[String]) -> i32 {
    let mut code = 0;
    for arg in args {
        let path = PathBuf::from(arg.trim_matches('"'));
        if !archives::is_openable_archive(&path) {
            // .aura без трейлера — это битый/оборванный упаковочный файл
            let aura_broken = path
                .extension()
                .map(|e| e.to_string_lossy().eq_ignore_ascii_case("aura"))
                .unwrap_or(false)
                && !archives::is_aura(&path);
            mb_error(&format!(
                "Не удалось открыть архив:\n{}\n\n{}",
                path.display(),
                if aura_broken {
                    "Файл повреждён или упаковка была прервана — пересоздайте архив.".to_string()
                } else {
                    "Поддерживаются: .aura, 7z, zip, tar и tar.gz/bz2/xz/zst, rar, cab, cpio, ar, lha/lzh.".to_string()
                }
            ));
            code = 1;
            continue;
        }
        // раунд 55: зашифрованный архив — запрос пароля ДО извлечения
        // (контекстное меню «Извлечь здесь» на зашифрованном архиве
        // раньше просто показывало «Неверный пароль»)
        // Раунд 58 (56), UX-6: извлечение из контекстного меню — тоже
        // с выбором из сохранённого (пароли + ML-KEM-ключ привязки).
        // Раунд 58 (68), жалоба: мастер-пароль хранилища спрашивался на
        // ЛЮБОЙ распаковке — ключ привязки запрашиваем только для
        // KEM-архивов, сохранённые пароли — только для парольных.
        let is_kem_cli = archives::aura_is_kem(&path);
        let kem_sk_cli = if is_kem_cli {
            cli_saved_kem_key(&path)
        } else {
            None
        };
        if archives::aura_is_kem(&path) && kem_sk_cli.is_none() {
            mb_error(
                "ML-KEM-архив: хранилище ключей заблокировано или ключ не привязан — откройте Менеджер ключей и разблокируйте.",
            );
            continue;
        }
        let need_pw = archives::password_required(&path) && !is_kem_cli;
        // Раунд 58 (58), UX-6: ВСЕ сохранённые пароли — перебираются при
        // неудаче (их могут быть десятки)
        let saved_pws = if need_pw {
            cli_saved_passwords(&path)
        } else {
            Vec::new()
        };
        let password = if need_pw {
            // Раунд 58 (56), UX-6: сохранённый пароль подставляется
            // автоматически; если ни один не подошёл — обычный запрос
            match cli_saved_password(&path) {
                Some(p) => Some(p),
                None => match cliwin::prompt_password(
                    "AuraArc — Пароль архива",
                    &format!(
                        "Архив защищён паролем:\n{}",
                        path.file_name()
                            .map(|s| s.to_string_lossy())
                            .unwrap_or_default()
                    ),
                ) {
                    Some(p) => Some(p),
                    None => continue, // отмена — к следующему архиву
                },
            }
        } else {
            None
        };
        let parent = path.parent().unwrap_or(Path::new("."));
        // для составных расширений («архив.tar.zst») file_stem даёт
        // «архив.tar» — папка извлечения должна называться «архив»
        let name_lc = path
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let compound_suffix = [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.zstd"]
            .iter()
            .copied()
            .find(|s| name_lc.ends_with(s))
            .map(|s| s.len());
        let stem_len = match compound_suffix {
            Some(n) => path
                .file_name()
                .map(|s| s.to_string_lossy().len() - n)
                .unwrap_or(0),
            None => path
                .file_stem()
                .map(|s| s.to_string_lossy().len())
                .unwrap_or(0),
        };
        // раунд 54: многотомник «a-N.aura» → каталог «a», а не «a-N»
        let stem_len = auraarc_core::volumes::parse_volume_name(path.as_path())
            .map(|(base, _)| {
                base.file_stem()
                    .map(|s| s.to_string_lossy().len())
                    .unwrap_or(stem_len)
            })
            .unwrap_or(stem_len);
        let stem = path
            .file_name()
            .map(|s| s.to_string_lossy()[..stem_len].to_string())
            .unwrap_or_else(|| "архив".into());
        // Раунд 58 (67), жалоба пользователя: извлечение из контекстного
        // меню Проводника — ВСЕГДА в одноимённую папку рядом с архивом
        // (как «Extract to <имя>\» у 7-Zip), а не прямо в каталог архива.
        // «Умная» распаковка без папки смешивала файлы архива с чужими
        // файлами каталога — убрана.
        let dest = unique_dest(parent, &stem, "");
        let (bytes_total, entries_total) = archives::list_totals(&path, None).unwrap_or((0, 0));
        let path2 = path.clone();
        let dest2 = dest.clone();
        let kem_sk_cli2 = kem_sk_cli.clone();
        let saved_pws2 = saved_pws.clone();
        let subtitle = format!(
            "{} → {}",
            path.file_name()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default(),
            dest.display()
        );
        let code_run = cliwin::run_with_progress(
            "AuraArc — Извлечение",
            "Извлечение архива",
            &subtitle,
            bytes_total,
            entries_total,
            cliwin::CancelCleanup::Dest {
                dir: dest.clone(),
                keep: Arc::new(std::collections::HashSet::new()),
                // свежий уникальный каталог: целей нет — журнальный режим
                targets: Arc::new(std::collections::HashSet::new()),
                // Раунд 58 (43): аудит A-1 — журнал заполняется
                // обработчиком прогресса через Shared (run_with_progress)
                journal: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
            },
            move || match kem_sk_cli2 {
                Some(sk) => archives::extract_with_secret(&path2, &dest2, &sk),
                None => {
                    // Раунд 58 (58), UX-6: перебор сохранённых паролей
                    // (десятки) + введённый вручную; первый успешный —
                    // победитель, иначе последняя ошибка
                    if saved_pws2.is_empty() && password.is_none() {
                        return archives::extract(&path2, &dest2);
                    }
                    let mut last_err = None;
                    for p in saved_pws2.iter().chain(password.iter()) {
                        match archives::extract_with_password(&path2, &dest2, Some(p)) {
                            Ok(()) => return Ok(()),
                            Err(e) => last_err = Some(e),
                        }
                    }
                    match last_err {
                        Some(e) => Err(e),
                        None => archives::extract(&path2, &dest2),
                    }
                }
            },
        );
        if code_run == 2 {
            // отменено пользователем
            continue;
        }
        if code_run == 0 {
            // показать результат: открыть папку назначения
            cliwin::open_folder(&dest);
        } else {
            // ошибка уже показана окном — только код выхода
            code = 1;
        }
    }
    code
}

/// Раунд 58 (42): собрать спецификацию операции сжатия по выбору из диалога
/// (формат, уровень, том, пароль) — вызывается cliwin::run_compress_dialog.
fn build_compress_op(
    items: Vec<PathBuf>,
    arg_vol: Option<u64>,
) -> Box<dyn FnOnce(&crate::fmtchooser::Choice) -> cliwin::CompressOpSpec + Send> {
    Box::new(move |choice: &crate::fmtchooser::Choice| {
        let (fmt, lvl, vol, pw, use_kem) = choice;
        let vol = *vol;
        let fmt = *fmt;
        let lvl = *lvl;
        let use_kem = *use_kem;
        // Раунд 58 (60), K-16: ML-KEM из контекстного меню — активный
        // ключ Менеджера ключей; без ключа — понятная ошибка вместо
        // архива, который нельзя открыть
        let kem_auth = if use_kem && fmt == Format::Aura {
            let s = Settings::load();
            match s
                .kem_keyfile
                .clone()
                .map(|kf| auraarc_core::kem::load_pair_file(std::path::Path::new(&kf)))
            {
                Some(Ok((sk, _pk))) => Some(auraarc_core::archives::AuraAuth::MlKem(sk)),
                _ => {
                    mb_error("ML-KEM: нет активного ключа — выберите его в Менеджере ключей");
                    return cliwin::CompressOpSpec {
                        header: "—".into(),
                        subtitle: String::new(),
                        bytes_total: 0,
                        entries_total: 0,
                        cleanup: cliwin::CancelCleanup::None,
                        work: Box::new(|| Ok(())),
                    };
                }
            }
        } else {
            None
        };
        let opts = CompressOptions {
            format: fmt,
            level: lvl.min(auraarc_ui::fmt::max_level_for(fmt)),
            password: pw
                .clone()
                .filter(|_| auraarc_ui::fmt::supports_password(fmt))
                .filter(|_| kem_auth.is_none()),
            dedup: false,
            method: auraarc_core::aura::CompressMethod::Hybr,
            auth: kem_auth,
            volume_size: arg_vol
                .or_else(|| if fmt == Format::Aura { Some(vol) } else { None })
                .filter(|v| *v > 0)
                .map(|v| v * 1024 * 1024),
        };
        let first = &items[0];
        let parent = first.parent().unwrap_or(Path::new(".")).to_path_buf();
        let stem = first
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "архив".into());
        let out = unique_dest(&parent, &stem, &format!(".{}", fmt.ext()));

        // итоги для окна прогресса: рекурсивный обход источников
        let (mut bytes_total, mut entries_total) = (0u64, 0u64);
        for it in &items {
            if it.is_file() {
                entries_total += 1;
                bytes_total += std::fs::metadata(it).map(|m| m.len()).unwrap_or(0);
            } else if let Ok(md) = walkdir_total(it) {
                bytes_total += md.0;
                entries_total += md.1;
            }
        }
        // сжимаем во временный подкаталог «.part»: при отмене/сбое не остаётся
        // архива с настоящим именем; при успехе переносим результат на место
        let part_dir = out.with_extension(format!("{}_part", fmt.ext()));
        let _ = std::fs::create_dir_all(&part_dir);
        let out_part = part_dir.join(
            out.file_name()
                .unwrap_or_else(|| std::ffi::OsStr::new("архив.7z")),
        );
        let out2 = out_part.clone();
        let out_final = out.clone();
        let part_dir2 = part_dir.clone();
        let multi = opts.volume_size.is_some();
        let opts2 = opts.clone();
        let items2 = items.clone();
        let subtitle = if items.len() <= 3 {
            items
                .iter()
                .map(|p| {
                    p.file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            format!(
                "{} и ещё {}",
                items[0]
                    .file_name()
                    .map(|s| s.to_string_lossy())
                    .unwrap_or_default(),
                items.len() - 1
            )
        } + &format!(" → {}", out.display());
        cliwin::CompressOpSpec {
            header: "Сжатие архива".to_string(),
            subtitle,
            bytes_total,
            entries_total,
            cleanup: cliwin::CancelCleanup::Files(vec![part_dir.clone()]),
            work: Box::new(move || {
                let part_dir = part_dir2.clone();
                let result = (|| -> Result<(), String> {
                    archives::compress(&items2, &out2, &opts2)?;
                    if multi {
                        let stem = out_final
                            .file_stem()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_default();
                        let parent = out_final.parent().unwrap_or(std::path::Path::new("."));
                        let mut moved = 0usize;
                        for e in std::fs::read_dir(&part_dir).map_err(|e| e.to_string())? {
                            let e = e.map_err(|e| e.to_string())?;
                            let name = e.file_name().to_string_lossy().to_string();
                            if name.starts_with(&stem) && name.ends_with(".aura") {
                                std::fs::rename(e.path(), parent.join(&name))
                                    .map_err(|er| format!("не удалось перенести {name}: {er}"))?;
                                moved += 1;
                            }
                        }
                        if moved == 0 {
                            return Err("тома не найдены во временном каталоге".into());
                        }
                        Ok(())
                    } else {
                        std::fs::rename(&out2, &out_final)
                            .map_err(|e| format!("не удалось переименовать результат: {e}"))
                    }
                })();
                // раунд 58 (42): каталог .part удаляется после переноса
                // результата (в диалоговом пути очистка вне make_op нет)
                let _ = std::fs::remove_dir_all(&part_dir);
                result
            }),
        }
    })
}

/// `AuraArc.exe --compress путь [путь…]` — сжать в архив рядом с первым
/// элементом. Формат и уровень берутся из настроек (default_format/default_level).
/// Результат сбора мультивыбора.
enum Batch {
    /// Этот вызов должен сжать собранный список.
    Compress(Vec<PathBuf>),
    /// Путь добавлен в общую партию — сжимает первая копия процесса.
    Yield,
}

/// Проводник с MultiSelectModel=Player вызывает команду по разу на каждый
/// выбранный элемент. Чтобы получить ОДИН архив на всё выделение, первая
/// копия процесса пишет пути в общий файл и ждёт ~1.2 с, пока подтянутся
/// остальные, потом сжимает весь список; остальные копии просто
/// дописывают свой путь и выходят.
fn collect_batch(items: &[PathBuf]) -> Batch {
    // ключ партии — каталог первого элемента, чтобы разные выделения
    // в разных папках не смешивались
    let parent = items[0]
        .parent()
        .map(|p| p.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mut h: u64 = 0xcbf29ce484222325;
    for b in parent.as_bytes() {
        h = (h ^ (*b as u64)).wrapping_mul(0x100000001b3);
    }
    let batch = std::env::temp_dir().join(format!("AuraArcBatch-{h:016x}.txt"));

    let created = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&batch);
    let created = match created {
        Ok(f) => Ok(f),
        Err(_) => {
            // залипший batch-файл от упавшей/убитой копии навсегда ломал
            // «Сжать в архив» (все вызовы уходили в ветку Yield). Если файлу
            // больше минуты — он осиротевший: удаляем и пересоздаём. Гонку
            // между живыми копиями это не ловит: окно сбора 1.4 с.
            let stale = std::fs::metadata(&batch)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .map(|e| e > std::time::Duration::from_secs(60))
                .unwrap_or(false);
            if stale {
                let _ = std::fs::remove_file(&batch);
                std::fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&batch)
            } else {
                Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    "batch",
                ))
            }
        }
    };
    match created {
        Ok(_) => {
            // первая копия: пишем свои пути и ждём остальные
            let dump = |txt: String| {
                if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&batch) {
                    use std::io::Write;
                    let _ = f.write_all(txt.as_bytes());
                }
            };
            dump(
                items
                    .iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .collect::<Vec<_>>()
                    .join("\n")
                    + "\n",
            );
            let start = std::time::Instant::now();
            let mut last_len = usize::MAX;
            let mut stable_checks = 0u32;
            // Раунд 58 (80): раньше окно сбора партии было 0,5-1,4 с —
            // на одиночном файле это чистые 600+ мс простоя до диалога
            // (жалоба: «сохранение в разы дольше других архиваторов»).
            // Сиблинги Проводника приходят в первые ~150 мс; считаем
            // партию собранной после двух стабильных проверок (240 мс).
            while start.elapsed() < std::time::Duration::from_millis(500) {
                std::thread::sleep(std::time::Duration::from_millis(60));
                let len = std::fs::read_to_string(&batch)
                    .map(|s| s.lines().count())
                    .unwrap_or(0);
                if len == last_len && len >= items.len() {
                    // изменений нет уже 120 мс — считаем выделение собранным
                    stable_checks += 1;
                    if start.elapsed() > std::time::Duration::from_millis(180) && stable_checks >= 2
                    {
                        break;
                    }
                } else {
                    stable_checks = 0;
                }
                last_len = len;
            }
            let list = std::fs::read_to_string(&batch)
                .unwrap_or_default()
                .lines()
                .map(PathBuf::from)
                .filter(|p| p.exists())
                .collect::<Vec<_>>();
            let _ = std::fs::remove_file(&batch);
            let mut seen = std::collections::HashSet::new();
            let unique: Vec<PathBuf> = list
                .into_iter()
                .filter(|p| seen.insert(p.to_string_lossy().to_lowercase()))
                .collect();
            Batch::Compress(unique)
        }
        Err(_) => {
            // партия уже открыта другой копией — дописываем и выходим
            if let Ok(mut f) = std::fs::OpenOptions::new().append(true).open(&batch) {
                use std::io::Write;
                for p in items {
                    let _ = writeln!(f, "{}", p.display());
                }
            }
            Batch::Yield
        }
    }
}

pub fn run_compress(args: &[String]) -> i32 {
    let t_entry = std::time::Instant::now();
    if args.is_empty() {
        mb_error("Не выбраны файлы для сжатия.");
        return 1;
    }
    let items: Vec<PathBuf> = args
        .iter()
        .map(|a| PathBuf::from(a.trim_matches('"')))
        .filter(|p| p.exists())
        .collect();
    if items.is_empty() {
        mb_error("Выбранные файлы не найдены.");
        return 1;
    }

    // мультивыбор: Проводник вызывает команду поэлементно — собираем всё
    // в один архив; первый процесс ждёт остальные
    let items = match collect_batch(&items) {
        Batch::Yield => return 0,
        Batch::Compress(list) => list,
    };

    let s = Settings::load();
    let def_fmt = Format::from_label(&s.default_format);
    // раунд 54: уровень по шкале формата (.aura — 0..=22, остальные 0..=9)
    let def_lvl = s.default_level.min(auraarc_ui::fmt::max_level_for(def_fmt));
    // --fmt=<ext> / --level=<n> — для скриптов; иначе диалог выбора
    // формата и уровня перед сжатием (как просили: из контекстного меню
    // должно быть видно, во что сжимаем)
    let mut arg_fmt: Option<Format> = None;
    let mut arg_lvl: Option<u32> = None;
    // раунд 54: --vol=<МиБ> — разбить .aura на тома data-N.aura
    let mut arg_vol: Option<u64> = None;
    // Раунд 58 (54), аудит K-16: --kem=<файл.key> — пост-квантовое
    // шифрование ML-KEM из CLI/контекстного меню
    let mut arg_kem: Option<PathBuf> = None;
    for a in std::env::args().skip(1) {
        let lower = a.to_lowercase();
        if let Some(v) = lower.strip_prefix("--fmt=") {
            arg_fmt = Some(Format::from_label(v.trim_matches('"')));
        } else if let Some(v) = lower.strip_prefix("--level=") {
            arg_lvl = v.trim().parse::<u32>().ok();
        } else if let Some(v) = lower.strip_prefix("--vol=") {
            arg_vol = v.trim_matches('"').parse::<u64>().ok();
        } else if let Some(v) = a.strip_prefix("--kem=") {
            arg_kem = Some(PathBuf::from(v.trim_matches('"')));
        }
    }
    let env_pw = std::env::var("AURA_CLI_PW").ok().filter(|p| !p.is_empty());
    let (fmt, lvl, vol, pw) = match (arg_fmt, arg_lvl) {
        (Some(f), Some(l)) => (f, l, arg_vol.unwrap_or(0), env_pw),
        (Some(f), None) => (f, def_lvl, arg_vol.unwrap_or(0), env_pw),
        (None, Some(l)) => (def_fmt, l, arg_vol.unwrap_or(0), env_pw),
        (None, None) => {
            // Раунд 58 (42): диалог и окно прогресса — ОДНО GPUI-окно со
            // сменой контента (второе application().run() в процессе не
            // поднимает окно прогресса). Спецификацию операции собирает
            // замыкание make_op после подтверждения диалога.
            crate::startup::log(&format!(
                "cli: до диалога (сбор партии и опции) {} мс",
                t_entry.elapsed().as_millis()
            ));
            let make_op = build_compress_op(items.clone(), arg_vol.filter(|v| *v > 0));
            return cliwin::run_compress_dialog((def_fmt, def_lvl), make_op);
        }
    };
    // Раунд 58 (54), аудит K-16: ML-KEM-ключ (--kem=файл.key) — только
    // .aura; недействительный ключ → понятная ошибка вместо архива,
    // который нельзя открыть
    let auth = match arg_kem {
        Some(ref keyfile) if fmt == Format::Aura => {
            match auraarc_core::kem::load_pair_file(keyfile) {
                Ok((sk, _pk)) => Some(auraarc_core::archives::AuraAuth::MlKem(sk)),
                Err(e) => {
                    mb_error(&format!("Ключ ML-KEM не загружен: {e}"));
                    return 1;
                }
            }
        }
        Some(_) => {
            mb_error("--kem доступен только для формата .aura (--fmt=aura).");
            return 1;
        }
        None => None,
    };
    let opts = CompressOptions {
        format: fmt,
        level: lvl,
        // раунд 55: пароль из диалога (контекстное меню); шифрование —
        // только для форматов, которые его поддерживают
        password: pw
            .filter(|_| auraarc_ui::fmt::supports_password(fmt))
            .filter(|_| auth.is_none()),
        auth,
        dedup: false,
        method: auraarc_core::aura::CompressMethod::Hybr,
        // раунд 54: многотомность (.aura), --vol=<МиБ> или ползунок диалога
        volume_size: arg_vol
            .filter(|v| *v > 0)
            .or_else(|| if fmt == Format::Aura { Some(vol) } else { None })
            .filter(|v| *v > 0)
            .map(|v| v * 1024 * 1024),
    };

    let first = &items[0];
    let parent = first.parent().unwrap_or(Path::new(".")).to_path_buf();
    let stem = first
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "архив".into());
    let out = unique_dest(&parent, &stem, &format!(".{}", fmt.ext()));

    // итоги для окна прогресса: рекурсивный обход источников
    let (mut bytes_total, mut entries_total) = (0u64, 0u64);
    for it in &items {
        if it.is_file() {
            entries_total += 1;
            bytes_total += std::fs::metadata(it).map(|m| m.len()).unwrap_or(0);
        } else if let Ok(md) = walkdir_total(it) {
            bytes_total += md.0;
            entries_total += md.1;
        }
    }
    let items2 = items.clone();
    // сжимаем во временный подкаталог «.part»: при отмене/сбое не остаётся
    // архива с настоящим именем; при успехе переносим результат на место
    let part_dir = out.with_extension(format!("{}_part", fmt.ext()));
    let _ = std::fs::create_dir_all(&part_dir);
    let out_part = part_dir.join(
        out.file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("архив.7z")),
    );
    let out2 = out_part.clone();
    let out_final = out.clone();
    let part_dir2 = part_dir.clone();
    // раунд 54: признак многотомного вывода (тома stem-N.aura в part_dir)
    let multi = opts.volume_size.is_some();
    let opts2 = opts.clone();
    // подзаголовок «источники → архив»
    let subtitle = if items.len() <= 3 {
        items
            .iter()
            .map(|p| {
                p.file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        format!(
            "{} и ещё {}",
            items[0]
                .file_name()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default(),
            items.len() - 1
        )
    } + &format!(" → {}", out.display());
    let code = cliwin::run_with_progress(
        "AuraArc — Сжатие",
        "Сжатие архива",
        &subtitle,
        bytes_total,
        entries_total,
        cliwin::CancelCleanup::Files(vec![part_dir.clone()]),
        move || {
            let t0 = std::time::Instant::now();
            let part_dir = part_dir2.clone();
            archives::compress(&items2, &out2, &opts2)?;
            crate::startup::log(&format!(
                "cli: компрессия ядра {} мс",
                t0.elapsed().as_millis()
            ));
            if multi {
                // раунд 54: тома stem-N.aura лежат в part_dir — переносятся
                // по месту итога (rename одного файла терял бы тома)
                let stem = out_final
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                let parent = out_final.parent().unwrap_or(std::path::Path::new("."));
                let mut moved = 0usize;
                for e in std::fs::read_dir(&part_dir).map_err(|e| e.to_string())? {
                    let e = e.map_err(|e| e.to_string())?;
                    let name = e.file_name().to_string_lossy().to_string();
                    if name.starts_with(&stem) && name.ends_with(".aura") {
                        std::fs::rename(e.path(), parent.join(&name))
                            .map_err(|er| format!("не удалось перенести {name}: {er}"))?;
                        moved += 1;
                    }
                }
                if moved == 0 {
                    return Err("тома не найдены во временном каталоге".into());
                }
                Ok(())
            } else {
                std::fs::rename(&out2, &out_final)
                    .map_err(|e| format!("не удалось переименовать результат: {e}"))
            }?;
            crate::startup::log(&format!(
                "cli: финализация (тома/rename) {} мс",
                t0.elapsed().as_millis()
            ));
            Ok(())
        },
    );
    let _ = std::fs::remove_dir_all(&part_dir); // пусто после переименования
    if code == 0 {
        0
    } else {
        code
    }
}

/// Рекурсивный обход папки: суммарный размер и число файлов.
fn walkdir_total(dir: &Path) -> std::io::Result<(u64, u64)> {
    let mut bytes = 0u64;
    let mut files = 0u64;
    // (путь, глубина): reparse-точки не разворачиваем, глубина ≤ 64 —
    // защита от вечного обхода на junction-циклах
    let mut stack = vec![(dir.to_path_buf(), 0u32)];
    while let Some((d, depth)) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() && !crate::ops::is_reparse(&p) && depth < 64 {
                    stack.push((p, depth + 1));
                } else {
                    bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
                    files += 1;
                }
            }
        }
    }
    Ok((bytes, files))
}
