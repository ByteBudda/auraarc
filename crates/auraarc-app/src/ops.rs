//! Фоновые операции с архивами (потоки + события для UI).
//! aura-arc не предоставляет встроенный прогресс, поэтому используется
//! глобальный хук `aura_arc::progress`: экстракторы и архиваторы сообщают
//! о каждой записи, а операции пересылают это в UI событием Progress.

use auraarc_core::archives::CompressOptions;
use auraarc_core::sfx::SfxConfig;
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
    /// Размер текущей записи, если известен.
    pub file_size: Option<u64>,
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

pub struct OpHandle {
    pub rx: mpsc::Receiver<OpEvent>,
    /// Слот политики чистки при отмене (заполняется воркером перед работой;
    /// gui_open передаёт его же в окно прогресса).
    pub cleanup: crate::cliwin::CancelSlot,
}

fn spawn_job<F>(job: F) -> OpHandle
where
    F: FnOnce(&mpsc::Sender<OpEvent>, &crate::cliwin::CancelSlot) + Send + 'static,
{
    let (tx, rx) = mpsc::channel::<OpEvent>();
    let cleanup = crate::cliwin::new_cancel_slot();
    let slot = cleanup.clone();
    std::thread::spawn(move || job(&tx, &slot));
    OpHandle { rx, cleanup }
}

// ---------------------------------------------------------------------------
// Прогресс: хук aura-arc → события канала
// ---------------------------------------------------------------------------

pub(crate) struct ProgressGuard;
impl Drop for ProgressGuard {
    fn drop(&mut self) {
        aura_arc::progress::set_progress_handler(None);
    }
}

/// Установить хук прогресса aura-arc, пересылающий события в `tx`.
/// Возвращает guard: при drop хук снимается.
pub(crate) fn install_progress(
    tx: mpsc::Sender<OpEvent>,
    stage: &'static str,
    bytes_total: Option<u64>,
    entries_total: Option<u64>,
) -> ProgressGuard {
    // троттлинг: не чаще ~8 раз в секунду, чтобы не заваливать UI
    let last = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(1)));
    let handler: aura_arc::progress::ProgressHandler = Arc::new(move |info| {
        // Хук GUI-окна прогресса: обновление окна, пауза, отмена.
        // Работает и для CLI-окна (там нейтрален — у него свой хендлер).
        crate::cliwin::progress_hook(info);
        let mut ok = false;
        if let Ok(mut t) = last.lock() {
            if t.elapsed() >= Duration::from_millis(120) {
                *t = Instant::now();
                ok = true;
            }
        }
        if ok || info.done {
            let _ = tx.send(OpEvent::Progress(ProgressMsg {
                stage: info.stage.clone(),
                file: info.file.clone(),
                index: info.index,
                bytes_done: info.bytes_done,
                file_size: info.file_size,
                done: info.done,
                bytes_total,
                entries_total,
            }));
        }
    });
    // stage для aura-arc-хуков — их собственные строки («Извлечение», «Упаковка»),
    // поэтому формальный параметр здесь не используется; он нужен для ручных
    // Progress-событий конкретной операции.
    let _ = stage;
    aura_arc::progress::set_progress_handler(Some(handler));
    // итоги для GUI-окна прогресса (если открыто)
    crate::cliwin::gui_set_totals(bytes_total, entries_total);
    ProgressGuard
}

/// Суммарный объём источников: (байты, число файлов). Каталоги — рекурсивно.
/// Точка повторной обработки (junction/symlink)? Обход по таким путям
/// бесконечен на циклах (junction C:\loop → C:\).
pub(crate) fn is_reparse(p: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    std::fs::symlink_metadata(p)
        .map(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
        .unwrap_or(false)
}

pub(crate) fn source_totals(files: &[PathBuf]) -> (u64, u64) {
    fn walk(p: &Path, bytes: &mut u64, count: &mut u64, depth: u32) {
        // reparse-точки не разворачиваем + ограничение глубины — защита от
        // вечного обхода на junction-циклах
        if p.is_dir() && !is_reparse(p) && depth < 64 {
            if let Ok(rd) = std::fs::read_dir(p) {
                for e in rd.flatten() {
                    walk(&e.path(), bytes, count, depth + 1);
                }
            }
        } else if let Ok(m) = std::fs::metadata(p) {
            *bytes += m.len();
            *count += 1;
        }
    }
    let mut bytes = 0;
    let mut count = 0;
    for f in files {
        walk(f, &mut bytes, &mut count, 0);
    }
    (bytes, count)
}

// ---------------------------------------------------------------------------
// Операции
// ---------------------------------------------------------------------------

/// Выполнить работу с учётом отмены: паника отмены перехватывается, после
/// развёртывания чистка выполняется повторно (воркер мог успеть создать
/// файлы после первой чистки в потоке окна).
fn run_tracked<F>(slot: &crate::cliwin::CancelSlot, work: F) -> Result<String, String>
where
    F: FnOnce() -> Result<String, String>,
{
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work));
    if crate::cliwin::window_cancelled() {
        crate::cliwin::run_slot_cleanup(slot);
        return Ok("Операция отменена".into());
    }
    match res {
        Ok(r) => r,
        Err(_) => Err("Фоновая операция завершилась аварийно".into()),
    }
}

