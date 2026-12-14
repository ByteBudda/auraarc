//! Многотомные архивы (этап 09): `data-1.aura`, `data-2.aura`, …
//!
//! Дизайн (7z-стиль, минимально инвазивный): архив упаковывается как
//! обычно (единый .aura с футером и трейлером в конце), затем нарезается
//! на тома — сырые последовательные срезы исходного файла БЕЗ собственных
//! заголовков. Последний том заканчивается трейлером → `open_index`
//! работает по нему как по обычному .aura. Глобальные смещения чанков
//! из футера остаются валидными в объединённом представлении томов;
//! `AuraReader` транслирует глобальное смещение в (том, локальное
//! смещение) на лету.
//!
//! Целостность: каждый чанк защищён собственным BLAKE3 в индексе, футер —
//! BLAKE3 в трейлере, поэтому порванный/недостающий том даёт честную
//! ошибку чтения или несовпадение хеша. Отдельные тома не редактируются
//! (append в многотомник не поддерживается — дозапись только в
//! однотомный архив).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use aura_arc::progress::report_progress_partial;

/// Разрезать архив `src` на тома по `vol_size` байт: `base-1.aura`,
/// `base-2.aura`, … (base — имя БЕЗ расширения). Последний том может
/// быть короче. Исходный файл НЕ удаляется. Возвращает пути и размеры
/// томов.
pub fn split_aura(src: &Path, base: &Path, vol_size: u64) -> Result<Vec<(PathBuf, u64)>, String> {
    if vol_size < 4 * 1024 {
        return Err("объём тома слишком мал (минимум 4 КиБ)".into());
    }
    let meta = std::fs::metadata(src).map_err(|e| e.to_string())?;
    let total = meta.len();
    if total == 0 {
        return Err("пустой архив".into());
    }
    let stem = volume_stem(base);
    let n_vols = total.div_ceil(vol_size);
    if n_vols > 9999 {
        return Err("слишком много томов".into());
    }
    let progress_file = base
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "archive.aura".to_string());
    report_progress_partial(&progress_file, "Сохранение томов", Some(total), 0);
    let mut progress_done = 0u64;
    let mut last_reported = 0u64;
    let mut last_report_at = std::time::Instant::now();
    let mut f = File::open(src).map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(n_vols as usize);
    let mut buf = vec![0u8; 1024 * 1024];
    for i in 0..n_vols {
        let path = volume_path(&stem, (i + 1) as u32);
        let mut vf = File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut written = 0u64;
        while written < vol_size {
            let want = (vol_size - written).min(buf.len() as u64) as usize;
            match f.read(&mut buf[..want]) {
                Ok(0) => break,
                Ok(n) => {
                    vf.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                    written += n as u64;
                    progress_done = progress_done.saturating_add(n as u64);
                    if progress_done.saturating_sub(last_reported) >= 4 * 1024 * 1024
                        || last_report_at.elapsed() >= std::time::Duration::from_millis(100)
                    {
                        report_progress_partial(
                            &progress_file,
                            "Сохранение томов",
                            Some(total),
                            progress_done.min(total),
                        );
                        last_reported = progress_done;
                        last_report_at = std::time::Instant::now();
                    }
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        if written == 0 {
            let _ = std::fs::remove_file(&path);
            break;
        }
        out.push((path, written));
    }
    if out.is_empty() {
        return Err("нарезка не дала томов".into());
    }
    report_progress_partial(
        &progress_file,
        "Сохранение томов",
        Some(total),
        progress_done.min(total),
    );
    Ok(out)
}

/// Собрать тома в единый файл (обратная операция; для конвертации или
/// исправления — распаковка работает и без сборки, через AuraReader).
pub fn join_volumes(vols: &[(PathBuf, u64)], out: &Path) -> Result<(), String> {
    let mut of = File::create(out).map_err(|e| e.to_string())?;
    for (p, len) in vols {
        let mut f = File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let actual = f.metadata().map_err(|e| e.to_string())?.len();
        if actual != *len {
            return Err(format!(
                "{}: размер {} ≠ ожидаемого {} (том изменён или неполный)",
                p.display(),
                actual,
                len
            ));
        }
        std::io::copy(&mut f, &mut of).map_err(|e| e.to_string())?;
    }
    of.sync_all().map_err(|e| e.to_string())?;
    Ok(())
}

/// Базовое имя без расширения (для формирования имён томов).
fn volume_stem(base: &Path) -> PathBuf {
    let s = base.as_os_str().to_string_lossy();
    let trimmed = s.strip_suffix(".aura").unwrap_or(&s);
    PathBuf::from(trimmed)
}

/// Путь тома N: `<stem>-N.aura`.
pub fn volume_path(stem: &Path, n: u32) -> PathBuf {
    PathBuf::from(format!("{}-{}.aura", stem.display(), n))
}

/// Распарсить `<stem>-N.aura` → (stem, N). None — не имя тома.
pub fn parse_volume_name(path: &Path) -> Option<(PathBuf, u32)> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    if !name.ends_with(".aura") {
        return None;
    }
    let core = &name[..name.len() - 5]; // без ".aura"
    let dash = core.rfind('-')?;
    let stem = &core[..dash];
    let num = &core[dash + 1..];
    if stem.is_empty() || num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u32 = num.parse().ok()?;
    if n == 0 {
        return None;
    }
    let parent = path.parent().unwrap_or(Path::new("."));
    Some((parent.join(format!("{stem}.aura")), n))
}

/// Перечислить тома набора по ЛЮБОМУ из путей: сортировка по номеру,
/// проверка непрерывности 1..N и существования всех файлов.
/// Возвращает (тома (путь, размер), номер известного тома).
pub fn find_volumes(any_path: &Path) -> Result<(Vec<(PathBuf, u64)>, u32), String> {
    let Some((stem, known)) = parse_volume_name(any_path) else {
        return Err(format!(
            "{}: это не том многотомного архива",
            any_path.display()
        ));
    };
    let dir = stem.parent().unwrap_or(Path::new("."));
    let stem_name = stem
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    // собираем все тома с этим stem в каталоге
    let mut found: Vec<(u32, PathBuf, u64)> = Vec::new();
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for e in entries.flatten() {
        let p = e.path();
        if let Some((st, n)) = parse_volume_name(&p) {
            if st == stem {
                let len = std::fs::metadata(&p).map_err(|e| e.to_string())?.len();
                found.push((n, p, len));
            }
        }
    }
    found.sort_by_key(|(n, _, _)| *n);
    // непрерывность 1..N
    for (i, (n, p, _)) in found.iter().enumerate() {
        if *n != (i + 1) as u32 {
            return Err(format!(
                "набор томов неполный: ожидается том {}, а найден {} ({})",
                i + 1,
                n,
                p.display()
            ));
        }
    }
    if found.is_empty() {
        // известный том не существует — честная ошибка с его номером
        let p = volume_path(
            &PathBuf::from(format!("{}/{}", dir.display(), stem_name)),
            known,
        );
        return Err(format!("том {} не найден", p.display()));
    }
    let vols: Vec<(PathBuf, u64)> = found.into_iter().map(|(_, p, l)| (p, l)).collect();
    Ok((vols, known))
}

/// Раунд 59 (10.4a): исходный набор готового .aura для SFX из готового
/// архива — одиночный файл сам по себе; любой том набора — все тома
/// по порядку 1..N (непрерывность проверяет `find_volumes`).
pub fn aura_source_volumes(path: &Path) -> Result<Vec<PathBuf>, String> {
    if parse_volume_name(path).is_some() {
        let (vols, _) = find_volumes(path)?;
        Ok(vols.into_iter().map(|(p, _)| p).collect())
    } else if path.is_file() {
        Ok(vec![path.to_path_buf()])
    } else {
        Err(format!("{}: файл не найден", path.display()))
    }
}

/// Для многотомника вернуть путь ПОСЛЕДНЕГО тома (там трейлер/футер);
/// для обычного .aura — путь без изменений. Ошибки набора томов
/// всплывают отсюда же.
pub fn resolve_archive_file(path: &Path) -> Result<PathBuf, String> {
    if parse_volume_name(path).is_some() {
        // Раунд 58 (43): аудит K-5 — имя `-N.aura` лишь ПОДСКАЗКА. Если
        // футер трейлера лежит целиком внутри этого файла — это
        // самостоятельный архив (независимые backup-1.aura и
        // backup-2.aura), склеивать их в один логический томник нельзя.
        // Для последнего тома настоящего набора (n ≥ 2) data_end
        // глобально и не влезает в этот том (тома ≥ 4 КиБ каждый).
        if let Some(tr) = crate::aura::read_trailer_file(path) {
            let in_this_file = tr
                .0
                .checked_add(tr.1)
                .is_some_and(|end| end <= std::fs::metadata(path).map(|m| m.len()).unwrap_or(0));
            if in_this_file {
                return Ok(path.to_path_buf());
            }
        }
        let (vols, _) = find_volumes(path)?;
        vols.last()
            .map(|(p, _)| p.clone())
            .ok_or_else(|| "нет томов".to_string())
    } else {
        Ok(path.to_path_buf())
    }
}

/// Читатель .aura: один файл или логическая конкатенация томов.
/// Смещения — глобальные (как в футере однотомного архива).
pub enum AuraReader {
    Single(File),
    Multi {
        vols: Vec<(PathBuf, u64)>,
        /// кумулятивные КОНЦЫ томов (в байтах объединения)
        ends: Vec<u64>,
        /// открытый том (индекс, дескриптор)
        cur: Option<(usize, File)>,
    },
}

impl AuraReader {
    /// Открыть по пути архива ИЛИ любого тома. Однотомный путь
    /// (без `-N.aura`) открывается как обычный файл.
    pub fn open(path: &Path) -> Result<Self, String> {
        if parse_volume_name(path).is_some() {
            let (vols, _) = find_volumes(path)?;
            let mut ends = Vec::with_capacity(vols.len());
            let mut acc = 0u64;
            for (_, len) in &vols {
                acc += len;
                ends.push(acc);
            }
            Ok(Self::Multi {
                vols,
                ends,
                cur: None,
            })
        } else {
            Ok(Self::Single(File::open(path).map_err(|e| e.to_string())?))
        }
    }

    /// Общий размер объединённого представления.
    pub fn total_len(&self) -> Result<u64, String> {
        match self {
            Self::Single(f) => Ok(f.metadata().map_err(|e| e.to_string())?.len()),
            Self::Multi { ends, .. } => ends.last().copied().ok_or_else(|| "нет томов".to_string()),
        }
    }

    /// Прочитать ровно buf.len() байт с глобального смещения.
    pub fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Result<(), String> {
        if buf.is_empty() {
            return Ok(());
        }
        // Раунд 58 (43): аудит K-6 — offset из футера не доверенный:
        // переполнение off + len крафнутым томником давало панику
        // (debug-assertions в release), а не честную ошибку.
        let want = off
            .checked_add(buf.len() as u64)
            .ok_or("Повреждённый индекс .aura (смещение чанка переполнено)")?;
        if want > self.total_len()? {
            return Err(format!(
                "Повреждённый индекс .aura (чтение за пределами архива: {}..{} из ...)",
                off, want
            ));
        }
        match self {
            Self::Single(f) => {
                f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
                f.read_exact(buf).map_err(|e| e.to_string())
            }
            Self::Multi { vols, ends, cur } => {
                let total = *ends.last().unwrap_or(&0);
                if want > total {
                    return Err(format!(
                        "чтение за пределами томов: {off}..{want} из {total}"
                    ));
                }
                let mut done = 0usize;
                while done < buf.len() {
                    let pos = off + done as u64;
                    // находим том с концом > pos
                    let vi = match ends.binary_search(&(pos + 1)) {
                        Ok(i) => i,
                        Err(i) => i,
                    };
                    let vi = vi.min(vols.len() - 1);
                    // открываем нужный том (кэш одного дескриптора)
                    if cur.as_ref().map(|(i, _)| *i) != Some(vi) {
                        let f = File::open(&vols[vi].0)
                            .map_err(|e| format!("{}: {e}", vols[vi].0.display()))?;
                        *cur = Some((vi, f));
                    }
                    let (_, f) = cur
                        .as_mut()
                        .ok_or("Внутренняя ошибка чтения томов (курсор не открыт)")?;
                    let vol_start = if vi == 0 { 0 } else { ends[vi - 1] };
                    let local = pos - vol_start;
                    f.seek(SeekFrom::Start(local)).map_err(|e| e.to_string())?;
                    let take = (buf.len() - done).min((vols[vi].1 - local) as usize);
                    f.read_exact(&mut buf[done..done + take])
                        .map_err(|e| format!("{}: {e}", vols[vi].0.display()))?;
                    done += take;
                }
                Ok(())
            }
        }
    }
}

// ==================== Тесты ====================

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("aura_vol_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn make_aura(dir: &Path) -> PathBuf {
        let src = dir.join("src");
        std::fs::create_dir_all(&src).unwrap();
        // несжимаемые данные ~1 МиБ, чтобы нарезка на мелкие тома в тестах
        // давала несколько томов
        let mut seed: u64 = 0xA11CE;
        let data: Vec<u8> = (0..1024 * 1024)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                (seed >> 33) as u8
            })
            .collect();
        std::fs::write(src.join("blob.bin"), &data).unwrap();
        let arc = dir.join("test.aura");
        let files = vec![src.join("blob.bin")];
        crate::aura::compress_aura(&files, &arc, 3).expect("pack");
        arc
    }

    #[test]
    fn split_and_reader_roundtrip() {
        let d = tmp("split");
        let arc = make_aura(&d);
        let base = d.join("data.aura");
        let vols = split_aura(&arc, &base, 64 * 1024).expect("split");
        assert!(vols.len() >= 2, "ожидается ≥ 2 томов: {vols:?}");
        for (i, (p, len)) in vols.iter().enumerate() {
            assert_eq!(
                p.file_name().unwrap().to_string_lossy(),
                format!("data-{}.aura", i + 1)
            );
            assert!(*len > 0);
            let actual = std::fs::metadata(p).unwrap().len();
            assert_eq!(actual, *len);
        }
        // сборка всех томов по любому из них
        let (found, known) = find_volumes(&vols[1].0).expect("find");
        assert_eq!(found.len(), vols.len());
        assert!(known == 2 || known == vols.len() as u32);
        // join даёт байт-точный оригинал
        let joined = d.join("joined.aura");
        join_volumes(&found, &joined).expect("join");
        let a = std::fs::read(&arc).unwrap();
        let b = std::fs::read(&joined).unwrap();
        assert_eq!(a, b, "join = оригинал");
        // чтение через AuraReader: трейлер (конец файла) и начало
        let mut r = AuraReader::open(&vols[1].0).expect("reader");
        assert_eq!(r.total_len().unwrap() as usize, a.len());
        let tail = &a[a.len() - 96..];
        let mut got = vec![0u8; 96];
        r.read_at((a.len() - 96) as u64, &mut got).unwrap();
        assert_eq!(got, tail, "трейлер через тома");
        let mut got2 = vec![0u8; 200];
        r.read_at(0, &mut got2).unwrap();
        assert_eq!(got2, &a[..200], "начало через тома");
        // чтение поперёк границы тома (граница на 64 КиБ)
        let mut got3 = vec![0u8; 128];
        r.read_at(64 * 1024 - 64, &mut got3).unwrap();
        assert_eq!(got3, &a[64 * 1024 - 64..64 * 1024 + 64], "стык томов");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn missing_volume_detected() {
        let d = tmp("miss");
        let arc = make_aura(&d);
        let base = d.join("data.aura");
        let vols = split_aura(&arc, &base, 32 * 1024).expect("split");
        assert!(vols.len() >= 3);
        // удаляем средний том
        std::fs::remove_file(&vols[1].0).unwrap();
        assert!(find_volumes(&vols[2].0).is_err(), "непрерывность нарушена");
        // удаляем последний том
        std::fs::remove_file(&vols[2].0).unwrap();
        assert!(AuraReader::open(&vols[0].0).is_err(), "нет последнего тома");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn name_parsing() {
        let (stem, n) = parse_volume_name(Path::new("C:/x/data-2.aura")).unwrap();
        assert_eq!(n, 2);
        assert_eq!(stem, PathBuf::from("C:/x/data.aura"));
        // база с дефисом: data-v2-3.aura → stem data-v2.aura
        let (stem, n) = parse_volume_name(Path::new("/tmp/data-v2-3.aura")).unwrap();
        assert_eq!(n, 3);
        assert_eq!(stem, PathBuf::from("/tmp/data-v2.aura"));
        assert!(parse_volume_name(Path::new("plain.aura")).is_none());
        assert!(parse_volume_name(Path::new("x--0.aura")).is_none()); // номер 0
        assert!(parse_volume_name(Path::new("x--abc.aura")).is_none());
    }

    /// Полный e2e: упаковка → нарезка → open_index ПО ЛЮБОМУ тому →
    /// extract_aura через тома → байт-точное сравнение распакованного.
    #[test]
    fn extract_through_volumes() {
        let d = tmp("extract");
        let arc = make_aura(&d);
        let base = d.join("data.aura");
        let vols = split_aura(&arc, &base, 96 * 1024).expect("split");
        assert!(vols.len() >= 2);
        // открываем индекс по СРЕДНЕМУ тому
        let mid = &vols[vols.len() / 2].0;
        let (index, _, _) = crate::aura::open_index(mid).expect("open_index по тому");
        let out = d.join("out");
        crate::aura::extract_aura(mid, &out, &index, None).expect("extract через тома");
        let orig = std::fs::read(d.join("src/blob.bin")).unwrap();
        let got = std::fs::read(out.join("blob.bin")).unwrap();
        assert_eq!(orig, got, "распаковка через тома байт-точна");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Раунд 58 (71): зашифрованный .aura, нарезанный на тома: индекс
    /// читается только с паролем, распаковка через средний том байт-точна.
    #[test]
    fn encrypted_volumes_roundtrip() {
        let d = tmp("encvol");
        let src = d.join("src");
        std::fs::create_dir_all(&src).unwrap();
        // несжимаемый payload, чтобы после сжатия осталось ≥ 2 томов
        let mut x = 0x9E37_79B9u32;
        let data: Vec<u8> = (0..400_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        std::fs::write(src.join("blob.bin"), &data).unwrap();
        let arc = d.join("secret.aura");
        let files = vec![src.join("blob.bin")];
        crate::aura::compress_aura_pw(&files, &arc, 3, Some("пароль")).expect("pack pw");
        let base = d.join("data.aura");
        let vols = split_aura(&arc, &base, 96 * 1024).expect("split");
        assert!(vols.len() >= 2, "нужно ≥ 2 тома: {vols:?}");
        let mid = &vols[vols.len() / 2].0;
        // без пароля запечатанный индекс не читается
        assert!(
            crate::aura::open_index(mid).is_err(),
            "индекс не должен читаться без пароля"
        );
        let secret = crate::aura::AuraSecret::Password("пароль".into());
        let (index, _, _) = crate::aura::open_index_secret(mid, Some(&secret))
            .expect("open_index с паролем по тому");
        let out = d.join("out");
        crate::aura::extract_aura(mid, &out, &index, Some("пароль"))
            .expect("extract через тома с паролем");
        assert_eq!(std::fs::read(out.join("blob.bin")).unwrap(), data);
        let _ = std::fs::remove_dir_all(&d);
    }
}
