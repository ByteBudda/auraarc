//! Стенд-контейнер HYSD (этапы 01+05): корпус файлов → FastCDC-чанки →
//! solid-блоки HYBR + метаданные с индексом дедупа.
//!
//! Раскладка (little-endian):
//! ```text
//! magic b"HYSD", u32 version = 2, u64 file_count, u32 block_count
//! файл[i]: u16 name_len, имя (UTF-8, «/»-разделитель), u64 size,
//!          [32] blake3, u32 range_count,
//!          диапазон[j]: u32 block, u64 offset, u64 len
//! блок[k]: u32 comp_len, comp_len байт контейнера HYBR
//! ```
//! Файл нарезается FastCDC (cdc.rs); BLAKE3 каждого чанка попадает в
//! глобальный индекс дедупа — уникальный чанк пишется в solid-блок один раз,
//! дубликаты (внутри и между файлами) ссылаются на тот же диапазон. Порядок
//! диапазонов файла — порядок чанков в файле; диапазоны могут ссылаться на
//! РАННИЕ блоки (дедуп назад), поэтому хеш файла — не хеш конкатенации
//! байтов, а BLAKE3 цепочки BLAKE3-хешей его чанков в порядке файла.
//! Пустые файлы не имеют диапазонов (хеш — BLAKE3 пустой строки).
//! block_count дописывается в заголовок в конце упаковки.
//!
//! Этап 06.2 — preflate: для .png (4 КиБ…256 МиБ) выполняется png_split;
//! при байт-точном раундтрипе файл хранится в режиме mode=1: содержимое =
//! varint(len журнала) + журнал PNG1 + распакованные данные (raw). Хеш в
//! метаданных — BLAKE3 исходного файла; verify для mode=1 восстанавливает
//! PNG из (журнал, raw) и сверяет исходный BLAKE3. При любом расхождении на
//! упаковке — откат в режим mode=0 (обычные чанки).

use crate::block::{compress_block, compress_block_hybr, decompress_block};
use crate::cdc::cut;
use crate::cdc::Chunker;
use crate::preflate::{get_varint, png_recombine, png_split_checked, put_varint, zip_recombine, zip_split_checked};
use blake3::Hasher;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const STAND_MAGIC: [u8; 4] = *b"HYSD";
pub const STAND_VERSION: u32 = 3;
/// Целевой объём solid-блока (как CHUNK_TARGET в .aura).
pub const BLOCK_TARGET: usize = 32 * 1024 * 1024;

/// Режим хранения файла.
pub const MODE_PLAIN: u8 = 0;
/// Preflate (журнал PNG1/ZIP1 + raw в диапазонах; вид определяется магией).
pub const MODE_PREFLATE: u8 = 1;
/// Границы preflate-попытки по размеру файла.
const PF_MIN: u64 = 4 * 1024;
const PF_MAX: u64 = 256 * 1024 * 1024;

/// Расширения, для которых есть preflate-контейнер.
fn pf_candidate(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "zip" | "jar" | "apk" | "docx" | "xlsx" | "pptx" | "epub" | "odt" | "ods" | "odp" | "whl" | "ipa"
    )
}

/// Оценка выгодности preflate: распаковка окупается, только если журнал +
/// raw после сжатия HYBR меньше, чем сжатый исходник. Точное сравнение
/// дорого (полное сжатие twice), поэтому сжимаем образец (начало + середина)
/// обоих представлений быстрым путём и экстраполируем.
fn pf_worthwhile(orig: &[u8], stored: &[u8]) -> bool {
    let sample_ratio = |d: &[u8]| -> f64 {
        if d.is_empty() {
            return 1.0;
        }
        let take = (1 << 20).min(d.len());
        let mut s = Vec::with_capacity(take * 2);
        s.extend_from_slice(&d[..take]);
        if d.len() > 3 * take {
            let mid = d.len() / 2;
            s.extend_from_slice(&d[mid..mid + take]);
        }
        let comp = compress_block(&s, 9).map(|c| c.len()).unwrap_or(s.len());
        comp as f64 / s.len() as f64
    };
    let est_stored = sample_ratio(stored) * stored.len() as f64;
    let est_orig = sample_ratio(orig) * orig.len() as f64;
    est_stored < est_orig * 0.98
}

