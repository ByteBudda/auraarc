//! Стенд-контейнер HYSD (этапы 01+05): корпус файлов → FastCDC-чанки →
//! solid-блоки HYBR + метаданные с индексом дедупа.
//!
//! Раскладка HYSD v3 (little-endian):
//! ```text
//! magic b"HYSD", u32 version, u64 file_count, u32 block_count
//! блок[k]: u32 comp_len, comp_len байт контейнера HYBR
//! файл[i]: u16 name_len, имя (UTF-8, «/»-разделитель), u64 size,
//!          [32] blake3, u8 mode, u32 range_count,
//!          диапазон[j]: u32 block, u64 offset, u64 len
//! optional: b"FEC1", u8 k, u8 m, u32 shard_len, m parity shards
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

use crate::block::{
    compress_block_hybr_with_hint, compress_block_with_hint, decompress_block_limited, BlockHint,
};
use crate::cdc::cut;
use crate::cdc::Chunker;
use crate::preflate::{
    get_varint, png_recombine, png_split_checked, put_varint, zip_recombine, zip_split_checked,
};
use crate::LockRecover as _;
use blake3::Hasher;
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub const STAND_MAGIC: [u8; 4] = *b"HYSD";
pub const STAND_VERSION: u32 = 3;
/// Целевой объём solid-блока (как CHUNK_TARGET в .aura).
pub const BLOCK_TARGET: usize = 32 * 1024 * 1024;
// Parser budgets for untrusted HYSD. The decoded indexes and block buffers
// are bounded independently of the archive's claimed counts and lengths.
const MAX_VERIFY_FILES: usize = 100_000;
const MAX_VERIFY_BLOCKS: usize = 100_000;
const MAX_VERIFY_RANGES: usize = 1_000_000;
const MAX_VERIFY_METADATA_BYTES: usize = 128 * 1024 * 1024;
const MAX_VERIFY_NAME_BYTES: usize = 32 * 1024 * 1024;
const MAX_VERIFY_BLOCK_BYTES: usize = 64 * 1024 * 1024;
const MAX_VERIFY_RAW_BLOCK_BYTES: usize = BLOCK_TARGET;
const MAX_VERIFY_PREFLATE_FILE_BYTES: usize = 768 * 1024 * 1024 + 10;
/// Working-set budget for FEC reconstruction (input plus decoded shards).
const MAX_VERIFY_FEC_BYTES: usize = 128 * 1024 * 1024;
const MIN_FILE_RECORD_BYTES: u64 = 47; // name_len + fixed metadata, empty name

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
        "png"
            | "zip"
            | "jar"
            | "apk"
            | "docx"
            | "xlsx"
            | "pptx"
            | "epub"
            | "odt"
            | "ods"
            | "odp"
            | "whl"
            | "ipa"
    )
}

/// Оценка выгодности preflate: распаковка окупается, только если журнал +
/// raw после сжатия HYBR меньше, чем сжатый исходник. Точное сравнение
/// дорого (полное сжатие twice), поэтому сжимаем образец (начало + середина)
/// обоих представлений быстрым путём и экстраполируем.
fn pf_worthwhile(orig: &[u8], stored: &[u8]) -> bool {
    // Раунд 58 (23): оценщик — собственный (жадный L9 + точный rANS-счёт).
    // Раньше проба шла через compress_block(9) — zstd-путь, обесточенный
    // при декодестрификации: гейт ложно отклонял precomp-файлы.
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
        crate::lz_split::sample_coded_len(&s) as f64 / s.len() as f64
    };
    let est_stored = sample_ratio(stored) * stored.len() as f64;
    if std::env::var_os("PF_DEBUG").is_some() {
        eprintln!(
            "[PF] orig={} stored={} est_s={:.0} est_o={:.0}",
            orig.len(),
            stored.len(),
            est_stored,
            sample_ratio(orig) * orig.len() as f64
        );
    }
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

/// Приоритеты одновременно задают детерминированную solid-группировку.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum FileClass {
    Code,
    Text,
    Deflate,
    RawMedia,
    GamePackage,
    Incompressible,
    Generic,
}

impl FileClass {
    fn block_hint(self) -> BlockHint {
        match self {
            Self::Code => BlockHint::Code,
            Self::Text => BlockHint::Text,
            Self::Deflate => BlockHint::Deflate,
            Self::RawMedia => BlockHint::RawMedia,
            Self::GamePackage => BlockHint::GamePackage,
            Self::Incompressible => BlockHint::Incompressible,
            Self::Generic => BlockHint::Generic,
        }
    }
}

#[derive(Debug, Clone)]
struct ScannedFile {
    path: PathBuf,
    class: FileClass,
    extension: String,
    relative_name: String,
    sort_name: String,
}

const FILE_CLASS_SAMPLE_BYTES: usize = 32 * 1024;
const FILE_CLASS_INCOMPRESSIBLE_ENTROPY: f64 = 7.85;
const FILE_CLASS_CODE_ENTROPY_LIMIT: f64 = 7.8;
const FILE_CLASS_DELTA_GAIN: f64 = 0.35;

/// Рекурсивный список файлов: классификация читает только префикс, а сортировка
/// выстраивает однородные группы до FastCDC и solid-сборки.
fn collect_files(dir: &Path) -> Result<Vec<ScannedFile>, String> {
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
                let extension = normalized_extension(&p);
                let sample = read_classification_sample(&p)?;
                let class = classify_file_sample(&extension, &sample);
                let relative_name = rel_name(dir, &p);
                out.try_reserve(1)
                    .map_err(|_| "Не удалось расширить список файлов".to_string())?;
                out.push(ScannedFile {
                    path: p,
                    class,
                    extension,
                    sort_name: relative_name.to_lowercase(),
                    relative_name,
                });
            }
        }
        subdirs.sort();
        for s in subdirs {
            stack.push(s);
        }
    }
    sort_scanned_files(&mut out);
    Ok(out)
}

fn sort_scanned_files(files: &mut [ScannedFile]) {
    files.sort_by(|a, b| {
        a.class
            .cmp(&b.class)
            .then_with(|| a.extension.cmp(&b.extension))
            .then_with(|| a.sort_name.cmp(&b.sort_name))
            .then_with(|| a.relative_name.cmp(&b.relative_name))
    });
}

fn normalized_extension(p: &Path) -> String {
    p.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

fn read_classification_sample(path: &Path) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut limited = file.take(FILE_CLASS_SAMPLE_BYTES as u64);
    let mut sample = Vec::with_capacity(FILE_CLASS_SAMPLE_BYTES);
    limited
        .read_to_end(&mut sample)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(sample)
}

fn classify_file_sample(extension: &str, sample: &[u8]) -> FileClass {
    let entropy = sample_entropy(sample);

    if let Some(dds_class) = classify_dds(sample) {
        return dds_class;
    }
    // Сигнатуры ZIP/PNG/GZIP сильнее расширения, в том числе для SFX ZIP.
    if has_deflate_signature(sample) {
        return FileClass::Deflate;
    }
    // У игровых контейнеров важен block-level entropy gate: не классифицируем
    // целый .ucas как incompressible по одному Oodle-сегменту в начале.
    if is_game_package_extension(extension) {
        return FileClass::GamePackage;
    }
    if has_raw_media_signature(sample) {
        return FileClass::RawMedia;
    }
    if has_precompressed_media_signature(sample) {
        return FileClass::Incompressible;
    }
    if has_code_signature(sample) {
        return if entropy > FILE_CLASS_CODE_ENTROPY_LIMIT {
            FileClass::Incompressible
        } else {
            FileClass::Code
        };
    }
    if is_printable_utf8(sample) {
        return FileClass::Text;
    }
    if sample.is_empty() && is_text_extension(extension) {
        return FileClass::Text;
    }
    // PCM и TGA не имеют надёжной общей сигнатуры.
    if matches!(extension, "pcm" | "tga") {
        return FileClass::RawMedia;
    }
    if entropy > FILE_CLASS_INCOMPRESSIBLE_ENTROPY {
        return if has_delta_signal(sample, entropy) {
            FileClass::RawMedia
        } else {
            FileClass::Incompressible
        };
    }
    FileClass::Generic
}

fn sample_entropy(sample: &[u8]) -> f64 {
    if sample.is_empty() {
        return 0.0;
    }
    let mut histogram = [0u64; 256];
    for &byte in sample {
        histogram[byte as usize] += 1;
    }
    entropy_from_histogram(&histogram, sample.len())
}

fn entropy_from_histogram(histogram: &[u64; 256], sample_len: usize) -> f64 {
    if sample_len == 0 {
        return 0.0;
    }
    let total = sample_len as f64;
    histogram
        .iter()
        .filter(|&&count| count != 0)
        .map(|&count| {
            let probability = count as f64 / total;
            -probability * probability.log2()
        })
        .sum()
}