fn run_extract_job(
    tx: &mpsc::Sender<OpEvent>,
    slot: &crate::cliwin::CancelSlot,
    path: PathBuf,
    dir: PathBuf,
    password: Option<String>,
    done_text: String,
) {
    // общий объём для процентов (если список читается без пароля — и с ним)
    let totals = auraarc_core::archives::list_totals(&path, password.as_deref());
    let _guard = install_progress(tx.clone(), "Извлечение", totals.map(|t| t.0), totals.map(|t| t.1));
    // политика отмены: снапшот назначения — удаляем только созданное
    *slot.lock().unwrap() = crate::cliwin::CancelCleanup::Dest {
        dir: dir.clone(),
        keep: Arc::new(crate::cliwin::snapshot_dest(&dir)),
    };
    let res = run_tracked(slot, || {
        match password {
            Some(p) => auraarc_core::archives::extract_with_password(&path, &dir, Some(&p)),
            None => auraarc_core::archives::extract(&path, &dir),
        }
        .map(|_| done_text.clone())
    });
    let _ = tx.send(OpEvent::Done(res));
}

/// Извлечение всего архива в каталог.
pub fn run_extract(path: PathBuf, dir: PathBuf) -> OpHandle {
    spawn_job(move |tx, slot| {
        run_extract_job(&tx, &slot, path, dir, None, "Готово".to_string());
    })
}