#[derive(Debug, Clone)]
pub struct StandFile {
    pub name: String,
    pub size: u64,
    pub hash: [u8; 32],
    /// 0 — обычные чанки; 1 — preflate (журнал PNG1 + raw в диапазонах).
    pub mode: u8,
    /// (block, offset в блоке, len)
    pub ranges: Vec<(u32, u64, u64)>,
}

#[derive(Debug)]
pub struct PackReport {
    pub files: u64,
    pub raw_bytes: u64,
    pub packed_bytes: u64,
    pub blocks: u64,
    pub secs: f64,
    /// Субфайловый FastCDC: всего чанков / дубликатов / байт в дубликатах.
    pub chunks: u64,
    pub dup_chunks: u64,
    pub dup_bytes: u64,
    /// Файлов, упакованных через preflate (mode=1).
    pub pf_files: u64,
    /// Байт чётности FEC (0 — FEC не использовался).
    pub fec_parity: u64,
}

pub struct VerifyReport {
    pub files_ok: usize,
    pub failed: Vec<String>,
    pub raw_bytes: u64,
    pub packed_bytes: u64,
    pub secs: f64,
    /// Блоков, восстановленных из FEC-чётности.
    pub repaired_blocks: u64,
}

/// Рекурсивный список файлов каталога, детерминированный порядок.
fn collect_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let entries = std::fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        let mut subdirs = Vec::new();
        for e in entries {
            let e = e.map_err(|err| err.to_string())?;
            let p = e.path();
            let ft = e.file_type().map_err(|err| err.to_string())?;
            if ft.is_dir() {
                subdirs.push(p);
            } else if ft.is_file() {
                out.push(p);
            }
        }
        subdirs.sort();
        for s in subdirs {
            stack.push(s);
    // этап 04: группировка по классам — код (exe/dll/rlib/so/obj) в начало
        }
    }
    // solid-блоки получаются однородными
    out.sort_by_key(|p| (file_class(p), p.to_string_lossy().to_lowercase()));
    Ok(out)
}

fn file_class(p: &Path) -> u8 {
    let ext = p
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "exe" | "dll" | "rlib" | "so" | "dylib" | "o" | "obj" | "a" | "lib" => 0,
        _ => 1,
    }
}