fn has_delta_signal(sample: &[u8], raw_entropy: f64) -> bool {
    (1..=4).any(|stride| {
        let mut histogram = [0u64; 256];
        let prefix = stride.min(sample.len());
        for &byte in &sample[..prefix] {
            histogram[byte as usize] += 1;
        }
        for index in prefix..sample.len() {
            let delta = sample[index].wrapping_sub(sample[index - stride]);
            histogram[delta as usize] += 1;
        }
        raw_entropy - entropy_from_histogram(&histogram, sample.len()) >= FILE_CLASS_DELTA_GAIN
    })
}

fn is_printable_utf8(sample: &[u8]) -> bool {
    let text = match std::str::from_utf8(sample) {
        Ok(text) => text,
        Err(error) if error.error_len().is_none() => {
            let Ok(text) = std::str::from_utf8(&sample[..error.valid_up_to()]) else {
                return false;
            };
            text
        }
        Err(_) => return false,
    };
    if text.is_empty() || sample.contains(&0) {
        return false;
    }
    let mut chars = 0usize;
    let mut printable = 0usize;
    for ch in text.chars() {
        chars += 1;
        if !ch.is_control() || ch.is_whitespace() {
            printable += 1;
        }
    }
    chars != 0 && printable * 100 >= chars * 85
}

fn has_deflate_signature(sample: &[u8]) -> bool {
    sample.starts_with(b"\x89PNG\r\n\x1a\n")
        || sample
            .windows(4)
            .any(|w| w == b"PK\x03\x04" || w == b"PK\x05\x06" || w == b"PK\x07\x08")
        || sample.starts_with(b"\x1f\x8b")
}

fn has_raw_media_signature(sample: &[u8]) -> bool {
    sample.starts_with(b"BM")
        || (sample.starts_with(b"RIFF") && sample.get(8..12) == Some(&b"WAVE"[..]))
}

fn classify_dds(sample: &[u8]) -> Option<FileClass> {
    if !sample.starts_with(b"DDS ") {
        return None;
    }
    let fourcc = sample.get(84..88)?;
    if fourcc == b"DXT1"
        || fourcc == b"DXT3"
        || fourcc == b"DXT5"
        || fourcc == b"ATI1"
        || fourcc == b"ATI2"
        || fourcc == b"BC4U"
        || fourcc == b"BC5U"
        || fourcc.starts_with(b"BC")
    {
        return Some(FileClass::Incompressible);
    }
    if fourcc == b"DX10" {
        let dxgi = u32::from_le_bytes(sample.get(128..132)?.try_into().ok()?);
        return Some(if (70..=84).contains(&dxgi) || (94..=99).contains(&dxgi) {
            FileClass::Incompressible
        } else {
            FileClass::RawMedia
        });
    }
    Some(FileClass::RawMedia)
}

fn has_precompressed_media_signature(sample: &[u8]) -> bool {
    sample.starts_with(b"\xff\xd8\xff") // JPEG
        || sample.starts_with(b"7z\xbc\xaf\x27\x1c")
        || sample.starts_with(b"Rar!\x1a\x07")
        || sample.starts_with(b"\x28\xb5\x2f\xfd") // Zstandard
        || sample.starts_with(b"\xfd7zXZ\0") // XZ
        || sample.starts_with(b"OggS")
        || sample.starts_with(b"\x1a\x45\xdf\xa3") // WebM/Matroska
        || sample.get(4..8) == Some(&b"ftyp"[..]) // MP4/MOV
        || (sample.starts_with(b"RIFF") && sample.get(8..12) == Some(&b"WEBP"[..]))
        || sample.starts_with(b"ID3") // MP3
}

fn has_code_signature(sample: &[u8]) -> bool {
    sample.starts_with(b"MZ")
        || sample.starts_with(b"\x7fELF")
        || sample.starts_with(b"!<arch>\n")
        || sample.starts_with(b"\xfe\xed\xfa\xce")
        || sample.starts_with(b"\xce\xfa\xed\xfe")
        || sample.starts_with(b"\xfe\xed\xfa\xcf")
        || sample.starts_with(b"\xcf\xfa\xed\xfe")
        || sample.starts_with(b"\xca\xfe\xba\xbe")
}

fn is_game_package_extension(extension: &str) -> bool {
    matches!(extension, "pak" | "ucas" | "bundle" | "vpk" | "bsa")
}