/// Извлечение с паролем.
pub fn run_extract_pw(path: PathBuf, dir: PathBuf, password: String) -> OpHandle {
    spawn_job(move |tx, slot| {
        run_extract_job(
            &tx,
            &slot,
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
    spawn_job(move |tx, slot| {
        let totals = auraarc_core::archives::list_totals(&path, password.as_deref());
        let _guard = install_progress(tx.clone(), "Извлечение", totals.map(|t| t.0), totals.map(|t| t.1));
        let n = indices.len();
        // политика отмены: снапшот назначения — удаляем только созданное
        *slot.lock().unwrap() = crate::cliwin::CancelCleanup::Dest {
            dir: dir.clone(),
            keep: Arc::new(crate::cliwin::snapshot_dest(&dir)),
        };
        let res = run_tracked(&slot, || {
            match (&password, flat) {
                (None, false) => auraarc_core::archives::extract_selected(&path, &dir, &indices),
                (None, true) => auraarc_core::archives::extract_selected_flat_ex(
                    &path, &dir, &indices, None, overwrite,
                ),
                (Some(p), false) => {
                    auraarc_core::archives::extract_selected_with_password(&path, &dir, &indices, Some(p))
                }
                (Some(p), true) => auraarc_core::archives::extract_selected_flat_ex(
                    &path, &dir, &indices, Some(p), overwrite,
                ),
            }
            .map(|_| format!("Извлечено записей: {} → {}", n, dir.display()))
        });
        let _ = tx.send(OpEvent::Done(res));
    })
}

/// Извлечение «рядом с номером»: существующие файлы не трогаются, новые
/// получают «имя (2).ext» (для плоского режима — тот же дедуп по корню).
pub fn run_extract_rename(
    path: PathBuf,
    dir: PathBuf,
    indices: Vec<u32>,
    password: Option<String>,
    flat: bool,
) -> OpHandle {
    spawn_job(move |tx, slot| {
        let totals = auraarc_core::archives::list_totals(&path, password.as_deref());
        let _guard = install_progress(tx.clone(), "Извлечение", totals.map(|t| t.0), totals.map(|t| t.1));
        let n = indices.len();
        // политика отмены: снапшот назначения — удаляем только созданное
        *slot.lock().unwrap() = crate::cliwin::CancelCleanup::Dest {
            dir: dir.clone(),
            keep: Arc::new(crate::cliwin::snapshot_dest(&dir)),
        };
        let res = run_tracked(&slot, || {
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
    path: PathBuf,
    password: Option<String>,
) {
    let totals = auraarc_core::archives::list_totals(&path, password.as_deref());
    let _guard = install_progress(tx.clone(), "Проверка", totals.map(|t| t.0), totals.map(|t| t.1));
    // проверка идёт во временный каталог tempfile (самочистится при панике)
    let res = run_tracked(slot, || {
        match password {
            Some(p) => auraarc_core::archives::test_archive_with_password(&path, Some(&p)),
            None => auraarc_core::archives::test_archive(&path),
        }
        .map(|_| "Тест пройден: ошибок нет".to_string())
    });
    let _ = tx.send(OpEvent::Done(res));
}

pub fn run_test(path: PathBuf) -> OpHandle {
    spawn_job(move |tx, slot| run_test_job(&tx, &slot, path, None))
}

/// Проверка целостности с паролем.
pub fn run_test_pw(path: PathBuf, password: String) -> OpHandle {
    spawn_job(move |tx, slot| run_test_job(&tx, &slot, path, Some(password)))
}

pub fn run_compress(files: Vec<PathBuf>, out: PathBuf, opts: CompressOptions) -> OpHandle {
    spawn_job(move |tx, slot| {
        // частичный вывод удаляется при отмене целиком (это НЕ каталог
        // назначения и не прежние данные пользователя)
        *slot.lock().unwrap() = crate::cliwin::CancelCleanup::Files(vec![out.clone()]);
        let (bytes, count) = source_totals(&files);
        let _guard = install_progress(tx.clone(), "Упаковка", Some(bytes), Some(count));
        let res = run_tracked(&slot, || {
            auraarc_core::archives::compress(&files, &out, &opts)
                .map(|_| format!("Создан архив: {}", out.display()))
        });
        let _ = tx.send(OpEvent::Done(res));
    })
}

/// Сборка SFX-установщика: архив в памяти + заглушка + конфиг + трейлер.
/// Раунд 57 (10.2): `ico` — байты выбранного .ico; непустой → иконка
/// вставляется в КОПИЮ ЗАГЛУШКИ через UpdateResourceW (RT_GROUP_ICON/
/// RT_ICON) ещё ДО конкатенации: UpdateResourceW переписывает PE и
/// затирает данные за последней секцией (оверлей с payload и трейлером
/// был бы уничтожен — поэтому в готовый установщик вставлять нельзя).
/// Ошибка вставки НЕ срывает сборку: установщик остаётся со стандартной
/// иконкой, а предупреждение уходит в журнал и в итоговый статус.
pub fn run_build_sfx(
    files: Vec<PathBuf>,
    stub_path: PathBuf,
    out_path: PathBuf,
    opts: CompressOptions,
    cfg: SfxConfig,
    ico: Vec<u8>,
) -> OpHandle {
    spawn_job(move |tx, slot| {
        let res = run_tracked(&slot, || (|| -> Result<String, String> {
            let (bytes, count) = source_totals(&files);
            let archive = {
                let _guard =
                    install_progress(tx.clone(), "Упаковка", Some(bytes), Some(count));
                auraarc_core::archives::compress_to_bytes(&files, &opts)?
            };
            let _ = tx.send(OpEvent::Progress(ProgressMsg {
                stage: "Сборка".into(),
                file: out_path.display().to_string(),
                index: 0,
                bytes_done: 0,
                file_size: None,
                done: true,
                bytes_total: None,
                entries_total: None,
            }));
            let stub = std::fs::read(&stub_path).map_err(|e| {
                format!("Не удалось прочитать заглушку {}: {e}", stub_path.display())
            })?;
            // Раунд 57: своя иконка exe (UpdateResourceW) — в копию заглушки
            // ДО сборки (см. док-комментарий run_build_sfx). Негодный .ico —
            // не ошибка сборки: ставим без иконки, честное предупреждение.
            let mut note = String::new();
            let stub = if ico.is_empty() {
                stub
            } else {
                let tmp_stub = std::env::temp_dir()
                    .join(format!("AuraArcSfxStub_{}.exe", std::process::id()));
                let embedded = (|| -> Result<Vec<u8>, String> {
                    std::fs::write(&tmp_stub, &stub)
                        .map_err(|e| format!("{}: {e}", tmp_stub.display()))?;
                    auraarc_sfx::embed::embed_icon_in_exe(&tmp_stub, &ico)?;
                    std::fs::read(&tmp_stub)
                        .map_err(|e| format!("{}: {e}", tmp_stub.display()))
                })();
                let _ = std::fs::remove_file(&tmp_stub);
                match embedded {
                    Ok(s) => s,
                    Err(e) => {
                        let msg = format!("иконка не вставлена ({e})");
                        let _ = crate::startup::log(&format!("SFX-иконка: {msg}"));
                        note = format!(" ({msg})");
                        stub
                    }
                }
            };
            let installer = auraarc_core::sfx::build_installer(&stub, &archive, &cfg, None);
            std::fs::write(&out_path, &installer)
                .map_err(|e| format!("Не удалось записать {}: {e}", out_path.display()))?;
            Ok(format!("Установщик собран: {}{note}", out_path.display()))
        })());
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
        let mut handle = run_compress(
            srcs.clone(),
            d.join("p.aura"),
            core::archives::CompressOptions {
                format: core::archives::Format::Aura,
                level: 5,
                password: None,
                dedup: false,
                method: core::aura::CompressMethod::Hybr,
                volume_size: None,
            },
        );
        let mut max_done = 0u64;
        let mut total_seen = false;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let mut done = false;
        while !done && std::time::Instant::now() < deadline {
            match handle.rx.recv_timeout(std::time::Duration::from_millis(200)) {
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
}