fn rel_name(dir: &Path, p: &Path) -> String {
    p.strip_prefix(dir)
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Магия FEC-секции контейнера (после метаданных файлов).
const FEC_MAGIC: [u8; 4] = *b"FEC1";
/// Целевое число шардов данных при контейнерной FEC.
const FEC_K_TARGET: usize = 200;

/// Упаковать каталог: файлы конкатенируются, нарезаются на solid-блоки
/// 32 МиБ (собственный HYBR), блоки сжимаются параллельно; метаданные
/// (имя, размер, BLAKE3, диапазоны в блоках) пишутся в конец контейнера.
pub fn pack_dir(
    dir: &Path,
    out: &Path,
    level: u32,
    progress: Arc<dyn Fn(u64) + Send + Sync>,
    hybr: bool,
) -> Result<PackReport, String> {
    pack_dir_fec(dir, out, level, progress, hybr, None)
}

/// То же с опциональной FEC-защитой блочного потока (Reed-Solomon):
/// `fec_m = Some(m)` — дописать секцию FEC1 с m шардами чётности
/// (восстанавливает любые ≤ m потерянных шардов; шард данных к =
/// ceil(поток/shard_len) ≤ 200). Шард покрывает поток блоков
/// (u32 comp_len + payload), метаданные файлов вне FEC.
pub fn pack_dir_fec(
    dir: &Path,
    out: &Path,
    level: u32,
    progress: Arc<dyn Fn(u64) + Send + Sync>,
    hybr: bool,
    fec_m: Option<usize>,
) -> Result<PackReport, String> {
    let files = collect_files(dir)?;
    if files.is_empty() {
        return Err("Каталог пуст — упаковывать нечего".into());
    }
    let t0 = std::time::Instant::now();
    let mut of = File::create(out).map_err(|e| e.to_string())?;
    let mut wbuf = std::io::BufWriter::with_capacity(1 << 20, &mut of);
    wbuf.write_all(&STAND_MAGIC).map_err(|e| e.to_string())?;
    wbuf.write_all(&STAND_VERSION.to_le_bytes()).map_err(|e| e.to_string())?;
    wbuf.write_all(&(files.len() as u64).to_le_bytes()).map_err(|e| e.to_string())?;
    let block_count_pos = wbuf.seek(SeekFrom::Current(4)).map_err(|e| e.to_string())? - 4;

    let n_workers = std::thread::available_parallelism()
        .map(|n| n.get().min(16))
        .unwrap_or(2);
    let (job_tx, job_rx) = std::sync::mpsc::sync_channel::<(u32, Vec<u8>)>(n_workers * 2);
    let job_rx = Arc::new(std::sync::Mutex::new(job_rx));
    let (res_tx, res_rx) =
        std::sync::mpsc::sync_channel::<Result<(u32, Vec<u8>), String>>(n_workers * 2);
    let stand_files: Arc<Mutex<Vec<StandFile>>> = Arc::new(Mutex::new(Vec::new()));
    let raw_bytes = Arc::new(AtomicU64::new(0));

    let mut next = 0u32;
    let mut stats: (u64, u64, u64, u64) = (0, 0, 0, 0);

    std::thread::scope(|s| -> Result<(), String> {        // пул сжатия
        for _ in 0..n_workers {
            let job_rx = job_rx.clone();
            let res_tx = res_tx.clone();
            s.spawn(move || {
                loop {
                    let Ok((idx, data)) = job_rx.lock().unwrap().recv() else { break };
                    match if hybr {
                        compress_block_hybr(&data, level)
                    } else {
                        compress_block(&data, level)
                    } {
                        Ok(p) => {
                            if res_tx.send(Ok((idx, p))).is_err() {
                                break;
                            }
                        }
                        Err(e) => {
                            let _ = res_tx.send(Err(e));
                            break;
                        }
                    }
                }
            });
        }
        drop(job_rx);
        drop(res_tx);

        // читатель: файлы → FastCDC → индекс дедупа → блоки в job_tx
        let files_c = files.clone();
        let dir_c = dir.to_path_buf();
        let files_out = stand_files.clone();
        let raw_c = raw_bytes.clone();
        let progress_c = progress.clone();
        let reader = s.spawn(move || {
            let send = |cur: &mut Vec<u8>, idx: u32| -> Result<(), String> {
                // Передаём владение заполненным solid-блоком без копирования,
                // но сразу возвращаем читателю буфер полной ёмкости: после
                // первого flush не наращиваем его заново геометрическими
                // realloc при чтении следующего гигантского файла.
                let block = std::mem::replace(
                    cur,
                    Vec::with_capacity(BLOCK_TARGET + (1 << 20)),
                );
                job_tx
                    .send((idx, block))
                    .map_err(|_| "Читатель остановлен".to_string())
            };
            let mut chunker = Chunker::new();
            // индекс дедупа: BLAKE3 чанка → (блок, offset); чанк пишется в
            // solid-блок один раз, дубликаты ссылаются на тот же диапазон
            let mut index: HashMap<[u8; 32], (u32, u64)> = HashMap::new();
            let mut stats = (0u64, 0u64, 0u64); // chunks, dup_chunks, dup_bytes
            let mut cur: Vec<u8> = Vec::with_capacity(BLOCK_TARGET + (1 << 20));
            let mut block_idx = 0u32;
            // обработка чанка: дедуп + добавление в solid-блок; хеш файла —
            // цепочка BLAKE3-хешей чанков (порядок файла; расположение блоков
            // может быть произвольным из-за дедупа)
            let mut pf_files = 0u64;
            let mut process = |ch: &[u8],
                               ranges: &mut Vec<(u32, u64, u64)>,
                               fhash: &mut Hasher|
             -> Result<(), String> {
                stats.0 += 1;
                let ch_hash = *Hasher::new().update(ch).finalize().as_bytes();
                fhash.update(&ch_hash);
                let entry = if let Some(&(b, o)) = index.get(&ch_hash) {
                    stats.1 += 1;
                    stats.2 += ch.len() as u64;
                    (b, o)
                } else {
                    if BLOCK_TARGET - cur.len() < ch.len() {
                        send(&mut cur, block_idx)?;
                        block_idx += 1;
                    }
                    let e = (block_idx, cur.len() as u64);
                    cur.extend_from_slice(ch);
                    index.insert(ch_hash, e);
                    e
                };
                ranges.push((entry.0, entry.1, ch.len() as u64));
                Ok(())
            };
            let mut buf = vec![0u8; 4 << 20];
            for (fi, p) in files_c.iter().enumerate() {
                let mut f = File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
                let size = f.metadata().map_err(|e| e.to_string())?.len();
                raw_c.fetch_add(size, Ordering::Relaxed);
                // preflate-попытка: png/zip-семейство 4 КиБ…256 МиБ,
                // байт-точный раундтрип; при успехе хранится журнал + raw
                // (откат при несовпадении)
                let mut pf: Option<(Vec<u8>, [u8; 32])> = None; // (stored, hash оригинала)
                let ext = p
                    .extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                if pf_candidate(&ext) && size >= PF_MIN && size <= PF_MAX {
                    let mut bytes = Vec::with_capacity(size as usize);
                    f.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
                    let sp = if ext == "png" {
                        png_split_checked(&bytes)
                    } else {
                        zip_split_checked(&bytes)
                    };
                    if let Some(sp) = sp {
                        let mut b = Vec::with_capacity(sp.rec.len() + sp.raw.len() + 10);
                        put_varint(&mut b, sp.rec.len() as u64);
                        b.extend_from_slice(&sp.rec);
                        b.extend_from_slice(&sp.raw);
                        if pf_worthwhile(&bytes, &b) {
                            let hash = *Hasher::new().update(&bytes).finalize().as_bytes();
                            pf = Some((b, hash));
                        }
                    }
                    // курсор вернулся в начало: неудача → обычный режим с того же файла
                    f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
                }
                let mut hasher = Hasher::new();
                let mut ranges: Vec<(u32, u64, u64)> = Vec::new();
                if let Some((stored, hash)) = pf {
                    pf_files += 1;
                    for (o, l) in cut(&stored) {
                        process(&stored[o..o + l], &mut ranges, &mut hasher)?;
                    }
                    files_out.lock().unwrap().push(StandFile {
                        name: rel_name(&dir_c, p),
                        size,
                        hash,
                        mode: MODE_PREFLATE,
                        ranges,
                    });
                    if fi % 64 == 0 {
                        progress_c(raw_c.load(Ordering::Relaxed));
                    }
                    continue;
                }
                let mut done = 0u64;
                while done < size {
                    let want = (size - done).min((buf.len() - chunker.in_chunk) as u64) as usize;
                    let got = f.read(&mut buf[chunker.in_chunk..chunker.in_chunk + want])
                        .map_err(|e| e.to_string())?;
                    if got == 0 {
                        return Err(format!("{}: неожиданный конец файла", p.display()));
                    }
                    // переносимые байты уже в хеше файла — только новые
                    // хеш файла — цепочка хешей чанков (считается в process)
                    let filled = chunker.in_chunk + got;
                    let bounds = chunker.scan(&buf, filled);
                    for (a, b) in &bounds {
                        process(&buf[*a..*b], &mut ranges, &mut hasher)?;
                    }
                    chunker.rotate(&mut buf, filled);
                    done += got as u64;
                }
                if let Some(tail) = chunker.finish() {
                    process(&buf[..tail], &mut ranges, &mut hasher)?;
                }
                let hash: [u8; 32] = *hasher.finalize().as_bytes();
                files_out.lock().unwrap().push(StandFile {
                    name: rel_name(&dir_c, p),
                    size,
                    hash,
                    mode: MODE_PLAIN,
                    ranges,
                });
                if fi % 64 == 0 {
                    progress_c(raw_c.load(Ordering::Relaxed));
                }
            }
            if !cur.is_empty() {
                send(&mut cur, block_idx)?;
                block_idx += 1;
            }
            Ok((block_idx, stats, pf_files))
        });

        // писатель (главный поток): приём сжатых блоков, запись по порядку;
        // конец — закрытие канала воркерами (после исчерпания всех заданий)
        let mut pending: std::collections::BTreeMap<u32, Vec<u8>> = Default::default();
        loop {
            match res_rx.recv() {
                Ok(Ok((idx, payload))) => {
                    pending.insert(idx, payload);
                }
                Ok(Err(e)) => return Err(e),
                Err(_) => break, // канал закрыт (воркеры завершились)
            }
            while let Some(p) = pending.remove(&next) {
                let mut hdr = [0u8; 4];
                hdr.copy_from_slice(&(p.len() as u32).to_le_bytes());
                wbuf.write_all(&hdr).map_err(|e| e.to_string())?;
                wbuf.write_all(&p).map_err(|e| e.to_string())?;
                next += 1;
            }
        }
        while let Some(p) = pending.remove(&next) {
            let mut hdr = [0u8; 4];
            hdr.copy_from_slice(&(p.len() as u32).to_le_bytes());
            wbuf.write_all(&hdr).map_err(|e| e.to_string())?;
            wbuf.write_all(&p).map_err(|e| e.to_string())?;
            next += 1;
        }
        match reader.join() {
            Ok(Ok((t, st, pf))) => {
                if next != t {
                    return Err(format!(
                        "HYBR: читатель насчитал {} блоков, записано {}",
                        t, next
                    ));
                }
                stats = (st.0, st.1, st.2, pf)
            }
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err("Поток чтения прерван".into()),
        }
        Ok(())
    })?;

    // метаданные файлов
    let stand_files = Arc::try_unwrap(stand_files).unwrap_or_default();
    let stand_files = stand_files.into_inner().unwrap();
    let total = next as u32;
    for f in &stand_files {
        let name = f.name.as_bytes();
        wbuf.write_all(&(name.len() as u16).to_le_bytes()).map_err(|e| e.to_string())?;
        wbuf.write_all(name).map_err(|e| e.to_string())?;
        wbuf.write_all(&f.size.to_le_bytes()).map_err(|e| e.to_string())?;
        wbuf.write_all(&f.hash).map_err(|e| e.to_string())?;
        wbuf.write_all(&[f.mode]).map_err(|e| e.to_string())?;
        wbuf.write_all(&(f.ranges.len() as u32).to_le_bytes()).map_err(|e| e.to_string())?;
        for (b, o, l) in &f.ranges {
            wbuf.write_all(&b.to_le_bytes()).map_err(|e| e.to_string())?;
            wbuf.write_all(&o.to_le_bytes()).map_err(|e| e.to_string())?;
            wbuf.write_all(&l.to_le_bytes()).map_err(|e| e.to_string())?;
        }
    }
    wbuf.flush().map_err(|e| e.to_string())?;
    drop(wbuf);
    let packed_total = of.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    // block_count в заголовок
    of.seek(SeekFrom::Start(block_count_pos)).map_err(|e| e.to_string())?;
    of.write_all(&total.to_le_bytes()).map_err(|e| e.to_string())?;

    // FEC-постпроход: поток блоков (u32 comp_len + payload) с позиции 20
    // читается последовательно, чётность аккумулируется по шардам
    let mut fec_parity = 0u64;
    if let Some(mfec) = fec_m {
        if mfec == 0 || mfec > 128 {
            return Err("fec: m должен быть в 1..=128".into());
        }
        // пересканируем заголовки блоков → длины потока
        let mut rf = File::open(out).map_err(|e| e.to_string())?;
        rf.seek(SeekFrom::Start(20)).map_err(|e| e.to_string())?;
        let mut stream_len = 0u64;
        for _ in 0..total {
            let mut b4 = [0u8; 4];
            rf.read_exact(&mut b4).map_err(|e| e.to_string())?;
            let clen = u32::from_le_bytes(b4) as u64;
            stream_len += 4 + clen;
            rf.seek(SeekFrom::Current(clen as i64)).map_err(|e| e.to_string())?;
        }
        let shard_len = (stream_len.div_ceil(FEC_K_TARGET as u64) as usize).max(64 * 1024);
        let k = stream_len.div_ceil(shard_len as u64) as usize;
        let mut pb = crate::fec::ParityBuilder::new(k, mfec, shard_len)
            .map_err(|e| format!("fec: {e}"))?;
        rf.seek(SeekFrom::Start(20)).map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; shard_len];
        for i in 0..k {
            let take = shard_len.min((stream_len - (i as u64 * shard_len as u64)) as usize);
            rf.read_exact(&mut buf[..take]).map_err(|e| e.to_string())?;
            pb.push_shard(&buf[..take]).map_err(|e| format!("fec: {e}"))?;
        }
        let parity = pb.finish();
        of.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
        let mut wb = std::io::BufWriter::with_capacity(1 << 20, &mut of);
        wb.write_all(&FEC_MAGIC).map_err(|e| e.to_string())?;
        wb.write_all(&[k as u8, mfec as u8]).map_err(|e| e.to_string())?;
        wb.write_all(&(shard_len as u32).to_le_bytes()).map_err(|e| e.to_string())?;
        for p in &parity {
            wb.write_all(p).map_err(|e| e.to_string())?;
        }
        wb.flush().map_err(|e| e.to_string())?;
        fec_parity = parity.len() as u64 * shard_len as u64;
        let _ = shard_len;
    }
    of.sync_all().map_err(|e| e.to_string())?;

    Ok(PackReport {
        files: stand_files.len() as u64,
        raw_bytes: raw_bytes.load(Ordering::Relaxed),
        packed_bytes: packed_total,
        blocks: next as u64,
        secs: t0.elapsed().as_secs_f64(),
        chunks: stats.0,
        dup_chunks: stats.1,
        dup_bytes: stats.2,
        pf_files: stats.3,
        fec_parity,
    })
}