fn is_text_extension(extension: &str) -> bool {
    matches!(
        extension,
        "log"
            | "txt"
            | "json"
            | "xml"
            | "yaml"
            | "yml"
            | "csv"
            | "ini"
            | "lua"
            | "py"
            | "rs"
            | "utoc"
            | "toml"
            | "md"
            | "js"
            | "ts"
            | "c"
            | "h"
            | "cpp"
            | "hpp"
            | "css"
            | "html"
            | "sql"
            | "sh"
            | "conf"
            | "cfg"
    )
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
    if files.len() > MAX_VERIFY_FILES {
        return Err("HYSD: каталог содержит больше файлов, чем поддерживает формат verify".into());
    }
    let fec_params = match fec_m {
        Some(mfec) if mfec == 0 || mfec > 128 => {
            return Err("fec: m должен быть в 1..=128".into());
        }
        Some(mfec) => Some((mfec, (crate::fec::MAX_SHARDS - mfec).min(FEC_K_TARGET))),
        None => None,
    };
    let t0 = std::time::Instant::now();
    let mut of = File::create(out).map_err(|e| e.to_string())?;
    let mut wbuf = std::io::BufWriter::with_capacity(1 << 20, &mut of);
    wbuf.write_all(&STAND_MAGIC).map_err(|e| e.to_string())?;
    wbuf.write_all(&STAND_VERSION.to_le_bytes())
        .map_err(|e| e.to_string())?;
    wbuf.write_all(&(files.len() as u64).to_le_bytes())
        .map_err(|e| e.to_string())?;
    let block_count_pos = wbuf.seek(SeekFrom::Current(4)).map_err(|e| e.to_string())? - 4;

    let n_workers = std::thread::available_parallelism()
        .map(|n| n.get().min(16))
        .unwrap_or(2);
    let (job_tx, job_rx) =
        std::sync::mpsc::sync_channel::<(u32, Vec<u8>, BlockHint)>(n_workers * 2);
    let job_rx = Arc::new(std::sync::Mutex::new(job_rx));
    let (res_tx, res_rx) =
        std::sync::mpsc::sync_channel::<Result<(u32, Vec<u8>), String>>(n_workers * 2);
    let stand_files: Arc<Mutex<Vec<StandFile>>> = Arc::new(Mutex::new(Vec::new()));
    let raw_bytes = Arc::new(AtomicU64::new(0));

    let mut next = 0u32;
    let mut stats: (u64, u64, u64, u64) = (0, 0, 0, 0);

    // Раунд 58 (31): preflate-скан (полная распаковка DEFLATE + pf_worthwhile)
    // вынесен из читателя в параллельный пул — иначе на каталогах с большим
    // числом .png/.docx/.jar/.apk пул сжатия простаивал в ожидании читателя.
    // Кандидаты обрабатываются по порядку; результаты идут в канал
    // (ёмкость 4 — bounded lookahead), читатель дожидается своего индекса.
    let pf_size =
        |sf: &ScannedFile| -> u64 { std::fs::metadata(&sf.path).map(|m| m.len()).unwrap_or(0) };
    let pf_cands: Vec<usize> = files
        .iter()
        .enumerate()
        .filter(|(_, sf)| {
            let sz = pf_size(sf);
            pf_candidate(&sf.extension) && (PF_MIN..=PF_MAX).contains(&sz)
        })
        .map(|(i, _)| i)
        .collect();
    let has_pf_cands = !pf_cands.is_empty();

    std::thread::scope(|s| -> Result<(), String> {
        // пул сжатия
        for _ in 0..n_workers {
            let job_rx = job_rx.clone();
            let res_tx = res_tx.clone();
            s.spawn(move || loop {
                let Ok((idx, data, hint)) = job_rx.lock_recover().recv() else {
                    break;
                };
                match if hybr {
                    compress_block_hybr_with_hint(&data, level, hint)
                } else {
                    compress_block_with_hint(&data, level, hint)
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
            });
        }
        drop(job_rx);
        drop(res_tx);

        // пул preflate-сканеров (по кандидату): (индекс файла, результат)
        let (scan_tx, scan_rx) =
            std::sync::mpsc::sync_channel::<(usize, Option<(Vec<u8>, [u8; 32], BlockHint)>)>(4);
        let scan_next = Arc::new(AtomicUsize::new(0));
        if has_pf_cands {
            let n_scan = n_workers.min(4);
            let pf_cands = Arc::new(pf_cands);
            for _ in 0..n_scan {
                let scan_next = scan_next.clone();
                let scan_tx = scan_tx.clone();
                let files_scan = files.clone();
                let pf_cands = pf_cands.clone();
                s.spawn(move || loop {
                    let si = scan_next.fetch_add(1, Ordering::Relaxed);
                    if si >= pf_cands.len() {
                        break;
                    }
                    let fi = pf_cands[si];
                    let scanned = &files_scan[fi];
                    let mut result = None;
                    if let Ok(mut f) = File::open(&scanned.path) {
                        let fsize = f.metadata().map(|m| m.len()).unwrap_or(0);
                        let mut bytes = Vec::with_capacity(fsize as usize);
                        if f.read_to_end(&mut bytes).is_ok() {
                            let sp = if scanned.extension == "png" {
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
                                    // Раунд 58 (31): переклассификация по
                                    // содержимому sp.raw — иначе preflate-файлы
                                    // унаследуют BlockHint::Deflate и распазнанные
                                    // PNG-сканы (нужен Delta) и XML/байткод из ZIP
                                    // клеились в один solid-блок с deflate-режимом.
                                    let take = sp.raw.len().min(1 << 14);
                                    let mut sample = Vec::with_capacity(take * 2);
                                    sample.extend_from_slice(&sp.raw[..take]);
                                    if sp.raw.len() > take {
                                        let mid = sp.raw.len() / 2;
                                        let end = (mid + take).min(sp.raw.len());
                                        sample.extend_from_slice(&sp.raw[mid..end]);
                                    }
                                    let hint = classify_file_sample(&scanned.extension, &sample)
                                        .block_hint();
                                    let hash = *Hasher::new().update(&bytes).finalize().as_bytes();
                                    result = Some((b, hash, hint));
                                }
                            }
                        }
                    }
                    if scan_tx.send((fi, result)).is_err() {
                        break;
                    }
                });
            }
        }
        drop(scan_tx);

        // читатель: файлы → FastCDC → индекс дедупа → блоки в job_tx
        let files_c = files.clone();
        let files_out = stand_files.clone();
        let raw_c = raw_bytes.clone();
        let progress_c = progress.clone();
        let reader = s.spawn(move || {
            let send = |cur: &mut Vec<u8>, idx: u32, hint: BlockHint| -> Result<(), String> {
                if usize::try_from(idx).map_or(true, |index| index >= MAX_VERIFY_BLOCKS) {
                    return Err("HYSD: число блоков превышает лимит verify".into());
                }
                // Передаём владение заполненным solid-блоком без копирования,
                // но сразу возвращаем читателю буфер полной ёмкости: после
                // первого flush не наращиваем его заново геометрическими
                // realloc при чтении следующего гигантского файла.
                let block = std::mem::replace(cur, Vec::with_capacity(BLOCK_TARGET + (1 << 20)));
                job_tx
                    .send((idx, block, hint))
                    .map_err(|_| "Читатель остановлен".to_string())
            };
            let mut chunker = Chunker::new();
            // индекс дедупа: BLAKE3 чанка → (блок, offset); чанк пишется в
            // solid-блок один раз, дубликаты ссылаются на тот же диапазон
            let mut index: HashMap<[u8; 32], (u32, u64)> = HashMap::new();
            let mut stats = (0u64, 0u64, 0u64); // chunks, dup_chunks, dup_bytes
            let mut cur: Vec<u8> = Vec::with_capacity(BLOCK_TARGET + (1 << 20));
            let mut block_idx = 0u32;
            let cand_flag: Vec<bool> = files_c
                .iter()
                .map(|sf| {
                    let sz = std::fs::metadata(&sf.path).map(|m| m.len()).unwrap_or(0);
                    pf_candidate(&sf.extension) && (PF_MIN..=PF_MAX).contains(&sz)
                })
                .collect();
            // результаты сканеров, пришедшие раньше очереди (буфер ≤ канала)
            let mut pf_pending: HashMap<usize, Option<(Vec<u8>, [u8; 32], BlockHint)>> =
                HashMap::new();
            let mut scan_done = !has_pf_cands;
            // дождаться результата preflate-скана файла fi (в порядке файлов)
            let mut await_scan =
                |pf_pending: &mut HashMap<usize, Option<(Vec<u8>, [u8; 32], BlockHint)>>,
                 fi: usize|
                 -> Result<Option<(Vec<u8>, [u8; 32], BlockHint)>, String> {
                    loop {
                        if let Some(r) = pf_pending.remove(&fi) {
                            return Ok(r);
                        }
                        if scan_done {
                            return Err("HYSD: preflate-сканер не отдал результат".into());
                        }
                        match scan_rx.recv() {
                            Ok((i, r)) => {
                                pf_pending.insert(i, r);
                            }
                            Err(_) => scan_done = true,
                        }
                    }
                };
            let mut current_block_hint = BlockHint::Generic;
            let mut range_total = 0usize;
            // обработка чанка: дедуп + добавление в solid-блок; хеш файла —
            // цепочка BLAKE3-хешей чанков (порядок файла; расположение блоков
            // может быть произвольным из-за дедупа)
            let mut pf_files = 0u64;
            let mut process = |ch: &[u8],
                               ranges: &mut Vec<(u32, u64, u64)>,
                               fhash: &mut Hasher,
                               file_hint: BlockHint,
                               current_hint: &mut BlockHint|
             -> Result<(), String> {
                stats.0 += 1;
                let ch_hash = *Hasher::new().update(ch).finalize().as_bytes();
                fhash.update(&ch_hash);
                if range_total >= MAX_VERIFY_RANGES {
                    return Err("HYSD: число диапазонов превышает лимит verify".into());
                }
                let entry = if let Some(&(b, o)) = index.get(&ch_hash) {
                    stats.1 += 1;
                    stats.2 += ch.len() as u64;
                    (b, o)
                } else {
                    if !cur.is_empty() && *current_hint != file_hint {
                        send(&mut cur, block_idx, *current_hint)?;
                        block_idx += 1;
                    }
                    if BLOCK_TARGET - cur.len() < ch.len() {
                        send(&mut cur, block_idx, *current_hint)?;
                        block_idx += 1;
                    }
                    if cur.is_empty() {
                        *current_hint = file_hint;
                    }
                    let e = (block_idx, cur.len() as u64);
                    cur.extend_from_slice(ch);
                    index.insert(ch_hash, e);
                    e
                };
                ranges
                    .try_reserve(1)
                    .map_err(|_| "HYSD: не удалось расширить список диапазонов")?;
                ranges.push((entry.0, entry.1, ch.len() as u64));
                range_total = range_total
                    .checked_add(1)
                    .ok_or("HYSD: число диапазонов переполнено")?;
                Ok(())
            };
            let mut buf = vec![0u8; 4 << 20];
            for (fi, scanned) in files_c.iter().enumerate() {
                let p = &scanned.path;
                let file_hint = scanned.class.block_hint();
                let mut f = File::open(p).map_err(|e| format!("{}: {e}", p.display()))?;
                let size = f.metadata().map_err(|e| e.to_string())?.len();
                raw_c.fetch_add(size, Ordering::Relaxed);
                // preflate: результат параллельного сканера (см. пул выше);
                // неуспех → обычный режим с того же файла (курсор не тронут)
                let mut pf: Option<(Vec<u8>, [u8; 32])> = None; // (stored, hash оригинала)
                let mut pf_hint = file_hint;
                if cand_flag[fi] {
                    if let Some((stored, hash, hint)) = await_scan(&mut pf_pending, fi)? {
                        pf = Some((stored, hash));
                        pf_hint = hint;
                    }
                }
                let mut hasher = Hasher::new();
                let mut ranges: Vec<(u32, u64, u64)> = Vec::new();
                if let Some((stored, hash)) = pf {
                    pf_files += 1;
                    for (o, l) in cut(&stored) {
                        process(
                            &stored[o..o + l],
                            &mut ranges,
                            &mut hasher,
                            pf_hint,
                            &mut current_block_hint,
                        )?;
                    }
                    files_out.lock_recover().push(StandFile {
                        name: scanned.relative_name.clone(),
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
                    let got = f
                        .read(&mut buf[chunker.in_chunk..chunker.in_chunk + want])
                        .map_err(|e| e.to_string())?;
                    if got == 0 {
                        return Err(format!("{}: неожиданный конец файла", p.display()));
                    }
                    // переносимые байты уже в хеше файла — только новые
                    // хеш файла — цепочка хешей чанков (считается в process)
                    let filled = chunker.in_chunk + got;
                    let bounds = chunker.scan(&buf, filled);
                    for (a, b) in &bounds {
                        process(
                            &buf[*a..*b],
                            &mut ranges,
                            &mut hasher,
                            file_hint,
                            &mut current_block_hint,
                        )?;
                    }
                    chunker.rotate(&mut buf, filled);
                    done += got as u64;
                }
                if let Some(tail) = chunker.finish() {
                    process(
                        &buf[..tail],
                        &mut ranges,
                        &mut hasher,
                        file_hint,
                        &mut current_block_hint,
                    )?;
                }
                let hash: [u8; 32] = *hasher.finalize().as_bytes();
                files_out.lock_recover().push(StandFile {
                    name: scanned.relative_name.clone(),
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
                send(&mut cur, block_idx, current_block_hint)?;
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
    let stand_files = stand_files.into_inner().unwrap_or_else(|e| e.into_inner());
    if next as usize > MAX_VERIFY_BLOCKS || stand_files.len() > MAX_VERIFY_FILES {
        return Err("HYSD: итоговый архив превышает лимиты verify".into());
    }
    let mut metadata_bytes = 0usize;
    let mut name_bytes_total = 0usize;
    let mut range_total = 0usize;
    for file in &stand_files {
        let name_len = file.name.len();
        if name_len > u16::MAX as usize {
            return Err("HYSD: имя файла слишком длинное для формата".into());
        }
        name_bytes_total = name_bytes_total
            .checked_add(name_len)
            .filter(|&bytes| bytes <= MAX_VERIFY_NAME_BYTES)
            .ok_or("HYSD: суммарная длина имён превышает лимит".to_string())?;
        if file.ranges.len() > u32::MAX as usize {
            return Err("HYSD: слишком много диапазонов в файле".into());
        }
        range_total = range_total
            .checked_add(file.ranges.len())
            .filter(|&count| count <= MAX_VERIFY_RANGES)
            .ok_or("HYSD: число диапазонов превышает лимит verify".to_string())?;
        let record_bytes = 2usize
            .checked_add(name_len)
            .and_then(|bytes| bytes.checked_add(8 + 32 + 1 + 4))
            .and_then(|bytes| bytes.checked_add(file.ranges.len().checked_mul(20)?))
            .ok_or("HYSD: размер метаданных переполнен")?;
        metadata_bytes = metadata_bytes
            .checked_add(record_bytes)
            .filter(|&bytes| bytes <= MAX_VERIFY_METADATA_BYTES)
            .ok_or("HYSD: метаданные превышают лимит verify".to_string())?;
        let ranges_len = file
            .ranges
            .iter()
            .try_fold(0u64, |sum, &(block, offset, len)| {
                if block >= next || len == 0 {
                    return Err("HYSD: внутренняя ссылка на блок некорректна".to_string());
                }
                offset
                    .checked_add(len)
                    .filter(|&end| end <= MAX_VERIFY_RAW_BLOCK_BYTES as u64)
                    .ok_or_else(|| "HYSD: диапазон блока выходит за лимит".to_string())?;
                sum.checked_add(len)
                    .ok_or_else(|| "HYSD: сумма диапазонов переполнена".to_string())
            })?;
        if file.mode == MODE_PLAIN && ranges_len != file.size {
            return Err("HYSD: внутренний размер файла не совпадает с диапазонами".into());
        }
        if file.mode == MODE_PREFLATE
            && (file.size > PF_MAX || ranges_len > MAX_VERIFY_PREFLATE_FILE_BYTES as u64)
        {
            return Err("HYSD: preflate-файл превышает лимит verify".into());
        }
        if file.mode != MODE_PLAIN && file.mode != MODE_PREFLATE {
            return Err("HYSD: неизвестный режим файла".into());
        }
    }
    let total = next;
    for f in &stand_files {
        let name = f.name.as_bytes();
        wbuf.write_all(&(name.len() as u16).to_le_bytes())
            .map_err(|e| e.to_string())?;
        wbuf.write_all(name).map_err(|e| e.to_string())?;
        wbuf.write_all(&f.size.to_le_bytes())
            .map_err(|e| e.to_string())?;
        wbuf.write_all(&f.hash).map_err(|e| e.to_string())?;
        wbuf.write_all(&[f.mode]).map_err(|e| e.to_string())?;
        wbuf.write_all(&(f.ranges.len() as u32).to_le_bytes())
            .map_err(|e| e.to_string())?;
        for (b, o, l) in &f.ranges {
            wbuf.write_all(&b.to_le_bytes())
                .map_err(|e| e.to_string())?;
            wbuf.write_all(&o.to_le_bytes())
                .map_err(|e| e.to_string())?;
            wbuf.write_all(&l.to_le_bytes())
                .map_err(|e| e.to_string())?;
        }
    }
    wbuf.flush().map_err(|e| e.to_string())?;
    drop(wbuf);
    let packed_total = of.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
    // block_count в заголовок
    of.seek(SeekFrom::Start(block_count_pos))
        .map_err(|e| e.to_string())?;
    of.write_all(&total.to_le_bytes())
        .map_err(|e| e.to_string())?;

    // FEC-постпроход: поток блоков (u32 comp_len + payload) с позиции 20
    // читается последовательно, чётность аккумулируется по шардам
    let mut fec_parity = 0u64;
    if let Some((mfec, k_target)) = fec_params {
        // пересканируем заголовки блоков → длины потока
        let mut rf = File::open(out).map_err(|e| e.to_string())?;
        rf.seek(SeekFrom::Start(20)).map_err(|e| e.to_string())?;
        let mut stream_len = 0u64;
        for _ in 0..total {
            let mut b4 = [0u8; 4];
            rf.read_exact(&mut b4).map_err(|e| e.to_string())?;
            let clen = u32::from_le_bytes(b4) as u64;
            stream_len += 4 + clen;
            rf.seek(SeekFrom::Current(clen as i64))
                .map_err(|e| e.to_string())?;
        }
        let shard_len = (stream_len.div_ceil(k_target as u64) as usize).max(64 * 1024);
        let k = stream_len.div_ceil(shard_len as u64) as usize;
        let mut pb =
            crate::fec::ParityBuilder::new(k, mfec, shard_len).map_err(|e| format!("fec: {e}"))?;
        rf.seek(SeekFrom::Start(20)).map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; shard_len];
        for i in 0..k {
            let take = shard_len.min((stream_len - (i as u64 * shard_len as u64)) as usize);
            rf.read_exact(&mut buf[..take]).map_err(|e| e.to_string())?;
            pb.push_shard(&buf[..take])
                .map_err(|e| format!("fec: {e}"))?;
        }
        let parity = pb.finish();
        of.seek(SeekFrom::End(0)).map_err(|e| e.to_string())?;
        let mut wb = std::io::BufWriter::with_capacity(1 << 20, &mut of);
        wb.write_all(&FEC_MAGIC).map_err(|e| e.to_string())?;
        wb.write_all(&[k as u8, mfec as u8])
            .map_err(|e| e.to_string())?;
        wb.write_all(&(shard_len as u32).to_le_bytes())
            .map_err(|e| e.to_string())?;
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

#[derive(Debug)]
struct FecSection {
    k: usize,
    m: usize,
    shard_len: usize,
    parity: Vec<Vec<u8>>,
}

/// Прочитать и проверить хвостовую FEC1-секцию. В обычном здоровом файле
/// parity проверяется по длине и пропускается без выделения её в памяти.
fn read_fec_section(
    f: &mut File,
    packed_bytes: u64,
    load_parity: bool,
) -> Result<Option<FecSection>, String> {
    let pos = f.stream_position().map_err(|e| e.to_string())?;
    let remaining = packed_bytes
        .checked_sub(pos)
        .ok_or("HYSD: позиция FEC вне файла")?;
    if remaining == 0 {
        return Ok(None);
    }
    if remaining < 4 {
        return Err("HYSD: обрыв сигнатуры FEC".into());
    }
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).map_err(|e| e.to_string())?;
    if magic != FEC_MAGIC {
        return Err("HYSD: неизвестные данные после метаданных".into());
    }
    let mut hdr = [0u8; 6];
    f.read_exact(&mut hdr).map_err(|e| e.to_string())?;
    let k = hdr[0] as usize;
    let m = hdr[1] as usize;
    let mut shard_len_bytes = [0u8; 4];
    shard_len_bytes.copy_from_slice(&hdr[2..6]);
    let shard_len = usize::try_from(u32::from_le_bytes(shard_len_bytes))
        .map_err(|_| "HYSD: длина FEC-шарда вне адресного пространства")?;
    let total_shards = k
        .checked_add(m)
        .filter(|&total| total <= crate::fec::MAX_SHARDS)
        .ok_or("HYSD: некорректное число FEC-шардов")?;
    if k == 0 || k > FEC_K_TARGET || m == 0 || m > 128 || shard_len == 0 {
        return Err("HYSD: некорректная FEC-секция".into());
    }
    let parity_bytes = m
        .checked_mul(shard_len)
        .ok_or("HYSD: размер чётности FEC переполнен")?;
    let working_bytes = total_shards
        .checked_mul(shard_len)
        .ok_or("HYSD: рабочий набор FEC переполнен")?;
    if load_parity && working_bytes > MAX_VERIFY_FEC_BYTES {
        return Err("HYSD: восстановление FEC превышает лимит памяти".into());
    }
    let parity_bytes_u64 = u64::try_from(parity_bytes)
        .map_err(|_| "HYSD: размер чётности FEC вне адресного пространства")?;
    let data_start = pos
        .checked_add(10)
        .ok_or("HYSD: позиция секции FEC переполнена")?;
    let end = data_start
        .checked_add(parity_bytes_u64)
        .filter(|&end| end == packed_bytes)
        .ok_or("HYSD: длина FEC-секции не совпадает с файлом")?;

    let mut parity = Vec::new();
    if load_parity {
        parity
            .try_reserve_exact(m)
            .map_err(|_| "HYSD: не удалось выделить таблицу FEC")?;
        for _ in 0..m {
            let mut shard = Vec::new();
            shard
                .try_reserve_exact(shard_len)
                .map_err(|_| "HYSD: не удалось выделить FEC-шард")?;
            shard.resize(shard_len, 0);
            f.read_exact(&mut shard).map_err(|e| e.to_string())?;
            parity.push(shard);
        }
    } else {
        f.seek(SeekFrom::Start(end)).map_err(|e| e.to_string())?;
    }
    Ok(Some(FecSection {
        k,
        m,
        shard_len,
        parity,
    }))
}

/// Считать payload блока по ранее проверенному смещению. Повторная проверка
/// длины заголовка защищает от изменения файла между проходами verify.
fn read_block_payload(
    f: &mut File,
    payload_start: u64,
    expected_len: u32,
) -> Result<Vec<u8>, String> {
    let header_start = payload_start
        .checked_sub(4)
        .ok_or("HYSD: некорректное смещение заголовка блока")?;
    f.seek(SeekFrom::Start(header_start))
        .map_err(|e| e.to_string())?;
    let mut header = [0u8; 4];
    f.read_exact(&mut header).map_err(|e| e.to_string())?;
    if u32::from_le_bytes(header) != expected_len {
        return Err("HYSD: заголовок блока изменился во время проверки".into());
    }
    let payload_len = usize::try_from(expected_len)
        .map_err(|_| "HYSD: длина блока вне адресного пространства")?;
    let mut payload = Vec::new();
    payload
        .try_reserve_exact(payload_len)
        .map_err(|_| "HYSD: не удалось выделить payload блока")?;
    payload.resize(payload_len, 0);
    f.read_exact(&mut payload).map_err(|e| e.to_string())?;
    Ok(payload)
}

fn record_failed_file(failed: &mut Vec<String>, name: &str) -> Result<(), String> {
    failed
        .try_reserve(1)
        .map_err(|_| "HYSD: не удалось расширить список повреждённых файлов")?;
    let mut copy = String::new();
    copy.try_reserve_exact(name.len())
        .map_err(|_| "HYSD: не удалось скопировать имя повреждённого файла")?;
    copy.push_str(name);
    failed.push(copy);
    Ok(())
}

/// Проверить стенд-файл: распаковать блоки, восстановить каждый файл
/// по диапазонам, сверить BLAKE3. Все счётчики и рабочие буферы ограничены
/// до выделения памяти; malformed HYSD возвращает ошибку/отчёт, не паникуя.
pub fn verify_file(
    path: &Path,
    progress: Arc<dyn Fn(u64) + Send + Sync>,
) -> Result<VerifyReport, String> {
    let t0 = std::time::Instant::now();
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let packed_bytes = f.metadata().map_err(|e| e.to_string())?.len();
    if packed_bytes < 20 {
        return Err("HYSD: обрыв заголовка".into());
    }
    let mut hdr = [0u8; 16];
    f.read_exact(&mut hdr).map_err(|e| e.to_string())?;
    if hdr[..4] != STAND_MAGIC {
        return Err("HYSD: неверная сигнатура".into());
    }
    let mut version_bytes = [0u8; 4];
    version_bytes.copy_from_slice(&hdr[4..8]);
    if u32::from_le_bytes(version_bytes) != STAND_VERSION {
        return Err("HYSD: версия не поддерживается".into());
    }
    let mut file_count_bytes = [0u8; 8];
    file_count_bytes.copy_from_slice(&hdr[8..16]);
    let file_count_u64 = u64::from_le_bytes(file_count_bytes);
    if file_count_u64 == 0 || file_count_u64 > MAX_VERIFY_FILES as u64 {
        return Err("HYSD: некорректное число файлов".into());
    }
    let file_count = usize::try_from(file_count_u64)
        .map_err(|_| "HYSD: число файлов вне адресного пространства")?;
    let mut block_count_bytes = [0u8; 4];
    f.read_exact(&mut block_count_bytes)
        .map_err(|e| e.to_string())?;
    let block_count = u32::from_le_bytes(block_count_bytes);
    if block_count as u64 > MAX_VERIFY_BLOCKS as u64
        || block_count as u64 > packed_bytes.saturating_sub(20) / 4
    {
        return Err("HYSD: некорректное число блоков".into());
    }
    let block_count_usize = usize::try_from(block_count)
        .map_err(|_| "HYSD: число блоков вне адресного пространства")?;

    // Блоки идут сразу за заголовком, метаданные — после них. На первом
    // проходе сохраняем только длины и смещения, не читаем payload в память.
    let mut block_lens = Vec::new();
    let mut block_payload_offsets = Vec::new();
    let mut block_stream_offsets = Vec::new();
    block_lens
        .try_reserve_exact(block_count_usize)
        .map_err(|_| "HYSD: не удалось выделить таблицу блоков")?;
    block_payload_offsets
        .try_reserve_exact(block_count_usize)
        .map_err(|_| "HYSD: не удалось выделить индекс блоков")?;
    block_stream_offsets
        .try_reserve_exact(block_count_usize)
        .map_err(|_| "HYSD: не удалось выделить смещения FEC")?;
    let mut block_stream_len = 0u64;
    for _ in 0..block_count_usize {
        let mut block_header = [0u8; 4];
        f.read_exact(&mut block_header).map_err(|e| e.to_string())?;
        let compressed_len = u32::from_le_bytes(block_header);
        let compressed_len_usize = usize::try_from(compressed_len)
            .map_err(|_| "HYSD: длина блока вне адресного пространства")?;
        if compressed_len_usize > MAX_VERIFY_BLOCK_BYTES {
            return Err("HYSD: сжатый блок превышает лимит".into());
        }
        let payload_start = f.stream_position().map_err(|e| e.to_string())?;
        let payload_end = payload_start
            .checked_add(u64::from(compressed_len))
            .filter(|&end| end <= packed_bytes)
            .ok_or("HYSD: обрыв payload блока")?;
        block_lens.push(compressed_len);
        block_payload_offsets.push(payload_start);
        block_stream_offsets.push(block_stream_len);
        block_stream_len = block_stream_len
            .checked_add(4)
            .and_then(|len| len.checked_add(u64::from(compressed_len)))
            .ok_or("HYSD: длина блочного потока переполнена")?;
        f.seek(SeekFrom::Start(payload_end))
            .map_err(|e| e.to_string())?;
    }
    let metadata_start = f.stream_position().map_err(|e| e.to_string())?;

    let minimum_metadata = file_count_u64
        .checked_mul(MIN_FILE_RECORD_BYTES)
        .ok_or("HYSD: минимальный размер метаданных переполнен")?;
    if minimum_metadata > packed_bytes.saturating_sub(metadata_start) {
        return Err("HYSD: метаданные короче заявленного числа файлов".into());
    }

    let mut files: Vec<StandFile> = Vec::new();
    let mut chunk_hashes: Vec<Vec<Option<[u8; 32]>>> = Vec::new();
    files
        .try_reserve_exact(file_count)
        .map_err(|_| "HYSD: не удалось выделить таблицу файлов")?;
    chunk_hashes
        .try_reserve_exact(file_count)
        .map_err(|_| "HYSD: не удалось выделить хеш-индекс файлов")?;
    let mut raw_bytes = 0u64;
    let mut range_total = 0usize;
    let mut name_bytes_total = 0usize;
    let mut metadata_bytes = 0usize;
    for file_index in 0..file_count {
        let future_files = file_count - file_index - 1;
        let min_future = u64::try_from(future_files)
            .ok()
            .and_then(|count| count.checked_mul(MIN_FILE_RECORD_BYTES))
            .ok_or("HYSD: минимальный размер метаданных переполнен")?;

        let mut name_len_bytes = [0u8; 2];
        f.read_exact(&mut name_len_bytes)
            .map_err(|e| e.to_string())?;
        let name_len = u16::from_le_bytes(name_len_bytes) as usize;
        let fixed_record_bytes = 2usize
            .checked_add(name_len)
            .and_then(|bytes| bytes.checked_add(8 + 32 + 1 + 4))
            .ok_or("HYSD: размер записи файла переполнен")?;
        metadata_bytes = metadata_bytes
            .checked_add(fixed_record_bytes)
            .filter(|&bytes| bytes <= MAX_VERIFY_METADATA_BYTES)
            .ok_or("HYSD: метаданные превышают лимит".to_string())?;
        name_bytes_total = name_bytes_total
            .checked_add(name_len)
            .filter(|&bytes| bytes <= MAX_VERIFY_NAME_BYTES)
            .ok_or("HYSD: имена файлов превышают лимит".to_string())?;

        let after_name_len = f.stream_position().map_err(|e| e.to_string())?;
        let required_current = u64::try_from(name_len)
            .ok()
            .and_then(|len| len.checked_add(8 + 32 + 1 + 4))
            .ok_or("HYSD: размер записи файла переполнен")?;
        if required_current
            .checked_add(min_future)
            .is_none_or(|required| required > packed_bytes.saturating_sub(after_name_len))
        {
            return Err("HYSD: обрыв метаданных файла".into());
        }
        let mut name = Vec::new();
        name.try_reserve_exact(name_len)
            .map_err(|_| "HYSD: не удалось выделить имя файла")?;
        name.resize(name_len, 0);
        f.read_exact(&mut name).map_err(|e| e.to_string())?;

        let mut rest = [0u8; 8 + 32 + 1 + 4];
        f.read_exact(&mut rest).map_err(|e| e.to_string())?;
        let mut size_bytes = [0u8; 8];
        size_bytes.copy_from_slice(&rest[..8]);
        let size = u64::from_le_bytes(size_bytes);
        let mut hash = [0u8; 32];
        hash.copy_from_slice(&rest[8..40]);
        let mode = rest[40];
        if mode != MODE_PLAIN && mode != MODE_PREFLATE {
            return Err(format!("HYSD: неизвестный режим файла {mode}"));
        }
        if mode == MODE_PREFLATE && size > PF_MAX {
            return Err("HYSD: preflate-файл превышает лимит исходного размера".into());
        }
        let mut range_count_bytes = [0u8; 4];
        range_count_bytes.copy_from_slice(&rest[41..45]);
        let range_count = usize::try_from(u32::from_le_bytes(range_count_bytes))
            .map_err(|_| "HYSD: число диапазонов вне адресного пространства")?;
        let range_bytes = range_count
            .checked_mul(20)
            .ok_or("HYSD: размер таблицы диапазонов переполнен")?;
        let range_bytes_u64 = u64::try_from(range_bytes)
            .map_err(|_| "HYSD: размер таблицы диапазонов вне адресного пространства")?;
        let after_fixed = f.stream_position().map_err(|e| e.to_string())?;
        let available = packed_bytes
            .saturating_sub(after_fixed)
            .saturating_sub(min_future);
        if range_count > MAX_VERIFY_RANGES.saturating_sub(range_total)
            || range_bytes_u64 > available
        {
            return Err("HYSD: некорректное число диапазонов".into());
        }
        metadata_bytes = metadata_bytes
            .checked_add(range_bytes)
            .filter(|&bytes| bytes <= MAX_VERIFY_METADATA_BYTES)
            .ok_or("HYSD: метаданные превышают лимит".to_string())?;
        range_total = range_total
            .checked_add(range_count)
            .ok_or("HYSD: число диапазонов переполнено")?;

        let mut ranges = Vec::new();
        ranges
            .try_reserve_exact(range_count)
            .map_err(|_| "HYSD: не удалось выделить таблицу диапазонов")?;
        let mut file_ranges_len = 0u64;
        for _ in 0..range_count {
            let mut range = [0u8; 20];
            f.read_exact(&mut range).map_err(|e| e.to_string())?;
            let mut block_bytes = [0u8; 4];
            block_bytes.copy_from_slice(&range[..4]);
            let block = u32::from_le_bytes(block_bytes);
            let mut offset_bytes = [0u8; 8];
            offset_bytes.copy_from_slice(&range[4..12]);
            let offset = u64::from_le_bytes(offset_bytes);
            let mut len_bytes = [0u8; 8];
            len_bytes.copy_from_slice(&range[12..20]);
            let len = u64::from_le_bytes(len_bytes);
            if block >= block_count || len == 0 {
                return Err("HYSD: диапазон ссылается на отсутствующий блок или пуст".into());
            }
            let range_end = offset
                .checked_add(len)
                .filter(|&end| end <= MAX_VERIFY_RAW_BLOCK_BYTES as u64)
                .ok_or("HYSD: диапазон переполнен или превышает лимит блока")?;
            let _ = range_end;
            file_ranges_len = file_ranges_len
                .checked_add(len)
                .ok_or("HYSD: суммарная длина диапазонов переполнена")?;
            ranges.push((block, offset, len));
        }
        if mode == MODE_PLAIN && file_ranges_len != size {
            return Err("HYSD: сумма диапазонов не совпадает с размером файла".into());
        }
        if mode == MODE_PREFLATE
            && (range_count == 0 || file_ranges_len > MAX_VERIFY_PREFLATE_FILE_BYTES as u64)
        {
            return Err("HYSD: preflate-диапазоны превышают лимит".into());
        }
        raw_bytes = raw_bytes
            .checked_add(size)
            .ok_or("HYSD: сумма размеров файлов переполнена")?;

        let name =
            String::from_utf8(name).map_err(|_| "HYSD: имя файла не является корректным UTF-8")?;
        let mut file_hashes = Vec::new();
        file_hashes
            .try_reserve_exact(range_count)
            .map_err(|_| "HYSD: не удалось выделить хеши диапазонов")?;
        file_hashes.resize(range_count, None);
        files.push(StandFile {
            name,
            size,
            hash,
            mode,
            ranges,
        });
        chunk_hashes.push(file_hashes);
    }
    let meta_end = f.stream_position().map_err(|e| e.to_string())?;
    if meta_end > packed_bytes {
        return Err("HYSD: метаданные выходят за файл".into());
    }

    let mut by_block: Vec<Vec<(usize, usize)>> = Vec::new();
    by_block
        .try_reserve_exact(block_count_usize)
        .map_err(|_| "HYSD: не удалось выделить индекс блоков".to_string())?;
    by_block.resize_with(block_count_usize, Vec::new);
    for (file_index, file) in files.iter().enumerate() {
        for (range_index, &(block, _, _)) in file.ranges.iter().enumerate() {
            let bucket = by_block
                .get_mut(block as usize)
                .ok_or("HYSD: диапазон ссылается на отсутствующий блок")?;
            bucket
                .try_reserve(1)
                .map_err(|_| "HYSD: не удалось выделить индекс диапазонов")?;
            bucket.push((file_index, range_index));
        }
    }

    // В каждой записи индекса хранятся только индексы файла/диапазона;
    // байты preflate не копируются в глобальную map — они перечитываются по
    // требованию для одного файла за раз с ограничением на его размер.
    let note_block =
        |block: u32, raw: &[u8], hashes: &mut Vec<Vec<Option<[u8; 32]>>>| -> Result<(), String> {
            let entries = by_block
                .get(block as usize)
                .ok_or("HYSD: индекс блока вне таблицы")?;
            for &(file_index, range_index) in entries {
                let (range_block, offset, len) = files
                    .get(file_index)
                    .and_then(|file| file.ranges.get(range_index))
                    .copied()
                    .ok_or("HYSD: индекс диапазона вне таблицы")?;
                if range_block != block {
                    return Err("HYSD: внутреннее смещение диапазона не совпало".into());
                }
                let start = usize::try_from(offset)
                    .map_err(|_| "HYSD: смещение диапазона вне адресного пространства")?;
                let range_len = usize::try_from(len)
                    .map_err(|_| "HYSD: длина диапазона вне адресного пространства")?;
                let end = start
                    .checked_add(range_len)
                    .filter(|&end| end <= raw.len())
                    .ok_or("HYSD: диапазон выходит за распакованный блок")?;
                let bytes = raw
                    .get(start..end)
                    .ok_or("HYSD: диапазон выходит за распакованный блок")?;
                let slot = hashes
                    .get_mut(file_index)
                    .and_then(|file_hashes| file_hashes.get_mut(range_index))
                    .ok_or("HYSD: слот хеша диапазона вне таблицы")?;
                *slot = Some(*Hasher::new().update(bytes).finalize().as_bytes());
            }
            Ok(())
        };

    let mut failed = Vec::new();
    failed
        .try_reserve_exact(file_count)
        .map_err(|_| "HYSD: не удалось выделить список повреждённых файлов")?;
    let mut repaired_payloads: Vec<Option<Vec<u8>>> = Vec::new();
    repaired_payloads
        .try_reserve_exact(block_count_usize)
        .map_err(|_| "HYSD: не удалось выделить индекс восстановления")?;
    repaired_payloads.resize_with(block_count_usize, || None);
    let mut damaged = Vec::new();
    damaged
        .try_reserve_exact(block_count_usize)
        .map_err(|_| "HYSD: не удалось выделить список повреждённых блоков")?;

    // Проход 1: распаковка блоков и проверка всех ссылок до среза raw.
    for block_index in 0..block_count_usize {
        let payload = read_block_payload(
            &mut f,
            block_payload_offsets[block_index],
            block_lens[block_index],
        )?;
        let block_id = u32::try_from(block_index).map_err(|_| "HYSD: индекс блока вне формата")?;
        match decompress_block_limited(&payload, MAX_VERIFY_RAW_BLOCK_BYTES) {
            Ok(raw) => note_block(block_id, &raw, &mut chunk_hashes)?,
            Err(_) => damaged.push(block_id),
        }
        if block_index % 8 == 0 {
            let done = u64::try_from(block_index + 1)
                .unwrap_or(u64::MAX)
                .saturating_mul(BLOCK_TARGET as u64);
            progress(done);
        }
    }

    // Всегда проверяем хвост: неизвестные/обрезанные данные после metadata
    // не должны молча приниматься как корректный HYSD.
    f.seek(SeekFrom::Start(meta_end))
        .map_err(|e| e.to_string())?;
    let fec_section = read_fec_section(&mut f, packed_bytes, !damaged.is_empty())?;
    let mut repaired = 0u64;
    if let Some(fec) = fec_section {
        let expected_k = if fec.shard_len == 0 {
            0
        } else {
            usize::try_from(block_stream_len.div_ceil(fec.shard_len as u64))
                .map_err(|_| "HYSD: число data-шардов FEC вне адресного пространства")?
        };
        if expected_k != fec.k {
            return Err("HYSD: FEC-секция не соответствует блочному потоку".into());
        }
        if !damaged.is_empty() {
            let mut erasure = Vec::new();
            erasure
                .try_reserve_exact(fec.k)
                .map_err(|_| "HYSD: не удалось выделить bitmap стираний FEC")?;
            erasure.resize(fec.k, false);
            let shard_len_u64 = u64::try_from(fec.shard_len)
                .map_err(|_| "HYSD: длина FEC-шарда вне адресного пространства")?;
            for &block_id in &damaged {
                let block_index = usize::try_from(block_id)
                    .map_err(|_| "HYSD: индекс повреждённого блока вне адресного пространства")?;
                let start = *block_stream_offsets
                    .get(block_index)
                    .ok_or("HYSD: смещение повреждённого блока вне таблицы")?;
                let record_end = start
                    .checked_add(4)
                    .and_then(|end| end.checked_add(u64::from(block_lens[block_index])))
                    .filter(|&end| end <= block_stream_len)
                    .ok_or("HYSD: граница повреждённого блока вне FEC-потока")?;
                let first = usize::try_from(start / shard_len_u64)
                    .map_err(|_| "HYSD: индекс FEC-шарда вне адресного пространства")?;
                let last = usize::try_from((record_end - 1) / shard_len_u64)
                    .map_err(|_| "HYSD: индекс FEC-шарда вне адресного пространства")?;
                if first >= fec.k || last >= fec.k {
                    return Err("HYSD: блок выходит за data-шарды FEC".into());
                }
                for shard in first..=last {
                    erasure[shard] = true;
                }
            }

            let total_shards = fec
                .k
                .checked_add(fec.m)
                .filter(|&total| total <= crate::fec::MAX_SHARDS)
                .ok_or("HYSD: число FEC-шардов переполнено")?;
            let mut input: Vec<Option<Vec<u8>>> = Vec::new();
            input
                .try_reserve_exact(total_shards)
                .map_err(|_| "HYSD: не удалось выделить вход FEC")?;
            for (shard_index, erased) in erasure.iter().copied().enumerate() {
                if erased {
                    input.push(None);
                    continue;
                }
                let start = u64::try_from(shard_index)
                    .ok()
                    .and_then(|index| index.checked_mul(shard_len_u64))
                    .ok_or("HYSD: смещение FEC-шарда переполнено")?;
                let take_u64 = block_stream_len
                    .checked_sub(start)
                    .ok_or("HYSD: смещение FEC-шарда за концом потока")?
                    .min(shard_len_u64);
                let take = usize::try_from(take_u64)
                    .map_err(|_| "HYSD: длина FEC-шарда вне адресного пространства")?;
                let file_start = 20u64
                    .checked_add(start)
                    .ok_or("HYSD: смещение FEC-шарда в файле переполнено")?;
                f.seek(SeekFrom::Start(file_start))
                    .map_err(|e| e.to_string())?;
                let mut shard = Vec::new();
                shard
                    .try_reserve_exact(fec.shard_len)
                    .map_err(|_| "HYSD: не удалось выделить data-шард FEC")?;
                shard.resize(fec.shard_len, 0);
                f.read_exact(&mut shard[..take])
                    .map_err(|e| e.to_string())?;
                input.push(Some(shard));
            }
            if fec.parity.len() != fec.m {
                return Err("HYSD: отсутствует чётность повреждённой FEC-секции".into());
            }
            for shard in fec.parity {
                input.push(Some(shard));
            }
            let shards = crate::fec::decode(fec.shard_len, &input, fec.k, fec.m)
                .map_err(|e| format!("HYSD: FEC: {e}"))?;

            for &block_id in &damaged {
                let block_index = usize::try_from(block_id)
                    .map_err(|_| "HYSD: индекс повреждённого блока вне адресного пространства")?;
                let payload_start = block_stream_offsets[block_index]
                    .checked_add(4)
                    .ok_or("HYSD: смещение payload FEC переполнено")?;
                let payload_end = payload_start
                    .checked_add(u64::from(block_lens[block_index]))
                    .filter(|&end| end <= block_stream_len)
                    .ok_or("HYSD: payload повреждённого блока вне FEC-потока")?;
                let payload_len = usize::try_from(payload_end - payload_start)
                    .map_err(|_| "HYSD: длина payload FEC вне адресного пространства")?;
                let mut payload = Vec::new();
                payload
                    .try_reserve_exact(payload_len)
                    .map_err(|_| "HYSD: не удалось выделить восстановленный payload")?;
                let mut pos = payload_start;
                while pos < payload_end {
                    let shard_index = usize::try_from(pos / shard_len_u64)
                        .map_err(|_| "HYSD: индекс FEC-шарда вне адресного пространства")?;
                    let in_shard = usize::try_from(pos % shard_len_u64)
                        .map_err(|_| "HYSD: смещение FEC-шарда вне адресного пространства")?;
                    let remaining = usize::try_from(payload_end - pos)
                        .map_err(|_| "HYSD: длина FEC payload вне адресного пространства")?;
                    let take = (fec.shard_len - in_shard).min(remaining);
                    let shard_end = in_shard
                        .checked_add(take)
                        .ok_or("HYSD: смещение внутри FEC-шарда переполнено")?;
                    let bytes = shards
                        .get(shard_index)
                        .and_then(|shard| shard.get(in_shard..shard_end))
                        .ok_or("HYSD: восстановленный FEC-шард короче ожидаемого")?;
                    payload.extend_from_slice(bytes);
                    pos = pos
                        .checked_add(take as u64)
                        .ok_or("HYSD: смещение FEC payload переполнено")?;
                }
                if let Ok(raw) = decompress_block_limited(&payload, MAX_VERIFY_RAW_BLOCK_BYTES) {
                    note_block(block_id, &raw, &mut chunk_hashes)?;
                    let has_preflate_range = by_block.get(block_index).is_some_and(|entries| {
                        entries.iter().any(|&(file_index, _)| {
                            files
                                .get(file_index)
                                .is_some_and(|file| file.mode == MODE_PREFLATE)
                        })
                    });
                    if has_preflate_range {
                        let slot = repaired_payloads
                            .get_mut(block_index)
                            .ok_or("HYSD: индекс восстановленного блока вне таблицы")?;
                        *slot = Some(payload);
                    }
                    repaired = repaired
                        .checked_add(1)
                        .ok_or("HYSD: число восстановленных блоков переполнено")?;
                }
            }
        }
    }

    let empty_hash: [u8; 32] = *Hasher::new().finalize().as_bytes();
    let mut files_ok = 0usize;
    for (file_index, file) in files.iter().enumerate() {
        if file.ranges.is_empty() {
            if file.hash == empty_hash && file.size == 0 {
                files_ok += 1;
            } else {
                record_failed_file(&mut failed, &file.name)?;
            }
            continue;
        }

        if file.mode == MODE_PREFLATE {
            let hashes = chunk_hashes
                .get(file_index)
                .ok_or("HYSD: нет хешей диапазонов preflate-файла")?;
            if hashes.iter().any(Option::is_none) {
                record_failed_file(&mut failed, &file.name)?;
                continue;
            }
            let stored_len_u64 = file.ranges.iter().try_fold(0u64, |sum, &(_, _, len)| {
                sum.checked_add(len)
                    .ok_or("HYSD: длина preflate-данных переполнена")
            })?;
            let stored_len = usize::try_from(stored_len_u64)
                .map_err(|_| "HYSD: длина preflate-данных вне адресного пространства")?;
            if stored_len == 0 || stored_len > MAX_VERIFY_PREFLATE_FILE_BYTES {
                return Err("HYSD: preflate-данные превышают лимит".into());
            }
            let mut stored = Vec::new();
            stored
                .try_reserve_exact(stored_len)
                .map_err(|_| "HYSD: не удалось выделить preflate-файл".to_string())?;
            stored.resize(stored_len, 0);

            // Сортировка индексов по блоку позволяет держать в памяти только
            // один распакованный блок при сборке одного preflate-файла.
            let mut ordered_ranges: Vec<(u32, usize, u64, u64)> = Vec::new();
            ordered_ranges
                .try_reserve_exact(file.ranges.len())
                .map_err(|_| "HYSD: не удалось выделить индекс preflate-диапазонов")?;
            let mut destination = 0usize;
            for &(block, offset, len) in &file.ranges {
                let len_usize = usize::try_from(len)
                    .map_err(|_| "HYSD: длина диапазона вне адресного пространства")?;
                let next_destination = destination
                    .checked_add(len_usize)
                    .filter(|&end| end <= stored_len)
                    .ok_or("HYSD: смещение preflate-диапазона переполнено")?;
                ordered_ranges.push((block, destination, offset, len));
                destination = next_destination;
            }
            if destination != stored_len {
                return Err("HYSD: длина preflate-данных не совпала".into());
            }
            ordered_ranges.sort_unstable_by_key(|range| range.0);

            let mut cursor = 0usize;
            let mut rebuild_ok = true;
            while cursor < ordered_ranges.len() {
                let block_id = ordered_ranges[cursor].0;
                let block_index = usize::try_from(block_id)
                    .map_err(|_| "HYSD: индекс preflate-блока вне адресного пространства")?;
                let raw = if let Some(payload) = repaired_payloads
                    .get(block_index)
                    .and_then(Option::as_deref)
                {
                    match decompress_block_limited(payload, MAX_VERIFY_RAW_BLOCK_BYTES) {
                        Ok(raw) => raw,
                        Err(_) => {
                            rebuild_ok = false;
                            break;
                        }
                    }
                } else {
                    let payload = read_block_payload(
                        &mut f,
                        *block_payload_offsets
                            .get(block_index)
                            .ok_or("HYSD: смещение preflate-блока вне таблицы")?,
                        *block_lens
                            .get(block_index)
                            .ok_or("HYSD: длина preflate-блока вне таблицы")?,
                    )?;
                    match decompress_block_limited(&payload, MAX_VERIFY_RAW_BLOCK_BYTES) {
                        Ok(raw) => raw,
                        Err(_) => {
                            rebuild_ok = false;
                            break;
                        }
                    }
                };

                let mut group_end = cursor + 1;
                while group_end < ordered_ranges.len() && ordered_ranges[group_end].0 == block_id {
                    group_end += 1;
                }
                for &(_, dst, offset, len) in &ordered_ranges[cursor..group_end] {
                    let source_start = usize::try_from(offset).map_err(|_| {
                        "HYSD: смещение preflate-диапазона вне адресного пространства"
                    })?;
                    let range_len = usize::try_from(len)
                        .map_err(|_| "HYSD: длина preflate-диапазона вне адресного пространства")?;
                    let source_end = source_start
                        .checked_add(range_len)
                        .filter(|&end| end <= raw.len())
                        .ok_or("HYSD: preflate-диапазон выходит за распакованный блок")?;
                    let destination_end = dst
                        .checked_add(range_len)
                        .filter(|&end| end <= stored.len())
                        .ok_or("HYSD: preflate-диапазон выходит за буфер файла")?;
                    let source = raw
                        .get(source_start..source_end)
                        .ok_or("HYSD: preflate-диапазон выходит за распакованный блок")?;
                    let target = stored
                        .get_mut(dst..destination_end)
                        .ok_or("HYSD: preflate-диапазон выходит за буфер файла")?;
                    target.copy_from_slice(source);
                }
                cursor = group_end;
            }
            if !rebuild_ok {
                record_failed_file(&mut failed, &file.name)?;
                continue;
            }

            let mut position = 0usize;
            let journal_len = match get_varint(&stored, &mut position) {
                Ok(len) => match usize::try_from(len) {
                    Ok(len) => len,
                    Err(_) => {
                        record_failed_file(&mut failed, &file.name)?;
                        continue;
                    }
                },
                Err(_) => {
                    record_failed_file(&mut failed, &file.name)?;
                    continue;
                }
            };
            let journal_end = match position
                .checked_add(journal_len)
                .filter(|&end| end <= stored.len())
            {
                Some(end) => end,
                None => {
                    record_failed_file(&mut failed, &file.name)?;
                    continue;
                }
            };
            let record = &stored[position..journal_end];
            let raw = &stored[journal_end..];
            let original = if record.starts_with(b"ZIP1") {
                zip_recombine(raw, record)
            } else if record.starts_with(b"PNG1") {
                png_recombine(raw, record)
            } else {
                record_failed_file(&mut failed, &file.name)?;
                continue;
            };
            match original {
                Ok(original)
                    if original.len() as u64 == file.size
                        && *Hasher::new().update(&original).finalize().as_bytes() == file.hash =>
                {
                    files_ok += 1;
                }
                _ => record_failed_file(&mut failed, &file.name)?,
            }
            continue;
        }

        let hashes = chunk_hashes
            .get(file_index)
            .ok_or("HYSD: нет хешей диапазонов файла")?;
        let mut file_hasher = Hasher::new();
        let mut complete = true;
        for hash in hashes {
            match hash {
                Some(hash) => {
                    file_hasher.update(hash);
                }
                None => {
                    complete = false;
                    break;
                }
            }
        }
        if complete && file_hasher.finalize().as_bytes() == &file.hash {
            files_ok += 1;
        } else {
            record_failed_file(&mut failed, &file.name)?;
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

#[cfg(test)]
mod file_class_tests {
    use super::*;

    fn deterministic_noise(len: usize, alphabet: u16) -> Vec<u8> {
        let mut seed = 0xA5A5_0123_789B_CDEFu64;
        (0..len)
            .map(|_| {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((seed >> 32) % alphabet as u64) as u8
            })
            .collect()
    }

    fn correlated_16bit_noise(len: usize) -> Vec<u8> {
        let mut seed = 0xD1B5_4A32_D192_ED03u64;
        let mut value = 0u16;
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            value = value.wrapping_add((seed >> 32) as u8 as u16);
            out.extend_from_slice(&value.to_le_bytes());
        }
        out.truncate(len);
        out
    }

    #[test]
    fn file_classes_use_magic_text_and_entropy_probes() {
        let mut pe = vec![0u8; FILE_CLASS_SAMPLE_BYTES];
        pe[..2].copy_from_slice(b"MZ");
        assert_eq!(classify_file_sample("exe", &pe), FileClass::Code);

        let mut packed_pe = deterministic_noise(FILE_CLASS_SAMPLE_BYTES, 256);
        packed_pe[..2].copy_from_slice(b"MZ");
        assert_eq!(
            classify_file_sample("exe", &packed_pe),
            FileClass::Incompressible
        );

        let text = "service started: ready\n".repeat(1200);
        assert_eq!(
            classify_file_sample("bin", text.as_bytes()),
            FileClass::Text
        );
        let utf8 = "漢".repeat(12_000).into_bytes();
        assert_eq!(
            classify_file_sample("log", &utf8[..FILE_CLASS_SAMPLE_BYTES]),
            FileClass::Text,
            "неполный UTF-8 scalar на границе sample не должен менять класс"
        );
        assert_eq!(
            classify_file_sample("pak", &deterministic_noise(FILE_CLASS_SAMPLE_BYTES, 256)),
            FileClass::GamePackage
        );

        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend_from_slice(&[0; 64]);
        assert_eq!(classify_file_sample("bin", &png), FileClass::Deflate);

        let mut wav = b"RIFF\0\0\0\0WAVE".to_vec();
        wav.extend_from_slice(&[0; 64]);
        assert_eq!(classify_file_sample("bin", &wav), FileClass::RawMedia);

        let mut dds_dxt1 = vec![0u8; 132];
        dds_dxt1[..4].copy_from_slice(b"DDS ");
        dds_dxt1[84..88].copy_from_slice(b"DXT1");
        assert_eq!(
            classify_file_sample("dds", &dds_dxt1),
            FileClass::Incompressible
        );
        let mut dds_bc7 = vec![0u8; 132];
        dds_bc7[..4].copy_from_slice(b"DDS ");
        dds_bc7[84..88].copy_from_slice(b"DX10");
        dds_bc7[128..132].copy_from_slice(&98u32.to_le_bytes());
        assert_eq!(
            classify_file_sample("dds", &dds_bc7),
            FileClass::Incompressible
        );

        let mut dds_rgba = vec![0u8; 132];
        dds_rgba[..4].copy_from_slice(b"DDS ");
        dds_rgba[84..88].copy_from_slice(b"DX10");
        dds_rgba[128..132].copy_from_slice(&28u32.to_le_bytes());
        assert_eq!(classify_file_sample("dds", &dds_rgba), FileClass::RawMedia);

        assert_eq!(
            classify_file_sample("bin", &deterministic_noise(FILE_CLASS_SAMPLE_BYTES, 256)),
            FileClass::Incompressible
        );
        let delta_media = correlated_16bit_noise(FILE_CLASS_SAMPLE_BYTES);
        let raw_entropy = sample_entropy(&delta_media);
        assert!(raw_entropy > FILE_CLASS_INCOMPRESSIBLE_ENTROPY);
        assert!(has_delta_signal(&delta_media, raw_entropy));
        assert_eq!(
            classify_file_sample("bin", &delta_media),
            FileClass::RawMedia
        );
    }

    #[test]
    fn scanned_files_sort_by_class_extension_and_relative_name() {
        let entry = |name: &str, class, extension: &str| ScannedFile {
            path: PathBuf::from(name),
            class,
            extension: extension.to_string(),
            relative_name: name.to_string(),
            sort_name: name.to_lowercase(),
        };
        let mut files = vec![
            entry("z.txt", FileClass::Text, "txt"),
            entry("b.rs", FileClass::Text, "rs"),
            entry("c.exe", FileClass::Code, "exe"),
            entry("a.rs", FileClass::Text, "rs"),
            entry("a.dll", FileClass::Code, "dll"),
        ];
        sort_scanned_files(&mut files);
        let names: Vec<_> = files
            .iter()
            .map(|file| file.relative_name.as_str())
            .collect();
        assert_eq!(names, ["a.dll", "c.exe", "a.rs", "b.rs", "z.txt"]);
    }
}
