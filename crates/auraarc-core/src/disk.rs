//! Раунд 58 (77): служебные проверки диска назначения (стресс-тест
//! ~213,6 ГБ вскрыл гибель многочасовой упаковки на исходе места).
//!
//! - `free_disk_bytes` — свободное место на томе, где лежит путь
//!   (Windows: GetDiskFreeSpaceExW; вне Windows — None, preflight
//!   тихо пропускается).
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
    #[cfg(not(windows))]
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
        let s = path.to_string_lossy().into_owned();
        let pos = s.find(".tmp")?;
        Some(std::path::PathBuf::from(format!(
            "{}.tmprescue{}_rescue",
            &s[..pos + 4],
            &s[pos + 4..]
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
        // крупный временный файл — часы работы; не удаляем
        if let Some(rescue) = Self::rescue_name(&self.0) {
            let _ = std::fs::remove_file(&rescue);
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
            let _ = std::fs::remove_file(&rescue);
            if std::fs::rename(path, &rescue).is_ok() {
                return;
            }
        }
        // не удалось переименовать — оставляем как есть
        return;
    }
    let _ = std::fs::remove_file(path);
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
        let err = preflight_disk_space(
            &std::env::temp_dir(),
            u64::MAX / 2,
            "тестовой упаковки",
        )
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
}