/// Прочитать секцию FEC1 (если есть) из текущей позиции файла:
/// (k, m, shard_len, шарды чётности). Если магия не FEC1 — откатить
/// позицию и вернуть None.
fn read_fec_section(
    f: &mut File,
) -> Result<Option<(usize, usize, usize, Vec<Vec<u8>>)>, String> {
    let pos = f.seek(SeekFrom::Current(0)).map_err(|e| e.to_string())?;
    let mut magic = [0u8; 4];
    match f.read_exact(&mut magic) {
        Ok(()) => {}
        Err(_) => {
            f.seek(SeekFrom::Start(pos)).map_err(|e| e.to_string())?;
            return Ok(None);
        }
    }
    if magic != FEC_MAGIC {
        f.seek(SeekFrom::Start(pos)).map_err(|e| e.to_string())?;
        return Ok(None);
    }
    let mut hdr = [0u8; 6];
    f.read_exact(&mut hdr).map_err(|e| e.to_string())?;
    let k = hdr[0] as usize;
    let m = hdr[1] as usize;
    let shard_len = u32::from_le_bytes(hdr[2..6].try_into().unwrap()) as usize;
    if k == 0 || m == 0 || shard_len == 0 {
        return Err("HYSD: некорректная FEC-секция".into());
    }
    let mut parity = Vec::with_capacity(m);
    for _ in 0..m {
        let mut p = vec![0u8; shard_len];
        f.read_exact(&mut p).map_err(|e| e.to_string())?;
        parity.push(p);
    }
    Ok(Some((k, m, shard_len, parity)))
}

