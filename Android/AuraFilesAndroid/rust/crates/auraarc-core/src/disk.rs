//! Раунд 58 (77): служебные проверки диска назначения (стресс-тест
//! ~213,6 ГБ вскрыл гибель многочасовой упаковки на исходе места).
//!
//! - `free_disk_bytes` — свободное место на томе, где лежит путь
//!   (Windows: GetDiskFreeSpaceExW; Unix: statvfs; иначе None и
//!   preflight тихо пропускается).
//! - `preflight_disk_space` — отказ ДО начала многочасовой работы, если
//!   по самой пессимистичной оценке (входные байты × коэффициент +
//!   запас) места не хватит. Упаковка без дедупликации может хранить
//!   данные как raw + FEC (≈ 105 % входа), а для многотомников
//!   вершина потребления — двойной объём (см. разделение на тома).

/// Свободное место (в байтах) на томе, где находится `path`.
/// `None` — платформа не поддерживает быстрый запрос (preflight пропуск).
pub fn free_disk_bytes(path: &std::path::Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let mut wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().collect();
        wide.push(0); // NUL-терминатор обязателен для Win32 (иначе сбой API)
        let mut avail: u64 = 0;
        let mut total: u64 = 0;
        let mut freeq: u64 = 0;
        let res = unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR::from_raw(wide.as_ptr()),
                Some(&mut avail),
                Some(&mut total),
                Some(&mut freeq),
            )
        };
        res.ok().map(|_| avail)
    }
    #[cfg(unix)]
    {
        // statvfs ближайшего существующего предка (путь может ещё не существовать)
        let mut dir = path;
        loop {
            if let Ok(cpath) = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()) {
                let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
                if unsafe { libc::statvfs(cpath.as_ptr(), stat.as_mut_ptr()) } == 0 {
                    let stat = unsafe { stat.assume_init() };
                    return Some((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64));
                }
            }
            dir = dir.parent()?;
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = path;
        None
    }
}

/// Отказ до начала работы, если по пессимистичной оценке выхода
/// (`need` байт) места на томе назначения точно не хватит.
pub fn preflight_disk_space(out: &std::path::Path, need: u64, what: &str) -> Result<(), String> {
    let Some(free) = free_disk_bytes(out) else {
        return Ok(());
    };
    if free >= need {
        return Ok(());
    }
    Err(format!(
        "Недостаточно места на диске назначения: для {what} нужно примерно {need_mib} МиБ, свободно {free_mib} МиБ. Освободите место или выберите другой диск — сборка не запускалась, данные на диске не тронуты.",
        need_mib = need / (1024 * 1024),
        free_mib = free / (1024 * 1024)
    ))
}

/// Гуманное обращение с большим временным файлом: при ошибке мы НЕ
/// уничтожаем многочасовую работу. Файлы < `KEEP_THRESHOLD` удаляются
/// сразу (мусор от мелких тестов); крупные переименовываются в
/// `*.tmprescue*` (узнаваемо recovery-сканером и пользователем) —
/// автосборка мусора за ними НЕ ходит, разбирается человек.
pub const TMP_KEEP_THRESHOLD: u64 = 512 * 1024 * 1024;

/// RAII-охранник временного файла упаковки: удалить маленький,
/// спасти большой.
pub struct TmpGuard(pub std::path::PathBuf);

impl TmpGuard {
    fn rescue_name(path: &std::path::Path) -> Option<std::path::PathBuf> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let s = path.to_string_lossy().into_owned();
        let pos = s.find(".tmp")?;
        // Уникальный суффикс (PID + счётчик + время): параллельные падения
        // не перезаписывают rescue-файлы друг друга (раньше целевое имя
        // удалялось перед rename — терялся предыдущий спасённый файл).
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        Some(std::path::PathBuf::from(format!(
            "{}.tmprescue{}_rescue_{}_{}_{}",
            &s[..pos + 4],
            &s[pos + 4..],
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed),
            millis
        )))
    }
}

impl Drop for TmpGuard {
    fn drop(&mut self) {
        let size = std::fs::metadata(&self.0).map(|m| m.len()).unwrap_or(0);
        if size < TMP_KEEP_THRESHOLD {
            let _ = std::fs::remove_file(&self.0);
            return;
        }
        // крупный временный файл — часы работы; не удаляем.
        // Цель уникальна (см. rescue_name) — существующий файл не трогаем.
        if let Some(rescue) = Self::rescue_name(&self.0) {
            if std::fs::rename(&self.0, &rescue).is_ok() {
                return;
            }
        }
        // переименование не удалось (том, права) — файл остаётся как есть;
        // удалять всё равно нельзя
        let _ = &self.0;
    }
}

/// Крупный временный файл/каталог вне RAII (после split/коммита):
/// при ошибке сохранить, а не удалить.
pub fn keep_or_remove(path: &std::path::Path) {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if size >= TMP_KEEP_THRESHOLD {
        if let Some(rescue) = TmpGuard::rescue_name(path) {
            if std::fs::rename(path, &rescue).is_ok() {
                return;
            }
        }
        // не удалось переименовать — оставляем как есть
        return;
    }
    let _ = std::fs::remove_file(path);
}

/// Уникальный путь временного файла рядом с `target` (тот же том —
/// rename/MoveFileEx не уйдёт через границу ФС).
/// Уникальность: имя файла цели + `tag` + PID + монотонный счётчик —
/// параллельные операции и несколько процессов не делят один tmp.
pub fn unique_tmp_sibling(target: &std::path::Path, tag: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(".{file_name}.{tag}.{}.{}", std::process::id(), n))
}