/// Проверить стенд-файл: распаковать блоки, восстановить каждый файл
/// по диапазонам, сверить BLAKE3 (потоково, без хранения файлов в памяти).
pub fn verify_file(
    path: &Path,
    progress: Arc<dyn Fn(u64) + Send + Sync>,
) -> Result<VerifyReport, String> {
    let t0 = std::time::Instant::now();
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let packed_bytes = f.metadata().map_err(|e| e.to_string())?.len();
    let mut hdr = [0u8; 16];
    f.read_exact(&mut hdr).map_err(|e| e.to_string())?;
    if hdr[..4] != STAND_MAGIC {
        return Err("HYSD: неверная сигнатура".into());
    }
    if u32::from_le_bytes(hdr[4..8].try_into().unwrap()) != STAND_VERSION {
        return Err("HYSD: версия не поддерживается".into());
    }
    let file_count = u64::from_le_bytes(hdr[8..16].try_into().unwrap());
    let mut b4 = [0u8; 4];
    f.read_exact(&mut b4).map_err(|e| e.to_string())?;
    let block_count = u32::from_le_bytes(b4);
    // блоки идут сразу за заголовком, метаданные — после них: сканируем
    // заголовки блоков (длины), пропуская payload, и запоминаем позиции
    let mut block_lens: Vec<u32> = Vec::with_capacity(block_count as usize);
    for _ in 0..block_count {
        let mut bh = [0u8; 4];
        f.read_exact(&mut bh).map_err(|e| e.to_string())?;
        let clen = u32::from_le_bytes(bh);
        block_lens.push(clen);
        f.seek(SeekFrom::Current(clen as i64)).map_err(|e| e.to_string())?;
    }
    let mut files: Vec<StandFile> = Vec::with_capacity(file_count as usize);
    let mut raw_bytes = 0u64;
    for _ in 0..file_count {
        let mut n2 = [0u8; 2];
        f.read_exact(&mut n2).map_err(|e| e.to_string())?;
        let n = u16::from_le_bytes(n2) as usize;
        let mut name = vec![0u8; n];
        f.read_exact(&mut name).map_err(|e| e.to_string())?;
        let mut rest = [0u8; 8 + 32 + 1 + 4];
        f.read_exact(&mut rest).map_err(|e| e.to_string())?;
        let size = u64::from_le_bytes(rest[..8].try_into().unwrap());
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&rest[8..40]);
        let mode = rest[40];
        let rc = u32::from_le_bytes(rest[41..45].try_into().unwrap()) as usize;
        let mut ranges = Vec::with_capacity(rc);
        for _ in 0..rc {
            let mut r = [0u8; 20];
            f.read_exact(&mut r).map_err(|e| e.to_string())?;
            ranges.push((
                u32::from_le_bytes(r[..4].try_into().unwrap()),
                u64::from_le_bytes(r[4..12].try_into().unwrap()),
                u64::from_le_bytes(r[12..20].try_into().unwrap()),
            ));
        }
        raw_bytes += size;
        files.push(StandFile {
            name: String::from_utf8_lossy(&name).into_owned(),
            size,
            hash,
            mode,
            ranges,
        });
    }
    let meta_end = f.seek(SeekFrom::Current(0)).map_err(|e| e.to_string())?;
    let mut by_block: Vec<Vec<(usize, u64, u64)>> =
        (0..block_count as usize).map(|_| Vec::new()).collect();
    for (fi, fl) in files.iter().enumerate() {
        for (b, o, l) in &fl.ranges {
            by_block[*b as usize].push((fi, *o, *l));
        }
    }
    let mut failed = Vec::new();
    let mut files_ok = 0usize;
    // пустые файлы (без диапазонов)
    let empty_hash: [u8; 32] = *Hasher::new().finalize().as_bytes();
    for fl in &files {
        if fl.ranges.is_empty() {
            if fl.hash == empty_hash && fl.size == 0 {
                files_ok += 1;
            } else {
                failed.push(fl.name.clone());
            }
        }
    }
    // Проход 1: распаковка блоков → BLAKE3 каждого диапазона (чанка).
    // Диапазоны файла могут ссылаться на произвольные блоки (дедуп),
    // поэтому хеш файла считается по цепочке хешей чанков (проход 2).
    let mut chunk_hashes: HashMap<(u32, u64, u64), [u8; 32]> = HashMap::new();
    // для preflate-файлов нужны байты чанков (восстановление исходника)
    let mut pf_bytes: HashMap<(u32, u64, u64), Vec<u8>> = HashMap::new();
    // пометить чанки распакованного блока (общая для основного прохода
    // и после FEC-восстановления)
    let note_block = |bi: u32,
                          raw: &[u8],
                          chunk_hashes: &mut HashMap<(u32, u64, u64), [u8; 32]>,
                          pf_bytes: &mut HashMap<(u32, u64, u64), Vec<u8>>| {
        for (fi, off, len) in &by_block[bi as usize] {
            let slice = &raw[*off as usize..(*off + *len) as usize];
            if files[*fi].mode == MODE_PREFLATE {
                pf_bytes.insert((bi, *off, *len), slice.to_vec());
            }
            let h = *Hasher::new().update(slice).finalize().as_bytes();
            chunk_hashes.insert((bi, *off, *len), h);
        }
    };
    let mut block_hdr = [0u8; 4];
    f.seek(SeekFrom::Start(20)).map_err(|e| e.to_string())?;
    // поток блоков: смещение каждого блока внутри потока (для FEC)
    let mut stream_off = Vec::with_capacity(block_count as usize);
    let mut cur_off = 0u64;
    let mut damaged: Vec<u32> = Vec::new();
    for bi in 0..block_count {
        f.read_exact(&mut block_hdr).map_err(|e| e.to_string())?;
        let clen = u32::from_le_bytes(block_hdr) as usize;
        debug_assert_eq!(clen as u32, block_lens.get(bi as usize).copied().unwrap_or(0));
        stream_off.push(cur_off);
        cur_off += 4 + clen as u64;
        let mut payload = vec![0u8; clen];
        f.read_exact(&mut payload).map_err(|e| e.to_string())?;
        match decompress_block(&payload) {
            Ok(raw) => note_block(bi, &raw, &mut chunk_hashes, &mut pf_bytes),
            Err(_) => damaged.push(bi),
        }
        if bi % 8 == 0 {
            progress(((bi + 1) as u64) * BLOCK_TARGET as u64);
        }
    }
    // FEC-восстановление повреждённых блоков (если есть секция FEC1)
    let mut repaired = 0u64;
    if !damaged.is_empty() {
        f.seek(SeekFrom::Start(meta_end)).map_err(|e| e.to_string())?;
        let fec = read_fec_section(&mut f)?;
        if let Some((k, m, shard_len, parity)) = fec {
            let stream_len: u64 = block_lens
                .iter()
                .map(|&l| 4u64 + l as u64)
                .sum();
            let k_expect = stream_len.div_ceil(shard_len as u64) as usize;
            if k_expect != k || k + m > 255 || parity.len() != m || parity.iter().any(|p| p.len() != shard_len) {
                return Err("HYSD: FEC-секция не соответствует блочному потоку".into());
            }
            // шарды-стирания: покрывают диапазоны повреждённых блоков
            let mut erasure = vec![false; k];
            for &bi in &damaged {
                let off = stream_off[bi as usize];
                let end = off + 4 + block_lens[bi as usize] as u64;
                let s0 = (off / shard_len as u64) as usize;
                let s1 = ((end - 1) / shard_len as u64) as usize;
                for s in s0..=s1.min(k - 1) {
                    erasure[s] = true;
                }
            }
            // вычитать уцелевшие шарды данных с диска
            let mut input: Vec<Option<Vec<u8>>> = Vec::with_capacity(k + m);
            for i in 0..k {
                if erasure[i] {
                    input.push(None);
                    continue;
                }
                let start = i as u64 * shard_len as u64;
                let take = (shard_len as u64).min(stream_len.saturating_sub(start)) as usize;
                f.seek(SeekFrom::Start(20 + start)).map_err(|e| e.to_string())?;
                let mut sh = vec![0u8; shard_len];
                f.read_exact(&mut sh[..take]).map_err(|e| e.to_string())?;
                input.push(Some(sh));
            }
            for p in parity {
                input.push(Some(p));
            }
            let shards = crate::fec::decode(shard_len, &input, k, m)
                .map_err(|e| format!("HYSD: FEC: {e}"))?;
            // собрань исходные payload'ы повреждённых блоков из шардов
            // (диапазон блока в потоке: u32 comp_len + payload)
            for &bi in &damaged {
                let off = stream_off[bi as usize] + 4;
                let end = off + block_lens[bi as usize] as u64;
                let mut payload = Vec::with_capacity((end - off) as usize);
                let mut pos = off;
                while pos < end {
                    let si = (pos / shard_len as u64) as usize;
                    let in_shard = (pos % shard_len as u64) as usize;
                    let take = ((shard_len - in_shard) as u64).min(end - pos) as usize;
                    payload.extend_from_slice(&shards[si][in_shard..in_shard + take]);
                    pos += take as u64;
                }
                match decompress_block(&payload) {
                    Ok(raw) => {
                        note_block(bi, &raw, &mut chunk_hashes, &mut pf_bytes);
                        repaired += 1;
                    }
                    Err(_) => {}

                }
            }
        }
    }
    // mode=1 — восстановить содержимое (varint len журнала + журнал + raw),
    // собрать файл через png_recombine/zip_recombine (по магии) и сверить BLAKE3.
    for fl in &files {
        if fl.ranges.is_empty() {
            continue;
        }
        if fl.mode == MODE_PREFLATE {
            let ok = (|| -> Option<bool> {
                let mut stored = Vec::new();
                for r in &fl.ranges {
                    stored.extend_from_slice(pf_bytes.get(r)?);
                }
                let mut pos = 0usize;
                let jl = get_varint(&stored, &mut pos).ok()? as usize;
                if pos + jl > stored.len() {
                    return None;
                }
                let rec = &stored[pos..pos + jl];
                pos += jl;
                let raw = &stored[pos..];
                let orig = if rec.len() >= 4 && &rec[..4] == b"ZIP1" {
                    zip_recombine(raw, rec).ok()?
                } else {
                    png_recombine(raw, rec).ok()?
                };
                Some(*Hasher::new().update(&orig).finalize().as_bytes() == fl.hash)
            })();
            if ok == Some(true) {
                files_ok += 1;
            } else {
                failed.push(fl.name.clone());
            }
            continue;
        }
        let mut fh = Hasher::new();
        let mut ok = true;
        for r in &fl.ranges {
            match chunk_hashes.get(r) {
                Some(ch) => {
                    fh.update(ch);
                }
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && fh.finalize().as_bytes() == &fl.hash {
            files_ok += 1;
        } else {
            failed.push(fl.name.clone());
        }
    }
    Ok(VerifyReport {
        files_ok,
        failed,
        raw_bytes,
        packed_bytes,
        secs: t0.elapsed().as_secs_f64(),
        repaired_blocks: repaired,
    })
}