/// Атомарная замена файла: записывает содержимое во временный файл рядом,
/// fsync, затем атомарно заменяет целевой файл.
/// На Windows использует MoveFileExW с MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH
/// для гарантии атомарности и устойчивости к сбоям питания.
/// На других платформах — временный файл + rename (стандартный паттерн).
pub fn atomic_replace_file(target: &std::path::Path, contents: &[u8]) -> Result<(), String> {
    if target.file_name().is_none() {
        return Err("целевой путь не имеет имени файла".into());
    }
    let tmp_path = unique_tmp_sibling(target, "tmp");

    // Пишем во временный файл
    {
        use std::io::Write as _;
        let mut f = std::fs::File::create(&tmp_path)
            .map_err(|e| format!("создание временного файла {}: {e}", tmp_path.display()))?;
        f.write_all(contents)
            .map_err(|e| format!("запись временного файла: {e}"))?;
        f.sync_all()
            .map_err(|e| format!("fsync временного файла: {e}"))?;
    }

    // Атомарная замена
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS};

        let to_wide = |p: &std::path::Path| -> Vec<u16> {
            // Используем to_string_lossy() чтобы избежать необходимости импорта OsStrExt
            p.as_os_str()
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect()
        };
        let src_wide = to_wide(&tmp_path);
        let dst_wide = to_wide(target);

        // MOVEFILE_REPLACE_EXISTING (0x1) | MOVEFILE_WRITE_THROUGH (0x8)
        let flags = MOVE_FILE_FLAGS(0x1 | 0x8);

        let res = unsafe {
            MoveFileExW(
                PCWSTR::from_raw(src_wide.as_ptr()),
                PCWSTR::from_raw(dst_wide.as_ptr()),
                flags,
            )
        };
        if let Err(e) = res {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("атомарная замена файла: {e}"));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        // На Unix rename атомарен при замене в пределах одной ФС
        std::fs::rename(&tmp_path, target).map_err(|e| format!("атомарная замена файла: {e}"))
    }
}

/// Атомарная замена файла из временного файла (уже созданного и засинканного).
/// Полезно когда временный файл создаётся отдельно (например, через File::create).
pub fn atomic_replace_from_temp(
    tmp_path: &std::path::Path,
    target: &std::path::Path,
) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS};

        let to_wide = |p: &std::path::Path| -> Vec<u16> {
            p.as_os_str()
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect()
        };
        let src_wide = to_wide(tmp_path);
        let dst_wide = to_wide(target);

        let flags = MOVE_FILE_FLAGS(0x1 | 0x8); // MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH

        let res = unsafe {
            MoveFileExW(
                PCWSTR::from_raw(src_wide.as_ptr()),
                PCWSTR::from_raw(dst_wide.as_ptr()),
                flags,
            )
        };
        if let Err(e) = res {
            let _ = std::fs::remove_file(tmp_path);
            return Err(format!("атомарная замена файла: {e}"));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(tmp_path, target).map_err(|e| format!("атомарная замена файла: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_disk_bytes_returns_a_positive_value_on_windows() {
        let Some(free) = free_disk_bytes(&std::env::temp_dir()) else {
            return; // не-Windows: preflight тихо пропускается
        };
        assert!(free > 0);
    }

    #[test]
    fn preflight_refuses_when_free_space_is_far_below_the_estimate() {
        // 8 эксабибайт заведомо больше любого диска — отказ обязателен
        let err = preflight_disk_space(&std::env::temp_dir(), u64::MAX / 2, "тестовой упаковки")
            .unwrap_err();
        assert!(err.contains("Недостаточно места"));
    }

    #[test]
    fn tmpguard_keeps_large_tmp_and_deletes_small() {
        let d = std::env::temp_dir().join(format!("aura_disk_test_{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // маленький — удаляется
        let small = d.join("x.aura.tmp1_1");
        std::fs::write(&small, b"tiny").unwrap();
        drop(TmpGuard(small.clone()));
        assert!(!small.exists());
        // большой (>512 МиБ разреженно) — спасается в tmprescue
        let big = d.join("y.aura.tmp1_2");
        let f = std::fs::File::create(&big).unwrap();
        f.set_len(TMP_KEEP_THRESHOLD + 1024).unwrap();
        drop(f);
        drop(TmpGuard(big.clone()));
        let rescues: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            rescues.iter().any(|n| n.contains(".tmprescue")),
            "rescue-файл не создан: {rescues:?}"
        );
        for r in &rescues {
            let _ = std::fs::remove_file(d.join(r));
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn atomic_replace_file_creates_and_replaces() {
        let d = std::env::temp_dir().join(format!("aura_atomic_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let target = d.join("file.txt");

        // создание нового файла
        atomic_replace_file(&target, b"new content").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new content");

        // замена существующего
        atomic_replace_file(&target, b"replaced").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"replaced");

        // временных файлов не осталось
        let leftovers: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(
            leftovers.is_empty(),
            "остались временные файлы: {leftovers:?}"
        );

        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn atomic_replace_from_temp_replaces_existing() {
        let d = std::env::temp_dir().join(format!("aura_atomic_from_tmp_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let target = d.join("target.bin");
        std::fs::write(&target, b"old").unwrap();

        let tmp = d.join("target.bin.tmp");
        std::fs::write(&tmp, b"brand new").unwrap();
        atomic_replace_from_temp(&tmp, &target).unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), b"brand new");
        assert!(!tmp.exists(), "временный файл должен быть перемещён");

        let _ = std::fs::remove_dir_all(&d);
    }
}
