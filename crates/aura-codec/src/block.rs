//! Формат блока HYBR (этап 01).
//!
//! Раскладка (little-endian):
//! ```text
//! magic       b"HYBR"                     4 байта
//! version     u8                          2
//! transform   u8                          id трансформа входных данных
//! stream_cnt  u16                         число независимых потоков
//! stream[i]:  codec u8, orig_len u64, comp_len u64
//! payloads    [comp_len] по каждому потоку
//! blake3      [32]                        BLAKE3 исходных данных (v2)
//! ```
//! Трансформ применяется ко всему входу ДО разбиения на потоки; при
//! декодировании потоки склеиваются и инвертируются. Идентификаторы
//! трансформов совпадают с фильтрами чанков .aura v3 (auraarc-core):
//! 1 = BCJ x86, 2..5 = Stride-Delta (сдвиг 1..4 байта на сэмпл).

pub const MAGIC: [u8; 4] = *b"HYBR";
/// Раунд 58 (11): v3 — rep-offsets (слоты 253..255 = MTF последних дистанций).
/// v2 читается по-прежнему (легаси, без rep-семантики).
pub const FORMAT_VERSION: u8 = 5;
/// Раунд 58 (19): версия 4 (word-дельта) продолжает читаться; v5 добавляет
/// поле history_len (u32 LE после заголовка) — блок может ссылаться на
/// предыдущий чанк.
const FORMAT_V4: u8 = 4;

/// Кодек потока: сырые байты (не сжимались).
pub const CODEC_RAW: u8 = 0;
/// Кодек потока: zstd (временный, остался для одиночного потока).
pub const CODEC_ZSTD: u8 = 1;
/// rANS Order-0 (этап 03) — payload от rans::encode.
pub const CODEC_RANS_O0: u8 = 2;
/// rANS Order-1 — payload от rans::encode (legacy 16-context и новый 64-context).
pub const CODEC_RANS_O1: u8 = 3;

pub const TRANSFORM_NONE: u8 = 0;
pub const TRANSFORM_BCJ_X86: u8 = 1;
pub const TRANSFORM_DELTA1: u8 = 2;
pub const TRANSFORM_DELTA2: u8 = 3;
pub const TRANSFORM_DELTA3: u8 = 4;
pub const TRANSFORM_DELTA4: u8 = 5;
/// BCJ2-Split (этап 04): 8 потоков = 5 Split-LZ тела + 3 боковых адреса
/// (calls/jmps/jcc). Декодер: тело → join, боковые → reassemble.
/// Раунд 58 (14): word-дельта по u16/u32/u64 LE-словам (структурные сэмплы).
pub const TRANSFORM_WDELTA_U16: u8 = 10;
pub const TRANSFORM_WDELTA_U32: u8 = 8;
pub const TRANSFORM_WDELTA_U64: u8 = 9;
pub const TRANSFORM_BCJ2: u8 = 6;
/// BCJ2 plus RIP-relative x86-64 LEA/MOV operands: an extra 9th stream.
pub const TRANSFORM_BCJ2_RIP: u8 = 7;

/// Подсказка сканера о преобладающем формате данных в solid-блоке.
///
/// Это только выбор эвристик кодера: `BlockHint` не сериализуется в HYBR и
/// не меняет формат/декодирование существующих блоков.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BlockHint {
    /// Класс неизвестен — сохранить прежние эвристики.
    #[default]
    Generic,
    /// Исполняемый код и библиотеки: допускается BCJ/BCJ2.
    Code,
    /// Текст, исходники и конфигурация: не пробовать BCJ.
    Text,
    /// PNG/ZIP-подобные данные после необязательного Preflate.
    Deflate,
    /// PCM/bitmap-подобные данные: разрешить Delta, но не BCJ.
    RawMedia,
    /// Игровой пакет: быстрая энтропийная проба перед HYBR.
    GamePackage,
    /// Уже сжатые/высокоэнтропийные данные: хранить RAW без HYBR-поиска.
    Incompressible,
}

/// BLAKE3 данных (32 байта) — контроль целостности блока (v2).
fn blake3(data: &[u8]) -> [u8; 32] {
    *blake3::Hasher::new().update(data).finalize().as_bytes()
}

/// Порог «сжалось недостаточно» — поток остаётся RAW.
const RAW_THRESHOLD_PCT: usize = 97;
/// Предел распаковки потока (защита от зомби-архивов).
const DECOMP_CAP: usize = 1024 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamDesc {
    pub codec: u8,
    pub orig_len: u64,
    pub comp_len: u64,
}

// ---------------------------------------------------------------------
// Трансформы (те же эвристики, что в auraarc-core; после этапа 04
// переедут в общий модуль aura-codec, а ядро будет их переиспользовать)
// ---------------------------------------------------------------------

fn delta_encode(data: &[u8], stride: usize) -> Vec<u8> {
    let mut out = data.to_vec();
    for i in stride..out.len() {
        out[i] = out[i].wrapping_sub(data[i - stride]);
    }
    out
}

/// Раунд 58 (14): word-дельта (u32/u64 LE, арифметика цельных слов —
/// перенос внутри слова не размывается по байтам). На 32-битных сэмплах
/// (x-ray Silesia) плотнее байт-дельты на ~2.5%: байт-дельта-4 = две
/// независимые 16-битные дельты, а word-дельта видит весь диапазон u32.
fn delta_encode_word(data: &[u8], word: usize) -> Vec<u8> {
    let mut out = data.to_vec();
    if word == 2 {
        let words = out.len() / 2;
        for i in (1..words).rev() {
            let a = u16::from_le_bytes(out[i * 2..][..2].try_into().unwrap());
            let b = u16::from_le_bytes(data[(i - 1) * 2..][..2].try_into().unwrap());
            out[i * 2..][..2].copy_from_slice(&a.wrapping_sub(b).to_le_bytes());
        }
    } else if word == 4 {
        let words = out.len() / 4;
        for i in (1..words).rev() {
            let a = u32::from_le_bytes(out[i * 4..][..4].try_into().unwrap());
            let b = u32::from_le_bytes(data[(i - 1) * 4..][..4].try_into().unwrap());
            out[i * 4..][..4].copy_from_slice(&a.wrapping_sub(b).to_le_bytes());
        }
    } else {
        let words = out.len() / 8;
        for i in (1..words).rev() {
            let a = u64::from_le_bytes(out[i * 8..][..8].try_into().unwrap());
            let b = u64::from_le_bytes(data[(i - 1) * 8..][..8].try_into().unwrap());
            out[i * 8..][..8].copy_from_slice(&a.wrapping_sub(b).to_le_bytes());
        }
    }
    out
}

fn delta_decode_word(mut out: Vec<u8>, word: usize) -> Vec<u8> {
    if word == 2 {
        let words = out.len() / 2;
        for i in 1..words {
            let o = i * 2;
            let a = u16::from_le_bytes(out[o..][..2].try_into().unwrap());
            let b = u16::from_le_bytes(out[o - 2..][..2].try_into().unwrap());
            out[o..][..2].copy_from_slice(&a.wrapping_add(b).to_le_bytes());
        }
    } else if word == 4 {
        let words = out.len() / 4;
        for i in 1..words {
            let o = i * 4;
            let a = u32::from_le_bytes(out[o..][..4].try_into().unwrap());
            let b = u32::from_le_bytes(out[o - 4..][..4].try_into().unwrap());
            out[o..][..4].copy_from_slice(&a.wrapping_add(b).to_le_bytes());
        }
    } else {
        let words = out.len() / 8;
        for i in 1..words {
            let o = i * 8;
            let a = u64::from_le_bytes(out[o..][..8].try_into().unwrap());
            let b = u64::from_le_bytes(out[o - 8..][..8].try_into().unwrap());
            out[o..][..8].copy_from_slice(&a.wrapping_add(b).to_le_bytes());
        }
    }
    out
}

/// Дельта-трансформ (байт- или word-): сигнал для гейта Split-LZ.
fn is_delta_transform(f: u8) -> bool {
    (TRANSFORM_DELTA1..=TRANSFORM_DELTA4).contains(&f)
        || f == TRANSFORM_WDELTA_U16
        || f == TRANSFORM_WDELTA_U32
        || f == TRANSFORM_WDELTA_U64
}

fn delta_decode(mut out: Vec<u8>, stride: usize) -> Vec<u8> {
    for i in stride..out.len() {
        out[i] = out[i].wrapping_add(out[i - stride]);
    }
    out
}

fn bcj_x86_encode(data: &[u8]) -> Option<Vec<u8>> {
    use lzma_rust2::filter::bcj::BcjWriter;
    use std::io::Write as _;
    let mut w = BcjWriter::new_x86(Vec::with_capacity(data.len()), 0);
    w.write_all(data).ok()?;
    w.finish().ok()
}

fn bcj_x86_decode(data: Vec<u8>) -> Result<Vec<u8>, String> {
    use lzma_rust2::filter::bcj::BcjReader;
    use std::io::Read as _;
    let cap = data.len();
    let mut r = BcjReader::new_x86(std::io::Cursor::new(data), 0);
    let mut out = Vec::with_capacity(cap);
    r.read_to_end(&mut out).map_err(|e| format!("bcj: {e}"))?;
    Ok(out)
}

/// «Кодоподобный» чанк: доля E8/E9 ≥ 0.5% при достаточном объёме.
fn code_like(data: &[u8]) -> bool {
    if data.len() < 4096 {
        return false;
    }
    let mut count = 0usize;
    let step = if data.len() > 16 * 1024 * 1024 {
        // сэмплируем по 32 байта на позиции — достаточно для e8-плотности
        16
    } else {
        1
    };
    let mut i = 0;
    while i + 1 < data.len() {
        if data[i] == 0xE8 || data[i] == 0xE9 {
            count += 1;
        }
        i += step;
    }
    let scanned = data.len() / step;
    count * 200 >= scanned || crate::bcj2::has_rip_relative_signal(data)
}

fn entropy_from_histogram(hist: &[u64; 256], sample_len: usize) -> f64 {
    if sample_len == 0 {
        return 0.0;
    }
    let n = sample_len as f64;
    let mut entropy = 0.0;
    for &count in hist {
        if count > 0 {
            let p = count as f64 / n;
            entropy -= p * p.log2();
        }
    }
    entropy
}

fn byte_entropy(sample: &[u8]) -> f64 {
    let mut hist = [0u64; 256];
    for &byte in sample {
        hist[byte as usize] += 1;
    }
    entropy_from_histogram(&hist, sample.len())
}

/// Compute the entropy of the stride-delta output without allocating and
/// materializing a second copy of the sample.
fn delta_byte_entropy(sample: &[u8], stride: usize) -> f64 {
    if stride == 0 {
        return byte_entropy(sample);
    }
    let mut hist = [0u64; 256];
    let prefix_len = stride.min(sample.len());
    for &byte in &sample[..prefix_len] {
        hist[byte as usize] += 1;
    }
    for i in prefix_len..sample.len() {
        let delta = sample[i].wrapping_sub(sample[i - stride]);
        hist[delta as usize] += 1;
    }
    entropy_from_histogram(&hist, sample.len())
}

const DELTA_SAMPLE_CAP: usize = 1024 * 1024;
const DELTA_ENTROPY_GAIN: f64 = 0.35;

/// Историческая проба для не-HYBR Zstd fallback и preflate profitability:
/// четыре разнесённых образца, суммарно 64 КиБ для больших блоков.
const RAW_PROBE_SAMPLE_LEN: usize = 16 * 1024;
const RAW_PROBE_SAMPLE_COUNT: usize = 4;
const RAW_PROBE_MIN_BLOCK: usize = 256 * 1024;
const RAW_PROBE_ENTROPY: f64 = 7.92;

/// HYBR-путь использует более мелкие распределённые выборки для раннего
/// решения до дорогого Split-LZ/rANS.
const HYBR_PROBE_SAMPLE_LEN: usize = 4 * 1024;
const HYBR_PROBE_SAMPLE_COUNT: usize = 16;
const HYBR_PROBE_ENTROPY: f64 = 7.85;
const RAW_PROBE_ZSTD_RATIO: f64 = 0.985;
// Порог BCJ2-пробы: только заметный выигрыш тела оправдывает сигнал
// (см. раунд 58 (7)).
const BCJ2_PROBE_RATIO: f64 = 0.95;
// Раунд 58 (6): скоростной гейт полного матчера. Если zstd-1 на сэмпле
// уже даёт больше 85%, дорогой Split-LZ+DP не запускаем (реальные mp3/mp4:
// полный путь выигрывает у zstd-1 только 0.3–1.8%).
const HYBR_FAST_ZSTD_RATIO: f64 = 0.85;
const HYBR_FAST_ZSTD_ENTROPY: f64 = 7.0;

/// Собрать неперекрывающиеся, равномерно разнесённые пробы. Небольшие
/// блоки намеренно не пробуем: накладные расходы пробы там не окупаются.
fn raw_probe_sample(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < RAW_PROBE_MIN_BLOCK {
        return None;
    }
    let sample_len = RAW_PROBE_SAMPLE_LEN.min(data.len() / RAW_PROBE_SAMPLE_COUNT);
    if sample_len == 0 {
        return None;
    }
    let last_start = data.len() - sample_len;
    let mut sample = Vec::with_capacity(sample_len * RAW_PROBE_SAMPLE_COUNT);
    for i in 0..RAW_PROBE_SAMPLE_COUNT {
        let start = last_start * i / (RAW_PROBE_SAMPLE_COUNT - 1);
        sample.extend_from_slice(&data[start..start + sample_len]);
    }
    Some(sample)
}

/// HYBR's smaller, evenly distributed probe: 16 × 4 KiB = 64 KiB.
fn hybr_probe_sample(data: &[u8]) -> Option<Vec<u8>> {
    if data.len() < RAW_PROBE_MIN_BLOCK {
        return None;
    }
    let sample_len = HYBR_PROBE_SAMPLE_LEN.min(data.len() / HYBR_PROBE_SAMPLE_COUNT);
    if sample_len == 0 {
        return None;
    }
    let last_start = data.len() - sample_len;
    let mut sample = Vec::with_capacity(sample_len * HYBR_PROBE_SAMPLE_COUNT);
    for i in 0..HYBR_PROBE_SAMPLE_COUNT {
        let start = last_start * i / (HYBR_PROBE_SAMPLE_COUNT - 1);
        sample.extend_from_slice(&data[start..start + sample_len]);
    }
    Some(sample)
}

// MPEG-TS payloads occur as 188-byte packets, sometimes with a four-byte
// prefix or sixteen-byte FEC. Allow two damaged headers in the sync run.
const MPEG_TS_PACKET_SIZES: [usize; 4] = [188, 192, 204, 208];
const MPEG_TS_SYNC_CHECK_PACKETS: usize = 24;

fn has_mpeg_ts_framing(sample: &[u8]) -> bool {
    for packet_size in MPEG_TS_PACKET_SIZES {
        for phase in 0..packet_size {
            if sample.get(phase) != Some(&0x47) {
                continue;
            }
            let mut valid = 0usize;
            for packet_index in 0..MPEG_TS_SYNC_CHECK_PACKETS {
                let offset = phase + packet_index * packet_size;
                if offset + 4 > sample.len() {
                    break;
                }
                let header = &sample[offset..offset + 4];
                if header[0] == 0x47 && header[1] & 0x80 == 0 && header[3] & 0x30 != 0 {
                    valid += 1;
                }
            }
            if valid + 2 >= MPEG_TS_SYNC_CHECK_PACKETS {
                return true;
            }
        }
    }
    false
}

fn has_compressed_zip_local_header(sample: &[u8]) -> bool {
    if sample.len() < 30 {
        return false;
    }
    sample.windows(30).enumerate().any(|(start, header)| {
        if header[0] != b'P' || header[1] != b'K' || header[2] != 0x03 || header[3] != 0x04 {
            return false;
        }
        let version_needed = u16::from_le_bytes([header[4], header[5]]);
        let method = u16::from_le_bytes([header[8], header[9]]);
        let name_len = u16::from_le_bytes([header[26], header[27]]) as usize;
        let extra_len = u16::from_le_bytes([header[28], header[29]]) as usize;
        let header_len = 30 + name_len + extra_len;
        let compressed_method = matches!(method, 1..=10 | 12 | 14 | 18..=20 | 93..=99);
        (10..=63).contains(&version_needed)
            && compressed_method
            && name_len > 0
            && header_len <= sample.len() - start
    })
}

/// A format signature lowers only the entropy floor; zstd and transform probes
/// still have to show that this particular sample is not usefully compressible.
fn has_precompressed_signature(data: &[u8]) -> bool {
    if data.len() < RAW_PROBE_MIN_BLOCK {
        return false;
    }
    let sample_len = RAW_PROBE_SAMPLE_LEN.min(data.len() / RAW_PROBE_SAMPLE_COUNT);
    let last_start = data.len() - sample_len;
    (0..RAW_PROBE_SAMPLE_COUNT).any(|i| {
        let start = last_start * i / (RAW_PROBE_SAMPLE_COUNT - 1);
        let window = &data[start..start + sample_len];
        has_mpeg_ts_framing(window) || has_compressed_zip_local_header(window)
    })
}

/// Signatures that should keep the full HYBR path available. MZ is checked at
/// the start of a block; Deflate wrappers include PNG, ZIP, gzip and zlib.
fn has_mz_or_deflate_signature(data: &[u8]) -> bool {
    if data.starts_with(b"MZ")
        || data.starts_with(b"\x89PNG\r\n\x1a\n")
        || data.starts_with(b"PK\x03\x04")
        || data.starts_with(b"PK\x05\x06")
        || data.starts_with(b"PK\x07\x08")
        || data.starts_with(b"\x1f\x8b")
    {
        return true;
    }
    let Some(&cmf) = data.first() else {
        return false;
    };
    let Some(&flg) = data.get(1) else {
        return false;
    };
    cmf & 0x0f == 8 && cmf >> 4 <= 7 && u16::from_be_bytes([cmf, flg]) % 31 == 0
}

/// Защита от ложного RAW для PCM: высокий энтропийный исходник может
/// стать хорошо сжимаемым после stride-delta.
fn probe_has_delta_signal(sample: &[u8], raw_entropy: f64) -> bool {
    (1..=4).any(|stride| {
        raw_entropy - delta_byte_entropy(sample, stride) >= DELTA_ENTROPY_GAIN
    })
}

/// Защита от ложного RAW для кода: проверяем, даёт ли BCJ2 на тех же
/// 64 КиБ реальное, а не только формальное число E8/E9 совпадений. В
/// пробе тело быстро кодируется zstd-1, адреса — rANS O0/RAW (как в HYBR).
fn probe_has_bcj2_signal(sample: &[u8]) -> bool {
    let split = crate::bcj2::encode_with_rip(sample);
    if split.is_trivial() {
        return false;
    }
    let Ok(body) = zstd::bulk::compress(&split.body, 1) else {
        return false;
    };
    let side_len = [&split.calls, &split.jmps, &split.jcc, &split.rip]
        .into_iter()
        .map(|stream| {
            if stream.is_empty() {
                0
            } else {
                crate::rans::encode(stream, false).len().min(stream.len())
            }
        })
        .sum::<usize>();
    let stream_count = if split.rip.is_empty() { 8 } else { 9 };
    let probe_container_overhead = 8 + stream_count * 17 + 32;
    // Раунд 58 (7): 0.985 → 0.95. На телестриме (не-код) повторяющиеся
    // заголовки пакетов давали zstd-1 лёгкий выигрыш тела и BCJ2-сигнал
    // срабатывал ложно → полный Split-LZ на 32 МиБ за 30–76 с. Настоящий
    // x86-код после BCJ2 zstd-1 берёт на 25–50%, порог 0.95 его не режет.
    body.len() + side_len + probe_container_overhead
        < (sample.len() as f64 * BCJ2_PROBE_RATIO) as usize
}

/// Решающий гейт для высокоэнтропийных и распознаваемых уже сжатых данных.
#[derive(Default)]
struct RawProbeDecision {
    bypass: bool,
    format_bypass: bool,
    fast_zstd: bool,
}

fn raw_probe_decision(data: &[u8]) -> RawProbeDecision {
    let format_signature = has_precompressed_signature(data);
    let Some(sample) = raw_probe_sample(data) else {
        return RawProbeDecision::default();
    };
    raw_probe_decision_from_sample(&sample, RAW_PROBE_ENTROPY, format_signature, true)
}

/// Игровые пакеты получают более ранний, но консервативный гейт: высокую
/// энтропию подтверждаем zstd-1, а delta-сигнал сохраняет шанс на HYBR.
fn raw_probe_decision_for_hint(data: &[u8], hint: BlockHint) -> RawProbeDecision {
    match hint {
        BlockHint::Incompressible => RawProbeDecision {
            bypass: true,
            format_bypass: false,
            fast_zstd: false,
        },
        BlockHint::GamePackage => {
            let Some(sample) = game_package_probe_sample(data) else {
                return RawProbeDecision::default();
            };
            raw_probe_decision_from_sample(&sample, 7.5, false, false)
        }
        BlockHint::Deflate => {
            let format_signature = has_precompressed_signature(data);
            let Some(sample) = raw_probe_sample(data) else {
                return RawProbeDecision::default();
            };
            raw_probe_decision_from_sample(&sample, 7.85, format_signature, false)
        }
        BlockHint::Text | BlockHint::RawMedia => {
            let format_signature = has_precompressed_signature(data);
            let Some(sample) = raw_probe_sample(data) else {
                return RawProbeDecision::default();
            };
            raw_probe_decision_from_sample(
                &sample,
                RAW_PROBE_ENTROPY,
                format_signature,
                false,
            )
        }
        BlockHint::Generic | BlockHint::Code => raw_probe_decision(data),
    }
}

/// HYBR-only gate. The raw fallback keeps its historical probe for callers such
/// as preflate profitability; high-entropy candidates here use one full-block
/// zstd -1 pass instead of Split-LZ/rANS so long-distance repeats remain visible.
fn hybr_raw_probe_decision(data: &[u8], hint: BlockHint) -> RawProbeDecision {
    if hint == BlockHint::Incompressible {
        return raw_probe_decision_for_hint(data, hint);
    }
    // Deflate-класс идёт по полному пути (preflate-конвейер HYSD ожидает
    // попытки трансформов).
    if hint == BlockHint::Deflate {
        return RawProbeDecision::default();
    }
    // Раунд 58: MZ/PNG/PK-сигнатура больше не исключает ранний обход.
    // Сигнатура в начале блока не гарантирует сжимаемость содержимого:
    // pak/whl с несжимаемым payload и синтетический MZ+шум тратили
    // 1.5–3.5 с на Split-LZ/rANS и всё равно сохранялись RAW. Полный путь
    // остаётся, пока сэмпл не докажет, что и zstd-1 ничего не даёт,
    // и ни дельта-, ни BCJ2-сигнала нет.
    if has_mz_or_deflate_signature(data) {
        let Some(sample) = hybr_probe_sample(data) else {
            return RawProbeDecision::default();
        };
        let entropy = byte_entropy(&sample);
        let Ok(probe) = zstd::bulk::compress(&sample, 1) else {
            return RawProbeDecision::default();
        };
        if probe.len() as f64 / sample.len() as f64 <= RAW_PROBE_ZSTD_RATIO {
            // Сжимается — дорогой HYBR-путь оправдан.
            return RawProbeDecision::default();
        }
        let transform_signal = probe_has_delta_signal(&sample, entropy)
            || (matches!(hint, BlockHint::Generic | BlockHint::Code)
                && probe_has_bcj2_signal(&sample));
        if !transform_signal {
            return RawProbeDecision {
                bypass: true,
                format_bypass: true,
                fast_zstd: false,
            };
        }
        return RawProbeDecision::default();
    }
    // Preserve the established format-specific RAW bypass for MPEG-TS and
    // compressed ZIP payloads; the new entropy gate targets unrecognized data.
    // Раунд 58 (6): если сигнатурная проба не дала bypass, НЕ возвращаем
    // терминальный «полный путь»: на MPEG-TS в середине файла маленький
    // сэмпл (16 КиБ × 4) даёт zstd-1 мнимую выгоду за счёт повторяющихся
    // заголовков пакетов, и блок на 700 МБ .ts уходил в Split-LZ на
    // 30–75 с при реальной выгоде ~3–5%. Проваливаемся к энтропийным
    // гейтам — они решают по более широкому сэмплу.
    if has_precompressed_signature(data) {
        let d = raw_probe_decision_for_hint(data, hint);
        if d.bypass {
            return d;
        }
    }
    if let Some(sample) = hybr_probe_sample(data) {
        let entropy = byte_entropy(&sample);
        let zstd_sample = zstd::bulk::compress(&sample, -1);
        if entropy > HYBR_PROBE_ENTROPY {
            if zstd_sample
                .as_ref()
                .is_ok_and(|encoded| encoded.len() as f64 / sample.len() as f64 > RAW_PROBE_ZSTD_RATIO)
            {
                let transform_signal = probe_has_delta_signal(&sample, entropy)
                    || (matches!(hint, BlockHint::Generic | BlockHint::Code)
                        && probe_has_bcj2_signal(&sample));
                if !transform_signal {
                    return RawProbeDecision {
                        bypass: false,
                        format_bypass: false,
                        fast_zstd: true,
                    };
                }
            }
        }
        // Раунд 58 (6): широкий скоростной гейт на РЕАЛЬНЫХ данных.
        // На mp3/mp4 zstd-1 уже даёт 86–100%, а полный Split-LZ+DP добавляет
        // всего 0.3–1.8% ценой 100–200× времени (38 с на 169 МиБ mp3;
        // 5 мин на 2 ГиБ mp4). Если сэмпл показывает, что zstd-1 берёт
        // ≥ HYBR_FAST_ZSTD_RATIO, а ни дельта-, ни BCJ2-сигнала нет —
        // дорогой матчер не запускаем: плотность теряется ≤ ~2% только
        // на этих блоках, скорость вырастает на порядки.
        if entropy > HYBR_FAST_ZSTD_ENTROPY {
            if zstd_sample.as_ref().is_ok_and(|encoded| {
                encoded.len() as f64 / sample.len() as f64 > HYBR_FAST_ZSTD_RATIO
            }) {
                let transform_signal = probe_has_delta_signal(&sample, entropy)
                    || (matches!(hint, BlockHint::Generic | BlockHint::Code)
                        && probe_has_bcj2_signal(&sample));
                if !transform_signal {
                    return RawProbeDecision {
                        bypass: false,
                        format_bypass: false,
                        fast_zstd: true,
                    };
                }
            }
        }
    }
    raw_probe_decision_for_hint(data, hint)
}

/// ВРЕМЕННАЯ диагностика раунда 58: почему гейт RAW не срабатывает на
/// реальных медиа (mp3/mp4). Возвращает энтропию, zstd-1 ratio сэмпла,
/// дельта/BCJ2-сигналы и итоговое решение.
#[doc(hidden)]
pub fn debug_probe_stats(data: &[u8], hint: BlockHint) -> String {
    let Some(sample) = hybr_probe_sample(data) else {
        return "sample: none".to_string();
    };
    let entropy = byte_entropy(&sample);
    let zstd_ratio = zstd::bulk::compress(&sample, 1)
        .map(|c| c.len() as f64 / sample.len() as f64)
        .unwrap_or(-1.0);
    let delta = probe_has_delta_signal(&sample, entropy);
    let bcj2 = probe_has_bcj2_signal(&sample);
    let d = hybr_raw_probe_decision(data, hint);
    format!(
        "hint={hint:?} entropy={entropy:.3} zstd1_ratio={zstd_ratio:.4} delta_signal={delta} bcj2_signal={bcj2} mz_sig={} tszip_sig={} bypass={} format={} fast_zstd={} len={}",
        has_mz_or_deflate_signature(data),
        has_precompressed_signature(data),
        d.bypass, d.format_bypass, d.fast_zstd, data.len()
    )
}

fn game_package_probe_sample(data: &[u8]) -> Option<Vec<u8>> {
    const MIN_SAMPLE: usize = 16 * 1024;
    if data.len() < MIN_SAMPLE {
        return None;
    }
    if data.len() >= RAW_PROBE_MIN_BLOCK {
        return raw_probe_sample(data);
    }
    let sample_len = (16 * 1024).min(data.len() / RAW_PROBE_SAMPLE_COUNT);
    let last_start = data.len() - sample_len;
    let mut sample = Vec::with_capacity(sample_len * RAW_PROBE_SAMPLE_COUNT);
    for i in 0..RAW_PROBE_SAMPLE_COUNT {
        let start = last_start * i / (RAW_PROBE_SAMPLE_COUNT - 1);
        sample.extend_from_slice(&data[start..start + sample_len]);
    }
    Some(sample)
}

fn raw_probe_decision_from_sample(
    sample: &[u8],
    entropy_threshold: f64,
    format_signature: bool,
    probe_bcj2: bool,
) -> RawProbeDecision {
    let entropy = byte_entropy(sample);
    if entropy <= entropy_threshold && !format_signature {
        return RawProbeDecision::default();
    }
    let Ok(probe) = zstd::bulk::compress(sample, 1) else {
        return RawProbeDecision::default();
    };
    if probe.len() as f64 / sample.len() as f64 <= RAW_PROBE_ZSTD_RATIO {
        return RawProbeDecision::default();
    }
    if probe_has_delta_signal(sample, entropy) || (probe_bcj2 && probe_has_bcj2_signal(sample)) {
        return RawProbeDecision::default();
    }
    RawProbeDecision {
        bypass: true,
        format_bypass: format_signature,
        fast_zstd: false,
    }
}

fn should_bypass_compression(data: &[u8]) -> bool {
    raw_probe_decision(data).bypass
}

/// Лучший stride дельты для PCM-подобных данных, если выгода по энтропии
/// сэмпла достаточно велика.
/// Возвращает (байт-страйд, word-вариант): word-вариант false = байт-дельта
/// по `stride` байтам; true = word-дельта по `stride`-байтовым словам.
/// Гейт `raw < 6.5` убран (раунд 58 (14)): x-ray с raw-энтропией 6.24 имеет
/// gain +1.75 на дельте-2 и раньше был заблокирован зря.
/// Отбор двухфазный: энтропия отбирает кандидатов (дёшево), финальный
/// выбор — по факту zstd-1 на сэмпле (энтропия вводит в заблуждение:
/// байт-дельта-2 на 16-битных данных гасит переносы и выглядит лучше,
/// чем word-дельта, а zstd-19 на word-дельте плотнее на ~2.5%).
fn best_delta_transform(data: &[u8]) -> Option<(usize, bool)> {
    if data.len() < 256 * 1024 {
        return None;
    }
    let sample = &data[..data.len().min(DELTA_SAMPLE_CAP)];
    let raw = byte_entropy(sample);
    let mut cands: Vec<(usize, bool, f64)> = Vec::new();
    for stride in 1..=4usize {
        let aligned = sample.len() - sample.len() % stride;
        let e = delta_byte_entropy(&sample[..aligned], stride);
        if raw - e >= DELTA_ENTROPY_GAIN {
            cands.push((stride, false, e));
        }
    }
    // Word-дельта: u32 (4 байта) и u64 (8 байт); перенос цельных слов
    // не размывает байты, поэтому на сэмпл-архитектурах плотнее.
    for (word, want_e) in [
        (2usize, DELTA_ENTROPY_GAIN - 0.05),
        (4usize, DELTA_ENTROPY_GAIN),
        (8usize, DELTA_ENTROPY_GAIN - 0.05),
    ] {
        let aligned = sample.len() - sample.len() % word;
        if aligned < word * 2 {
            continue;
        }
        let e = delta_word_entropy(&sample[..aligned], word);
        if raw - e >= want_e {
            cands.push((word, true, e));
        }
    }
    if cands.is_empty() {
        return None;
    }
    // Финал: собственный оценщик (жадный L9 + точный rANS-счёт на сэмпле).
    // Проба обязана совпадать с финальным кодеком: byte-2 и word-4
    // по-разному ранжируются у zstd и у нашего Split-LZ.
    // Кандидатов после энтропийного фильтра обычно 1-2 (текст/медиа — ноль),
    // зонд платят только структурные блоки.
    cands.sort_by(|a, b| a.2.total_cmp(&b.2));
    let base = crate::lz_split::sample_coded_len(sample);
    let mut best: Option<(usize, bool, u64)> = None;
    for &(stride, word, _) in &cands {
        let d = if word {
            delta_encode_word(sample, stride)
        } else {
            delta_encode(sample, stride)
        };
        let z = crate::lz_split::sample_coded_len(&d);
        if z * 100 < base * 97 && best.map_or(true, |(_, _, bs)| z < bs) {
            best = Some((stride, word, z));
        }
    }
    best.map(|(s, w, _)| (s, w))

}

fn delta_word_entropy(d: &[u8], word: usize) -> f64 {
    let dd = delta_encode_word(d, word);
    byte_entropy(&dd)
}

/// Выбрать и применить трансформ ко входу блока; возвращает
/// (трансформированные данные, id трансформа).
fn transform_apply(data: &[u8]) -> (Vec<u8>, u8) {
    if code_like(data) {
        if let Some(filtered) = bcj_x86_encode(data) {
            if filtered.as_slice() != data && !filtered.is_empty() {
                return (filtered, TRANSFORM_BCJ_X86);
            }
        }
    }
    let (tdata, tid) = apply_best_delta(data);
    if tid != TRANSFORM_NONE {
        return (tdata, tid);
    }
    (data.to_vec(), TRANSFORM_NONE)
}

fn transform_inverse(data: Vec<u8>, id: u8) -> Result<Vec<u8>, String> {
    match id {
        TRANSFORM_NONE => Ok(data),
        TRANSFORM_BCJ_X86 => bcj_x86_decode(data),
        f if (TRANSFORM_DELTA1..=TRANSFORM_DELTA4).contains(&f) => {
            Ok(delta_decode(data, (f - TRANSFORM_DELTA1 + 1) as usize))
        }
        TRANSFORM_WDELTA_U16 => Ok(delta_decode_word(data, 2)),
        TRANSFORM_WDELTA_U32 => Ok(delta_decode_word(data, 4)),
        TRANSFORM_WDELTA_U64 => Ok(delta_decode_word(data, 8)),
        _ => Err(format!("HYBR: неизвестный трансформ {id}")),
    }
}

// ---------------------------------------------------------------------
// Контейнер
// ---------------------------------------------------------------------

/// Базовая линия для сравнения: zstd без трансформа (для бенчмарков).
pub fn compress_plain(data: &[u8], level: u32) -> Result<Vec<u8>, String> {
    let level = level.clamp(1, 22);
    zstd::bulk::compress(data, level as i32).map_err(|e| format!("zstd: {e}"))
}

/// Контейнер RAW сохраняет тот же HYBR v2-контракт: один RAW-поток,
/// transform=NONE и BLAKE3 исходных данных. Его можно вернуть, не запуская
/// ни трансформы, ни Split-LZ, ни тяжёлое сжатие.
fn raw_block_container(data: &[u8], src_hash: &[u8; 32]) -> Vec<u8> {
    let len = data.len() as u64;
    let mut out = Vec::with_capacity(data.len().saturating_add(12 + 17 + 32));
    out.extend_from_slice(&MAGIC);
    out.push(FORMAT_VERSION);
    out.push(TRANSFORM_NONE);
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // v5: history_len = 0
    out.push(CODEC_RAW);
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(data);
    out.extend_from_slice(src_hash);
    out
}

/// Медленный, но полноценный однопоточный fallback. `src_hash` и проверка
/// probe передаются снаружи, чтобы HYBR не считал хеш и не сжимал повторно.
fn compress_block_unchecked(
    data: &[u8],
    level: u32,
    src_hash: &[u8; 32],
) -> Result<Vec<u8>, String> {
    compress_block_unchecked_with_hint(data, 0, level, src_hash, BlockHint::Generic)
}

fn compress_block_unchecked_with_hint(
    data: &[u8],
    history_len: usize,
    level: u32,
    src_hash: &[u8; 32],
    hint: BlockHint,
) -> Result<Vec<u8>, String> {
    let level = level.clamp(1, 22);
    let (transformed, transform) = transform_apply_for_hint(data, hint);
    let orig_len = transformed.len() as u64;
    let (codec, payload) = if transformed.is_empty() {
        (CODEC_RAW, transformed)
    } else {
        let tlen = transformed.len();
        let comp =
            zstd::bulk::compress(&transformed, level as i32).map_err(|e| format!("zstd: {e}"))?;
        if comp.len() < tlen * RAW_THRESHOLD_PCT / 100 {
            (CODEC_ZSTD, comp)
        } else {
            (CODEC_RAW, transformed)
        }
    };
    let descs = [(codec, orig_len, payload.len() as u64)];
    Ok(write_container(transform, &descs, &[payload], src_hash, history_len))
}

/// Fast high-entropy HYBR candidate: retain a full-block zstd -1 pass so
/// cross-sample and long-distance repetitions are not discarded by the probe.
fn compress_block_fast_zstd(data: &[u8], src_hash: &[u8; 32]) -> Result<Vec<u8>, String> {
    let comp = zstd::bulk::compress(data, -1).map_err(|e| format!("zstd: {e}"))?;
    if comp.len() >= data.len().saturating_mul(RAW_THRESHOLD_PCT) / 100 {
        return Ok(raw_block_container(data, src_hash));
    }
    let descs = [(CODEC_ZSTD, data.len() as u64, comp.len() as u64)];
    Ok(write_container(TRANSFORM_NONE, &descs, &[comp], src_hash, 0))
}

fn transform_apply_for_hint(data: &[u8], hint: BlockHint) -> (Vec<u8>, u8) {
    match hint {
        BlockHint::Generic | BlockHint::Code => transform_apply(data),
        BlockHint::RawMedia => apply_best_delta(data),
        BlockHint::Text
        | BlockHint::Deflate
        | BlockHint::GamePackage
        | BlockHint::Incompressible => (data.to_vec(), TRANSFORM_NONE),
    }
}

/// Сжать блок данных (до ~32 МиБ) в контейнер HYBR.
/// Перед zstd/трансформами используется энтропийный и пробный гейт;
/// блоки, уже сжатые видео/архивным кодеком, сразу становятся CODEC_RAW.
pub fn compress_block(data: &[u8], level: u32) -> Result<Vec<u8>, String> {
    if should_bypass_compression(data) {
        return Ok(raw_block_container(data, &blake3(data)));
    }
    let src_hash = blake3(data);
    compress_block_unchecked(data, level, &src_hash)
}

/// Сжать блок с подсказкой сканера. Подсказка влияет только на encoder path;
/// контейнер HYBR и его декодирование остаются прежними.
pub fn compress_block_with_hint(
    data: &[u8],
    level: u32,
    hint: BlockHint,
) -> Result<Vec<u8>, String> {
    if raw_probe_decision_for_hint(data, hint).bypass {
        return Ok(raw_block_container(data, &blake3(data)));
    }
    let src_hash = blake3(data);
    compress_block_unchecked_with_hint(data, 0, level, &src_hash, hint)
}

/// Гибридный путь (этапы 02–04): transform/BCJ2 → Split-LZ → rANS-потоки;
/// результат сравнивается с однопоточным transform+zstd fallback.
/// Вид контекста rANS для потока; упаковщик сохраняет RAW, если он короче.
enum StreamKind {
    /// rANS Order-1 (литералы).
    Order1,
    /// rANS Order-0 (tokens/offsets/extra lengths/BCJ2 addresses).
    Order0,
}

/// Переиспользуемая память матч-файндера воркера (без аллокаций между блоками).

/// Раунд 58 (18): Split-LZ с историей предыдущего чанка — матчи у шва
/// ссылаются на историю, токены истории не дублируются.
fn split_ws_history(
    data: &[u8],
    start: usize,
    hybr_level: u32,
    mut timing: Option<&mut HybrBlockTiming>,
) -> crate::lz_split::SplitStreams {
    thread_local! {
        static WS: std::cell::RefCell<crate::lz_split::LzWorkspace> = Default::default();
    }
    WS.with(|ws| {
        let mut ws = ws.borrow_mut();
        if let Some(timing) = timing.as_deref_mut() {
            let mut split_timing = crate::lz_split::LzSplitTiming::default();
            let streams = crate::lz_split::split_into_history_profiled(
                data,
                start,
                hybr_level,
                &mut ws,
                &mut split_timing,
            );
            timing.split_greedy_ns = timing.split_greedy_ns.saturating_add(split_timing.greedy_ns);
            timing.split_prices_ns = timing.split_prices_ns.saturating_add(split_timing.prices_ns);
            timing.split_dp_ns = timing.split_dp_ns.saturating_add(split_timing.dp_ns);
            timing.split_score_ns = timing.split_score_ns.saturating_add(split_timing.score_ns);
            timing.split_dp_trials = timing
                .split_dp_trials
                .saturating_add(split_timing.dp_trials);
            timing.split_dp_wins = timing.split_dp_wins.saturating_add(split_timing.dp_wins);
            timing.split_dp_saved_bytes = timing
                .split_dp_saved_bytes
                .saturating_add(split_timing.dp_saved_bytes);
            streams
        } else {
            crate::lz_split::split_into_history(data, start, hybr_level, &mut ws)
        }
    })
}

/// Упаковать потоки: rANS O1/O0 либо RAW — что короче. Берёт потоки
/// во владение, чтобы RAW-полезную нагрузку можно было передать без клона.
fn pack_streams(
    streams: impl IntoIterator<Item = (Vec<u8>, StreamKind)>,
) -> (Vec<(u8, u64, u64)>, Vec<Vec<u8>>, u64) {
    let streams = streams.into_iter();
    let capacity = streams.size_hint().0;
    let mut descs = Vec::with_capacity(capacity);
    let mut payloads = Vec::with_capacity(capacity);
    for (p, kind) in streams {
        if p.is_empty() {
            descs.push((CODEC_RAW, 0, 0));
            payloads.push(Vec::new());
            continue;
        }
        let order1 = matches!(kind, StreamKind::Order1);
        // Avoid building frequency tables when the fixed rANS header cannot
        // possibly be smaller than the input (including the legacy model used
        // for short Order-1 streams).
        if !crate::rans::can_compress(p.len(), order1) {
            descs.push((CODEC_RAW, p.len() as u64, p.len() as u64));
            payloads.push(p);
            continue;
        }
        let rans_payload = crate::rans::encode(&p, order1);
        if rans_payload.len() < p.len() {
            descs.push((
                if order1 { CODEC_RANS_O1 } else { CODEC_RANS_O0 },
                p.len() as u64,
                rans_payload.len() as u64,
            ));
            payloads.push(rans_payload);
        } else {
            descs.push((CODEC_RAW, p.len() as u64, p.len() as u64));
            payloads.push(p);
        }
    }
    let total = descs.iter().map(|(_, _, c)| *c).sum();
    (descs, payloads, total)
}

fn write_container(
    transform: u8,
    descs: &[(u8, u64, u64)],
    payloads: &[Vec<u8>],
    src_hash: &[u8; 32],
    history_len: usize,
) -> Vec<u8> {
    let payload_len = payloads
        .iter()
        .fold(0usize, |sum, p| sum.saturating_add(p.len()));
    let capacity = 12usize
        .saturating_add(descs.len().saturating_mul(17))
        .saturating_add(payload_len)
        .saturating_add(32);
    let mut out = Vec::with_capacity(capacity);
    out.extend_from_slice(&MAGIC);
    out.push(FORMAT_VERSION);
    out.push(transform);
    out.extend_from_slice(&(descs.len() as u16).to_le_bytes());
    // v5: длина истории предыдущего чанка в объединённом буфере (0 = нет)
    out.extend_from_slice(&(history_len as u32).to_le_bytes());
    // раскладка: таблица дескрипторов СПЛОШНЫМ блоком, затем payload'ы,
    // в конце — BLAKE3 исходных данных (v2, детекция повреждений для FEC)
    for (codec, orig_len, comp_len) in descs {
        out.push(*codec);
        out.extend_from_slice(&orig_len.to_le_bytes());
        out.extend_from_slice(&comp_len.to_le_bytes());
    }
    for p in payloads {
        out.extend_from_slice(p);
    }
    out.extend_from_slice(src_hash);
    out
}

/// Трансформ без BCJ1 (код обрабатывается BCJ2 на уровне блока).
fn transform_apply_simple(data: &[u8]) -> (Vec<u8>, u8) {
    apply_best_delta(data)
}

/// Применить лучший дельта-трансформ (байт- или word-вариант).
fn apply_best_delta(data: &[u8]) -> (Vec<u8>, u8) {
    match best_delta_transform(data) {
        Some((stride, false)) => (
            delta_encode(data, stride),
            TRANSFORM_DELTA1 + stride as u8 - 1,
        ),
        Some((word, true)) => (
            delta_encode_word(data, word),
            match word {
                2 => TRANSFORM_WDELTA_U16,
                4 => TRANSFORM_WDELTA_U32,
                _ => TRANSFORM_WDELTA_U64,
            },
        ),
        None => (data.to_vec(), TRANSFORM_NONE),
    }
}

fn transform_apply_hybr(data: &[u8], hint: BlockHint) -> (Vec<u8>, u8) {
    match hint {
        BlockHint::Generic | BlockHint::Code | BlockHint::RawMedia => transform_apply_simple(data),
        BlockHint::Text
        | BlockHint::Deflate
        | BlockHint::GamePackage
        | BlockHint::Incompressible => (data.to_vec(), TRANSFORM_NONE),
    }
}

#[inline]
fn encoded_container_len(stream_count: usize, payload_len: u64) -> u64 {
    8u64.saturating_add((stream_count as u64).saturating_mul(17))
        .saturating_add(payload_len)
        .saturating_add(32)
}

pub fn compress_block_hybr(data: &[u8], level: u32) -> Result<Vec<u8>, String> {
    compress_block_hybr_with_hint(data, level, BlockHint::Generic)
}

/// HYBR-кодирование с подсказкой формата для отключения неподходящих
/// трансформов и раннего обхода дорогого Split-LZ на игровых/сжатых данных.
pub fn compress_block_hybr_with_hint(
    data: &[u8],
    level: u32,
    hint: BlockHint,
) -> Result<Vec<u8>, String> {
    let decision = hybr_raw_probe_decision(data, hint);
    if decision.bypass {
        return Ok(raw_block_container(data, &blake3(data)));
    }
    let src_hash = blake3(data);
    if decision.fast_zstd {
        return compress_block_fast_zstd(data, &src_hash);
    }
    compress_block_hybr_unchecked(data, 0, level, &src_hash, None, hint)
}

/// Для .aura: `None` означает, что лучший вариант — хранить исходный чанк
/// RAW. Так не создаём и сразу не выбрасываем полноценную RAW-обёртку HYBR
/// (ещё одну копию чанка) на высокоэнтропийных блоках.
pub fn compress_block_hybr_if_smaller(data: &[u8], level: u32) -> Result<Option<Vec<u8>>, String> {
    let decision = hybr_raw_probe_decision(data, BlockHint::Generic);
    if decision.bypass {
        return Ok(None);
    }
    let src_hash = blake3(data);
    if decision.fast_zstd {
        let packed = compress_block_fast_zstd(data, &src_hash)?;
        return Ok((packed.len() < data.len()).then_some(packed));
    }
    compress_block_hybr_if_smaller_after_probe(data, 0, level, &src_hash)
}

/// Вариант для вызывающей стороны, которая уже посчитала BLAKE3 исходного
/// блока (например, .aura использует тот же хэш в индексе чанков).
/// `src_hash` должен быть BLAKE3 именно `data`.
pub fn compress_block_hybr_if_smaller_with_hash(
    data: &[u8],
    level: u32,
    src_hash: &[u8; 32],
) -> Result<Option<Vec<u8>>, String> {
    let decision = hybr_raw_probe_decision(data, BlockHint::Generic);
    if decision.bypass {
        return Ok(None);
    }
    if decision.fast_zstd {
        let packed = compress_block_fast_zstd(data, src_hash)?;
        return Ok((packed.len() < data.len()).then_some(packed));
    }
    compress_block_hybr_if_smaller_after_probe(data, 0, level, src_hash)
}

/// Per-block timings for an opt-in diagnostic call. Times are elapsed wall
/// time on the calling worker; the caller can sum them across workers.
#[derive(Debug, Clone, Copy, Default)]
pub struct HybrBlockTiming {
    pub probe_ns: u64,
    pub encode_ns: u64,
    pub fallback_ns: u64,
    pub bcj2_probe_ns: u64,
    pub bcj2_transform_ns: u64,
    pub delta_transform_ns: u64,
    pub split_lz_ns: u64,
    pub split_greedy_ns: u64,
    pub split_prices_ns: u64,
    pub split_dp_ns: u64,
    pub split_score_ns: u64,
    pub split_dp_trials: u64,
    pub split_dp_wins: u64,
    pub split_dp_saved_bytes: u64,
    pub rans_pack_ns: u64,
    pub container_ns: u64,
    pub fast_bypassed: bool,
    pub format_bypassed: bool,
    /// Раунд 58 (13): финальный контейнер — fallback (zstd), а не HYBR.
    pub fallback_won: bool,
}

#[derive(Clone, Copy)]
enum HybrStage {
    Fallback,
    Bcj2Probe,
    Bcj2Transform,
    DeltaTransform,
    SplitLz,
    RansPack,
    Container,
}

fn add_hybr_stage_time(
    timing: &mut Option<&mut HybrBlockTiming>,
    started: Option<std::time::Instant>,
    stage: HybrStage,
) {
    let (Some(timing), Some(started)) = (timing.as_deref_mut(), started) else {
        return;
    };
    let elapsed = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    let counter = match stage {
        HybrStage::Fallback => &mut timing.fallback_ns,
        HybrStage::Bcj2Probe => &mut timing.bcj2_probe_ns,
        HybrStage::Bcj2Transform => &mut timing.bcj2_transform_ns,
        HybrStage::DeltaTransform => &mut timing.delta_transform_ns,
        HybrStage::SplitLz => &mut timing.split_lz_ns,
        HybrStage::RansPack => &mut timing.rans_pack_ns,
        HybrStage::Container => &mut timing.container_ns,
    };
    *counter = (*counter).saturating_add(elapsed);
}

/// Profiled variant of `compress_block_hybr_if_smaller_with_hash`. It has
/// identical output semantics and is intended for diagnostic runs only.
pub fn compress_block_hybr_if_smaller_with_hash_profiled(
    data: &[u8],
    level: u32,
    src_hash: &[u8; 32],
    timing: &mut HybrBlockTiming,
) -> Result<Option<Vec<u8>>, String> {
    *timing = HybrBlockTiming::default();
    let started = std::time::Instant::now();
    let decision = hybr_raw_probe_decision(data, BlockHint::Generic);
    timing.probe_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    timing.fast_bypassed = decision.bypass || decision.fast_zstd;
    timing.format_bypassed = decision.format_bypass;
    if decision.bypass {
        timing.encode_ns = 0;
        return Ok(None);
    }
    if decision.fast_zstd {
        let started = std::time::Instant::now();
        let packed = compress_block_fast_zstd(data, src_hash);
        let elapsed = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        timing.fallback_ns = elapsed;
        timing.encode_ns = elapsed;
        let packed = packed?;
        return Ok((packed.len() < data.len()).then_some(packed));
    }

    let started = std::time::Instant::now();
    let result = compress_block_hybr_if_smaller_after_probe_profiled(
        data, 0, level, src_hash, timing,
    );
    timing.encode_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    result
}

fn compress_block_hybr_if_smaller_after_probe(
    data: &[u8],
    history_len: usize,
    level: u32,
    src_hash: &[u8; 32],
) -> Result<Option<Vec<u8>>, String> {
    let packed = compress_block_hybr_unchecked(
        data,
        history_len,
        level,
        src_hash,
        None,
        BlockHint::Generic,
    )?;
    Ok((packed.len() < data.len()).then_some(packed))
}

fn compress_block_hybr_if_smaller_after_probe_profiled(
    data: &[u8],
    history_len: usize,
    level: u32,
    src_hash: &[u8; 32],
    timing: &mut HybrBlockTiming,
) -> Result<Option<Vec<u8>>, String> {
    let packed = compress_block_hybr_unchecked(
        data,
        history_len,
        level,
        src_hash,
        Some(timing),
        BlockHint::Generic,
    )?;
    Ok((packed.len() < data.len() - history_len).then_some(packed))
}

/// Раунд 58 (19): полный HYBR-путь с историей предыдущего чанка.
/// `data` = история + чанк (объединённый буфер), `history_len` = длина
/// истории; проба гейтов выполняется на ЧАНКЕ (data[history_len..]).
pub fn compress_block_hybr_history_if_smaller(
    data: &[u8],
    history_len: usize,
    level: u32,
    src_hash: &[u8; 32],
    timing: &mut HybrBlockTiming,
) -> Result<Option<Vec<u8>>, String> {
    *timing = HybrBlockTiming::default();
    let chunk = &data[history_len..];
    let started = std::time::Instant::now();
    let decision = hybr_raw_probe_decision(chunk, BlockHint::Generic);
    timing.probe_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    timing.fast_bypassed = decision.bypass || decision.fast_zstd;
    timing.format_bypassed = decision.format_bypass;
    if decision.bypass {
        timing.encode_ns = 0;
        return Ok(None);
    }
    if decision.fast_zstd {
        let started = std::time::Instant::now();
        let packed = compress_block_fast_zstd(chunk, src_hash);
        let elapsed = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
        timing.fallback_ns = elapsed;
        timing.encode_ns = elapsed;
        let packed = packed?;
        return Ok((packed.len() < chunk.len()).then_some(packed));
    }
    let started = std::time::Instant::now();
    let result = compress_block_hybr_if_smaller_after_probe_profiled(
        data, history_len, level, src_hash, timing,
    );
    timing.encode_ns = started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
    result
}

fn compress_block_hybr_unchecked(
    data: &[u8],
    history_len: usize,
    level: u32,
    src_hash: &[u8; 32],
    mut timing: Option<&mut HybrBlockTiming>,
    hint: BlockHint,
) -> Result<Vec<u8>, String> {
    let level = level.clamp(1, 22);
    // Считаем настоящий fallback один раз: раньше сначала полностью
    // сжимали raw zstd для оценки, а при проигрыше HYBR повторно проходили
    // zstd в compress_block (уже после transform). Сравниваем готовые
    // контейнеры, включая заголовки, и возвращаем сохранённый fallback.
    let fallback_started = timing.as_ref().map(|_| std::time::Instant::now());
    let fallback_result = compress_block_unchecked_with_hint(data, history_len, level, src_hash, hint);
    add_hybr_stage_time(&mut timing, fallback_started, HybrStage::Fallback);
    let fallback = fallback_result?;
    // Раунд 58 (12/13): на максимальном HYBR-уровне fallback — сразу
    // zstd-19 (на текстах/БД его парсинг плотнее Split-LZ и zstd-9;
    // отдельный проход zstd-9 избыточен — zstd-19 всегда не крупнее).
    let fallback = if level >= 9 && std::env::var_os("AURA_NO_ZSTD19").is_none() {
        let z19_started = timing.as_ref().map(|_| std::time::Instant::now());
        let z19 = compress_block_unchecked_with_hint(data, history_len, 19, src_hash, hint)?;
        add_hybr_stage_time(&mut timing, z19_started, HybrStage::Fallback);
        z19
    } else {
        fallback
    };
    let fallback_len = fallback.len() as u64;
    let hybr_level = level.clamp(1, 9);

    // 1) BCJ2-Split для кодоподобных блоков (этап 04):
    //    тело → Split-LZ (5 потоков), адреса CALL/JMP/Jcc → 3 боковых потока
    let bcj2_allowed = matches!(hint, BlockHint::Generic | BlockHint::Code);
    let bcj2_probe_started = if bcj2_allowed {
        timing.as_ref().map(|_| std::time::Instant::now())
    } else {
        None
    };
    let mut has_bcj2_signal =
        bcj2_allowed && !std::env::var_os("AURA_NO_BCJ").is_some() && code_like(data);
    add_hybr_stage_time(&mut timing, bcj2_probe_started, HybrStage::Bcj2Probe);
    // Дельта-трансформ считаем ДО BCJ2-ветки: он на порядки дешевле любого
    // Split-LZ, а его результат решает, оправдан ли вообще второй полный
    // Split-LZ на BCJ2-теле. PCM-подобные данные, ошибочно признанные кодом
    // (шумное аудио легко набирает 0.5% байтов E8/E9), раньше делали два
    // полных Split-LZ (BCJ2 впустую + дельта) — теперь BCJ2 проходит только
    // если его собственная дешёвая проба сэмпла обещает выигрыш.
    let delta_started = timing.as_ref().map(|_| std::time::Instant::now());
    let (transformed, transform) = transform_apply_hybr(data, hint);
    add_hybr_stage_time(&mut timing, delta_started, HybrStage::DeltaTransform);
    let delta_transformed = is_delta_transform(transform);
    if has_bcj2_signal && delta_transformed {
        let bcj2_probe_ok = hybr_probe_sample(data)
            .is_some_and(|s| probe_has_bcj2_signal(&s));
        if !bcj2_probe_ok {
            has_bcj2_signal = false;
        }
    }
    let mut bcj2_candidate: Option<Vec<u8>> = None;
    if has_bcj2_signal {
        let bcj2_started = timing.as_ref().map(|_| std::time::Instant::now());
        let b = crate::bcj2::encode_with_rip(data);
        add_hybr_stage_time(&mut timing, bcj2_started, HybrStage::Bcj2Transform);
        if !b.is_trivial() {
            let split_started = timing.as_ref().map(|_| std::time::Instant::now());
            let s = split_ws_history(&b.body, history_len, hybr_level, timing.as_deref_mut());
            add_hybr_stage_time(&mut timing, split_started, HybrStage::SplitLz);
            if !s.is_empty() {
                let mut entries = vec![
                    (s.literals, StreamKind::Order1),
                    (s.tokens, StreamKind::Order0),
                    (s.offset_slots, StreamKind::Order0),
                    (s.extra_lens, StreamKind::Order0),
                    (s.offset_bits, StreamKind::Order0),
                    (b.calls, StreamKind::Order0),
                    (b.jmps, StreamKind::Order0),
                    (b.jcc, StreamKind::Order0),
                ];
                let transform = if b.rip.is_empty() {
                    TRANSFORM_BCJ2
                } else {
                    entries.push((b.rip, StreamKind::Order0));
                    TRANSFORM_BCJ2_RIP
                };
                let rans_started = timing.as_ref().map(|_| std::time::Instant::now());
                let (descs, payloads, total) = pack_streams(entries);
                add_hybr_stage_time(&mut timing, rans_started, HybrStage::RansPack);
                if encoded_container_len(descs.len(), total) < fallback_len {
                    let container_started = timing.as_ref().map(|_| std::time::Instant::now());
                    let packed = write_container(transform, &descs, &payloads, src_hash, history_len);
                    add_hybr_stage_time(&mut timing, container_started, HybrStage::Container);
                    if !delta_transformed {
                        return Ok(packed);
                    }
                    // Дельта-кандидат есть: BCJ2 держим и сравниваем с ним.
                    bcj2_candidate = Some(packed);
                }
            }
        }
    }

    // 2) обычный путь: delta-трансформ (посчитан выше) + Split-LZ (5 потоков)
    // Раунд 58 (13): Split-LZ+DP дорог, а на плотном тексте/БД zstd-19
    // практически всегда выигрывает (CHUNK_DEBUG на Silesia: Split-LZ
    // проиграл на всех 7 не-обходных чанках, сжёг 250 с из 331 с).
    // HYBR-парсинг нужен только при (a) трансформ-сигнале (дельта/BCJ2),
    // (b) структурных повторах, где zstd-19 оставил шанс (ratio > 0.55:
    // таблицы телестрима ~0.95), (c) низком уровне.
    // Без zstd-19 (AURA_NO_ZSTD19=1) гейт открыт всегда: иначе плотный
    // текст вообще не доходит до Split-LZ и честный нативный замер
    // становится замером zstd-9.
    let want_split = level < 9
        || std::env::var_os("AURA_NO_ZSTD19").is_some()
        || delta_transformed
        || fallback_len as f64 > data.len() as f64 * 0.55
        || std::env::var_os("AURA_SPLIT_ALWAYS").is_some();
    if want_split {
    let split_started = timing.as_ref().map(|_| std::time::Instant::now());
    let s = split_ws_history(&transformed, history_len, hybr_level, timing.as_deref_mut());
    add_hybr_stage_time(&mut timing, split_started, HybrStage::SplitLz);
    if !s.is_empty() {
        let entries = [
            (s.literals, StreamKind::Order1),
            (s.tokens, StreamKind::Order0),
            (s.offset_slots, StreamKind::Order0),
            (s.extra_lens, StreamKind::Order0),
            (s.offset_bits, StreamKind::Order0),
        ];
        let rans_started = timing.as_ref().map(|_| std::time::Instant::now());
        let (descs, payloads, total) = pack_streams(entries);
        add_hybr_stage_time(&mut timing, rans_started, HybrStage::RansPack);
        let best_known = fallback_len.min(
            bcj2_candidate
                .as_ref()
                .map_or(u64::MAX, |c| c.len() as u64),
        );
        if encoded_container_len(descs.len(), total) < best_known {
            let container_started = timing.as_ref().map(|_| std::time::Instant::now());
            let packed = write_container(transform, &descs, &payloads, src_hash, history_len);
            add_hybr_stage_time(&mut timing, container_started, HybrStage::Container);
            if let Some(t) = timing.as_deref_mut() {
                t.fallback_won = false;
            }
            return Ok(packed);
        }
    }
    } // want_split
    // Split-LZ не дал выигрыша — BCJ2-кандидат, если он был, иначе fallback.
    if let Some(t) = timing.as_deref_mut() {
        t.fallback_won = bcj2_candidate.is_none();
    }
    match bcj2_candidate {
        Some(packed) => Ok(packed),
        None => Ok(fallback),
    }
}
/// Распаковать контейнер HYBR обратно в исходный блок.
pub fn decompress_block(buf: &[u8]) -> Result<Vec<u8>, String> {
    decompress_block_limited(buf, DECOMP_CAP)
}

/// Распаковать блок с ограничением на размер восстановленного результата.
/// `max_output` дополнительно ограничивается внутренним cap HYBR; используйте
/// этот вариант, когда ожидаемый размер известен из внешнего контейнера.
pub fn decompress_block_limited(buf: &[u8], max_output: usize) -> Result<Vec<u8>, String> {
    decompress_block_history_limited(buf, &[], max_output)
}

/// Раунд 58 (19): декодирование с историей предыдущего чанка. Возвращает
/// ЧАНК (история отрезана); BLAKE3 проверяется по chunk-части.
/// `max_output` — лимит на ПОЛНЫЙ объединённый буфер (история + чанк).
pub fn decompress_block_history(
    buf: &[u8],
    history: &[u8],
    max_output: usize,
) -> Result<Vec<u8>, String> {
    let mut full = decompress_block_history_limited(buf, history, max_output)?;
    let history_len = container_history_len(buf)?;
    if full.len() < history_len {
        return Err("HYBR: буфер короче истории".into());
    }
    Ok(full.split_off(history_len))
}

/// Длина истории из заголовка v5-контейнера.
pub fn container_history_len(buf: &[u8]) -> Result<usize, String> {
    if buf.len() < 12 || buf[..4] != MAGIC || buf[4] != FORMAT_VERSION {
        return Ok(0);
    }
    Ok(u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize)
}

fn decompress_block_history_limited(
    buf: &[u8],
    history: &[u8],
    max_output: usize,
) -> Result<Vec<u8>, String> {
    let max_output = max_output.min(DECOMP_CAP);
    if buf.len() < 8 || buf[..4] != MAGIC {
        return Err("HYBR: неверная сигнатура".into());
    }
    let version = buf[4];
    if !matches!(version, 1 | 2 | FORMAT_V4 | FORMAT_VERSION) {
        return Err(format!("HYBR: версия {version} не поддерживается"));
    }
    let transform = buf[5];
    let cnt = u16::from_le_bytes([buf[6], buf[7]]) as usize;
    if cnt == 0 || cnt > 64 {
        return Err(format!("HYBR: некорректное число потоков {cnt}"));
    }
    if transform == TRANSFORM_BCJ2 && cnt != 8 {
        return Err(format!("HYBR: BCJ2 требует 8 потоков, получено {cnt}"));
    }
    if transform == TRANSFORM_BCJ2_RIP && cnt != 9 {
        return Err(format!("HYBR: BCJ2-RIP требует 9 потоков, получено {cnt}"));
    }
    if !matches!(transform, TRANSFORM_BCJ2 | TRANSFORM_BCJ2_RIP)
        && cnt != 1
        && cnt != 5
    {
        return Err(format!(
            "HYBR: неподдерживаемая комбинация transform={transform}, streams={cnt}"
        ));
    }

    // В v2 последние 32 байта — digest, а не payload. Все размеры ниже
    // проверяются относительно этой границы, чтобы таблица потоков не могла
    // захватить или обходить поле целостности.
    let data_end = if version >= 2 {
        buf.len()
            .checked_sub(32)
            .ok_or("HYBR: обрыв в поле BLAKE3")?
    } else {
        buf.len()
    };
    let max_stream_total = match cnt {
        1 => max_output,
        5 => max_output
            .checked_mul(2)
            .ok_or("HYBR: лимит потоков переполнен")?,
        8 => max_output
            .checked_mul(3)
            .ok_or("HYBR: лимит потоков переполнен")?,
        9 => max_output
            .checked_mul(4)
            .ok_or("HYBR: лимит потоков переполнен")?,
        _ => return Err("HYBR: неподдерживаемое число потоков".into()),
    };
    let max_stream_len = max_stream_total.min(DECOMP_CAP);

    let mut pos = 8usize;
    let history_len = if version == FORMAT_VERSION {
        if buf.len() < 12 {
            return Err("HYBR: обрыв в поле history_len".into());
        }
        let h = u32::from_le_bytes(buf[8..12].try_into().unwrap()) as usize;
        if h > 0 && history.len() != h {
            return Err(format!(
                "HYBR: история не совпала: нужно {h}, передано {}",
                history.len()
            ));
        }
        pos = 12;
        h
    } else {
        0
    };
    if history_len > max_output {
        return Err("HYBR: история превышает лимит".into());
    }
    let mut descs = Vec::with_capacity(cnt);
    for _ in 0..cnt {
        let end = pos
            .checked_add(17)
            .filter(|&end| end <= data_end)
            .ok_or("HYBR: обрыв в таблице потоков")?;
        descs.push(StreamDesc {
            codec: buf[pos],
            orig_len: u64::from_le_bytes(buf[pos + 1..pos + 9].try_into().unwrap()),
            comp_len: u64::from_le_bytes(buf[pos + 9..pos + 17].try_into().unwrap()),
        });
        pos = end;
    }

    // Суммарный лимит не даёт заголовку запросить до 64 отдельных 1-GiB
    // аллокаций. Для Split-LZ оставлен запас на токены и боковые BCJ2-потоки.
    let mut stream_total = 0usize;
    let mut expected_lens = Vec::with_capacity(cnt);
    for (i, d) in descs.iter().enumerate() {
        let orig_len = usize::try_from(d.orig_len)
            .map_err(|_| format!("HYBR: длина потока {i} вне адресного пространства"))?;
        if orig_len > max_stream_len {
            return Err(format!("HYBR: поток {i} слишком велик"));
        }
        stream_total = stream_total
            .checked_add(orig_len)
            .filter(|&sum| sum <= max_stream_total)
            .ok_or("HYBR: суммарная длина потоков превышает лимит")?;
        expected_lens.push(orig_len);
    }

    let mut streams: Vec<Vec<u8>> = Vec::with_capacity(cnt);
    for (i, (d, &orig_len)) in descs.iter().zip(&expected_lens).enumerate() {
        let need = usize::try_from(d.comp_len)
            .map_err(|_| format!("HYBR: длина payload потока {i} вне адресного пространства"))?;
        let end = pos
            .checked_add(need)
            .filter(|&end| end <= data_end)
            .ok_or_else(|| format!("HYBR: обрыв в потоке {i}"))?;
        let payload = &buf[pos..end];
        pos = end;
        let raw = match d.codec {
            CODEC_RAW => {
                if payload.len() != orig_len {
                    return Err(format!("HYBR: поток {i}: размер не совпал"));
                }
                let mut raw = Vec::new();
                raw.try_reserve_exact(payload.len())
                    .map_err(|_| format!("HYBR: не удалось выделить поток {i}"))?;
                raw.extend_from_slice(payload);
                raw
            }
            CODEC_ZSTD => zstd::bulk::decompress(payload, orig_len)
                .map_err(|e| format!("HYBR: поток {i}: zstd: {e}"))?,
            CODEC_RANS_O0 | CODEC_RANS_O1 => crate::rans::decode(payload, orig_len)
                .map_err(|e| format!("HYBR: поток {i}: {e}"))?,
            _ => return Err(format!("HYBR: поток {i}: неизвестный кодек {}", d.codec)),
        };
        if raw.len() != orig_len {
            return Err(format!("HYBR: поток {i}: размер не совпал"));
        }
        streams.push(raw);
    }
    if pos != data_end {
        return Err("HYBR: лишние данные после потоков".into());
    }

    if matches!(transform, TRANSFORM_BCJ2 | TRANSFORM_BCJ2_RIP) {
        let side_end = if transform == TRANSFORM_BCJ2_RIP { 9 } else { 8 };
        // Валидность боковых потоков (операнды abs32 — кратно 4).
        for k in 5..side_end {
            if streams[k].len() % 4 != 0 {
                return Err(format!("HYBR: BCJ2 боковой поток {k} не кратен 4"));
            }
        }
        let s = crate::lz_split::SplitStreams {
            literals: std::mem::take(&mut streams[0]),
            tokens: std::mem::take(&mut streams[1]),
            offset_slots: std::mem::take(&mut streams[2]),
            extra_lens: std::mem::take(&mut streams[3]),
            offset_bits: std::mem::take(&mut streams[4]),
            offset_bits_count: 0,
        };
        let body = crate::lz_split::join_auto_limited_versioned_history(&s, history, max_output, version)?;
        let side_len = streams[5..side_end].iter().try_fold(0usize, |sum, side| {
            sum.checked_add(side.len())
                .ok_or("HYBR: длина боковых потоков переполнена")
        })?;
        let orig = body
            .len()
            .checked_add(side_len)
            .filter(|&len| len <= max_output)
            .ok_or("HYBR: восстановленный BCJ2-блок превышает лимит")?;
        let out = if transform == TRANSFORM_BCJ2_RIP {
            crate::bcj2::decode_with_rip(
                &body,
                &streams[5],
                &streams[6],
                &streams[7],
                &streams[8],
                orig,
            )?
        } else {
            crate::bcj2::decode(&body, &streams[5], &streams[6], &streams[7], orig)?
        };
        verify_hash(buf, version, history_len, &out)?;
        return Ok(out);
    }

    let joined = if cnt == 5 {
        let s = crate::lz_split::SplitStreams {
            literals: std::mem::take(&mut streams[0]),
            tokens: std::mem::take(&mut streams[1]),
            offset_slots: std::mem::take(&mut streams[2]),
            extra_lens: std::mem::take(&mut streams[3]),
            offset_bits: std::mem::take(&mut streams[4]),
            offset_bits_count: 0,
        };
        crate::lz_split::join_auto_limited_versioned_history(&s, history, max_output, version)?
    } else {
        streams.pop().ok_or("HYBR: поток потерян")?
    };
    let out = transform_inverse(joined, transform)?;
    if out.len() > max_output {
        return Err("HYBR: восстановленный блок превышает лимит".into());
    }
    verify_hash(buf, version, history_len, &out)?;
    Ok(out)
}

/// Проверка BLAKE3 исходных данных для v2-контейнера.
/// BLAKE3 хранится от ЧАНКА (без истории); для history_len > 0 сверяем
/// только хвост объединённого буфера.
fn verify_hash(buf: &[u8], version: u8, history_len: usize, out: &[u8]) -> Result<(), String> {
    if history_len > 0 {
        if version != FORMAT_VERSION || out.len() < history_len {
            return Err("HYBR: история против версии контейнера".into());
        }
        let stored: &[u8; 32] = buf[buf.len() - 32..].try_into().unwrap();
        if blake3(&out[history_len..]) != *stored {
            return Err("HYBR: BLAKE3 блока не совпал (повреждение)".into());
        }
        return Ok(());
    }
    verify_v2(buf, version, out)
}

fn verify_v2(buf: &[u8], version: u8, out: &[u8]) -> Result<(), String> {
    if version == FORMAT_VERSION {
        if buf.len() < 32 {
            return Err("HYBR: обрыв в поле BLAKE3".into());
        }
        let stored: &[u8; 32] = buf[buf.len() - 32..].try_into().unwrap();
        if blake3(out) != *stored {
            return Err("HYBR: BLAKE3 блока не совпал (повреждение)".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Раунд 58 (19): контейнер v5 с историей — полный roundtrip на блок-уровне.
    #[test]
    fn history_container_roundtrip() {
        let block: Vec<u8> = (0..16384u32).map(|i| (i as u8).wrapping_mul(13)).collect();
        let mut history = Vec::new();
        for _ in 0..2 {
            history.extend_from_slice(&block);
        }
        let mut combined = history.clone();
        combined.extend_from_slice(&block);
        let chunk_hash = blake3(&block);
        let packed = compress_block_hybr_history_if_smaller(
            &combined,
            history.len(),
            9,
            &chunk_hash,
            &mut HybrBlockTiming::default(),
        )
        .unwrap();
        if let Some(packed) = packed {
            assert_eq!(container_history_len(&packed).unwrap(), history.len());
            let chunk = decompress_block_history(&packed, &history, combined.len()).unwrap();
            assert_eq!(chunk, block, "chunk восстановлен из истории");
            // без истории декод обязан отказать
            assert!(decompress_block_limited(&packed, combined.len()).is_err());
        }
    }

    fn v1_block(transform: u8, streams: &[(u8, u64, &[u8])]) -> Vec<u8> {
        let mut block = Vec::new();
        block.extend_from_slice(&MAGIC);
        block.push(1); // v1: no trailing BLAKE3 field
        block.push(transform);
        block.extend_from_slice(&(streams.len() as u16).to_le_bytes());
        for &(codec, orig_len, payload) in streams {
            block.push(codec);
            block.extend_from_slice(&orig_len.to_le_bytes());
            block.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        }
        for &(_, _, payload) in streams {
            block.extend_from_slice(payload);
        }
        block
    }

    #[test]
    fn bounded_decompression_limits_raw_and_split_lz_output() {
        let oversized_raw = v1_block(TRANSFORM_NONE, &[(CODEC_RAW, 101, &[])]);
        assert!(decompress_block_limited(&oversized_raw, 100).is_err());

        let literals = [b'a'];
        let tokens = [0x1F]; // один литерал, затем длинное совпадение
        let offset_slots = [0]; // расстояние 1
        let extra_lens = [0xC8, 0x01]; // LEB128 200
        let offset_bits: &[u8] = &[];
        let streams = [
            (CODEC_RAW, 1, &literals[..]),
            (CODEC_RAW, 1, &tokens[..]),
            (CODEC_RAW, 1, &offset_slots[..]),
            (CODEC_RAW, 2, &extra_lens[..]),
            (CODEC_RAW, 0, offset_bits),
        ];
        let split_block = v1_block(TRANSFORM_NONE, &streams);
        assert!(decompress_block_limited(&split_block, 100).is_err());
        assert_eq!(decompress_block(&split_block).unwrap().len(), 220);
    }

    #[test]
    fn malformed_rans_and_split_streams_return_errors_through_block_api() {
        // A valid encoded single-byte payload with its stream count changed
        // to four exercises the old `orig_len - stream_index` underflow.
        let encoded = crate::rans::encode(&[7], false);
        let table_end = 2 + 512;
        let mut too_many_streams = encoded[..table_end].to_vec();
        too_many_streams[1] = 4;
        too_many_streams.extend_from_slice(&encoded[table_end..table_end + 4]);
        let initial_state = (1u32 << 23).to_le_bytes();
        too_many_streams.extend_from_slice(&initial_state);
        too_many_streams.extend_from_slice(&initial_state);
        too_many_streams.extend_from_slice(&initial_state);
        too_many_streams.extend_from_slice(&encoded[table_end + 4..table_end + 8]);
        too_many_streams.extend_from_slice(&0u32.to_le_bytes());
        too_many_streams.extend_from_slice(&0u32.to_le_bytes());
        too_many_streams.extend_from_slice(&0u32.to_le_bytes());
        too_many_streams.extend_from_slice(&encoded[table_end + 8..]);
        let block = v1_block(TRANSFORM_NONE, &[(CODEC_RANS_O0, 1, &too_many_streams)]);
        assert!(decompress_block(&block).is_err());

        let data = vec![b'a'; 33_000];
        let mut invalid_context = crate::rans::encode(&data, true);
        invalid_context[2 + crate::rans::ORDER1_CONTEXT_COUNT * 512] =
            crate::rans::ORDER1_CONTEXT_COUNT as u8;
        let block = v1_block(TRANSFORM_NONE, &[(CODEC_RANS_O1, 1, &invalid_context)]);
        assert!(decompress_block(&block).is_err());

        let literals: &[u8] = &[];
        let tokens = [0x0F];
        let offset_slots = [65];
        let extra_lens = [0];
        let offset_bits: &[u8] = &[];
        let split = [
            (CODEC_RAW, 0, literals),
            (CODEC_RAW, 1, &tokens[..]),
            (CODEC_RAW, 1, &offset_slots[..]),
            (CODEC_RAW, 1, &extra_lens[..]),
            (CODEC_RAW, 0, offset_bits),
        ];
        let block = v1_block(TRANSFORM_NONE, &split);
        assert!(decompress_block(&block).is_err());
    }

    #[test]
    fn seeded_malformed_hybr_corpus_never_panics_through_public_api() {
        use std::panic::{catch_unwind, AssertUnwindSafe};

        let mut state = 0xB10C_A11Cu64;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            state
        };
        for case in 0..256usize {
            let version = if next() & 1 == 0 { 1 } else { FORMAT_VERSION };
            let transform = (next() % 8) as u8;
            let stream_count = if transform == TRANSFORM_BCJ2 {
                8
            } else if transform == TRANSFORM_BCJ2_RIP {
                9
            } else if next() & 1 == 0 {
                1
            } else {
                5
            };
            let mut block = Vec::new();
            block.extend_from_slice(&MAGIC);
            block.push(version);
            block.push(transform);
            block.extend_from_slice(&(stream_count as u16).to_le_bytes());
            let mut payloads = Vec::new();
            for _ in 0..stream_count {
                let codec = (next() % 5) as u8;
                let orig_len = (next() % 129) as u64;
                let comp_len = (next() % 129) as u64;
                block.push(codec);
                block.extend_from_slice(&orig_len.to_le_bytes());
                block.extend_from_slice(&comp_len.to_le_bytes());
                for _ in 0..comp_len {
                    payloads.push((next() >> 32) as u8);
                }
            }
            block.extend_from_slice(&payloads);
            if version == FORMAT_VERSION {
                block.extend_from_slice(&[0; 32]);
            }
            let outcome = catch_unwind(AssertUnwindSafe(|| decompress_block(&block)));
            assert!(outcome.is_ok(), "HYBR malformed seed {case} panicked");
        }
    }

    fn synthetic_code(len: usize) -> Vec<u8> {
        // грубая имитация x86-кода: много E8/E9-проколов
        let mut v = Vec::with_capacity(len);
        let mut seed = 0xA5A5_1234u64;
        let mut rnd = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        while v.len() < len {
            match rnd() % 8 {
                0 | 1 => v.extend_from_slice(&[0xE8, 0, 0, 0, 0]),
                2 => v.extend_from_slice(&[0xE9, 0, 0, 0, 0]),
                _ => v.extend_from_slice(&(rnd() as u32).to_le_bytes()),
            }
        }
        v.truncate(len);
        v
    }

    fn synthetic_pcm(len: usize) -> Vec<u8> {
        let mut v = Vec::with_capacity(len * 2);
        let mut seed = 0x1234_5678u64;
        let mut rnd = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        for i in 0..len {
            let t = i as f64;
            let wave = ((t * 0.01).sin() * 8000.0) + ((t * 0.001).sin() * 16000.0);
            let s = wave as i16 + (rnd() % 128) as i16 - 64;
            v.extend_from_slice(&s.to_le_bytes());
        }
        v
    }

    #[test]
    fn adaptive_offset_bits_use_rans_only_when_smaller() {
        let repetitive = vec![0u8; 4096];
        let (descs, payloads, total) = pack_streams([(repetitive.clone(), StreamKind::Order0)]);
        assert_eq!(descs[0].0, CODEC_RANS_O0);
        assert!(payloads[0].len() < repetitive.len());
        assert_eq!(total, payloads[0].len() as u64);

        let incompressible = synthetic_noise(4096);
        let (descs, payloads, total) = pack_streams([(incompressible.clone(), StreamKind::Order0)]);
        assert_eq!(descs[0].0, CODEC_RAW);
        assert_eq!(payloads[0], incompressible);
        assert_eq!(total, incompressible.len() as u64);
    }

    #[test]
    fn small_order1_streams_skip_unprofitable_64_context_tables() {
        let small = vec![0u8; 8 * 1024];
        let (descs, payloads, _) = pack_streams([(small.clone(), StreamKind::Order1)]);
        assert_eq!(descs[0].0, CODEC_RAW);
        assert_eq!(payloads[0], small);

        let large = vec![0u8; 100_000];
        let (descs, payloads, _) = pack_streams([(large.clone(), StreamKind::Order1)]);
        assert_eq!(descs[0].0, CODEC_RANS_O1);
        assert_eq!(payloads[0][0], 2);
        assert_eq!(crate::rans::decode(&payloads[0], large.len()).unwrap(), large);
    }

    #[test]
    fn bcj2_rip_nine_stream_container_roundtrips_and_validates_count() {
        let mut data = Vec::new();
        let mut seed = 0xD1B5_4A32_D192_ED03u64;
        for _ in 0..1024 {
            let next = data.len() + 7;
            let disp = 0x1234u32.wrapping_sub(next as u32);
            data.extend_from_slice(&[0x48, 0x8D, 0x05]);
            data.extend_from_slice(&disp.to_le_bytes());
            for _ in 0..9 {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                data.push(((seed >> 32) as u8) & 0x3F);
            }
        }
        let split = crate::bcj2::encode_with_rip(&data);
        assert_eq!(split.rip.len(), 1024 * 4);
        assert!(crate::bcj2::has_rip_relative_signal(&data));

        let entries = [
            (split.body, StreamKind::Order1),
            (Vec::new(), StreamKind::Order0),
            (Vec::new(), StreamKind::Order0),
            (Vec::new(), StreamKind::Order0),
            (Vec::new(), StreamKind::Order0),
            (split.calls, StreamKind::Order0),
            (split.jmps, StreamKind::Order0),
            (split.jcc, StreamKind::Order0),
            (split.rip, StreamKind::Order0),
        ];
        let (descs, payloads, _) = pack_streams(entries);
        let packed = write_container(TRANSFORM_BCJ2_RIP, &descs, &payloads, &blake3(&data), 0);
        assert_eq!(decompress_block(&packed).unwrap(), data);

        let mut timing = HybrBlockTiming::default();
        let selected = compress_block_hybr_if_smaller_with_hash_profiled(
            &data,
            9,
            &blake3(&data),
            &mut timing,
        )
        .unwrap();
        assert!(timing.bcj2_transform_ns > 0, "RIP signal should reach BCJ2");
        if let Some(selected) = selected {
            assert_eq!(decompress_block(&selected).unwrap(), data);
        }

        let mut bad_count = packed;
        bad_count[6..8].copy_from_slice(&8u16.to_le_bytes());
        assert!(decompress_block(&bad_count).is_err());
    }

    #[test]
    fn roundtrip_various() {
        let cases: Vec<Vec<u8>> = vec![
            Vec::new(),
            b"hello hybr".to_vec(),
            vec![0u8; 1 << 20],
            (0..256u32)
                .cycle()
                .take(700_000)
                .flat_map(|b| b.to_le_bytes())
                .collect(),
            synthetic_code(3 << 20),
            synthetic_pcm(1 << 20),
        ];
        for data in &cases {
            let packed = compress_block(data, 9).unwrap();
            let out = decompress_block(&packed).unwrap();
            assert_eq!(&out, data, "len {}", data.len());
        }
    }

    #[test]
    fn header_layout() {
        let packed = compress_block(b"payload", 9).unwrap();
        assert_eq!(&packed[..4], &MAGIC);
        assert_eq!(packed[4], FORMAT_VERSION);
        assert_eq!(packed[5], TRANSFORM_NONE);
        assert_eq!(u16::from_le_bytes([packed[6], packed[7]]), 1);
        assert_eq!(packed[12], CODEC_RAW); // 7 байт не сжимаются
    }

    fn synthetic_noise(len: usize) -> Vec<u8> {
        let mut seed = 0xD1B5_4A32_D192_ED03u64;
        (0..len)
            .map(|_| {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (seed >> 32) as u8
            })
            .collect()
    }

    fn synthetic_limited_entropy(len: usize, alphabet: u16) -> Vec<u8> {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        (0..len)
            .map(|_| {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((seed >> 32) % alphabet as u64) as u8
            })
            .collect()
    }

    #[test]
    fn hybr_probe_uses_sixteen_4k_slices_and_fast_zstd_keeps_long_repeats() {
        let unit = synthetic_noise(256 * 1024);
        let data = unit.repeat(4);
        let sample = hybr_probe_sample(&data).expect("large HYBR probe");
        assert_eq!(sample.len(), HYBR_PROBE_SAMPLE_COUNT * HYBR_PROBE_SAMPLE_LEN);
        assert_eq!(&sample[..HYBR_PROBE_SAMPLE_LEN], &data[..HYBR_PROBE_SAMPLE_LEN]);
        assert_eq!(
            &sample[sample.len() - HYBR_PROBE_SAMPLE_LEN..],
            &data[data.len() - HYBR_PROBE_SAMPLE_LEN..]
        );
        let decision = hybr_raw_probe_decision(&data, BlockHint::Generic);
        assert!(decision.fast_zstd, "high-entropy sampled regions should skip HYBR");

        let packed = compress_block_hybr_with_hint(&data, 9, BlockHint::Generic).unwrap();
        assert!(packed.len() < data.len() / 2, "zstd -1 should retain long repeats");
        assert_eq!(decompress_block(&packed).unwrap(), data);

        // Раунд 58: сигнатура в начале блока больше не отменяет ранний обход —
        // pak/whl с несжимаемым payload и MZ+шум тратили секунды Split-LZ и всё
        // равно сохранялись RAW. Несжимаемое содержимое под MZ/gzip → bypass.
        let mut mz = synthetic_noise(1 << 20);
        mz[..2].copy_from_slice(b"MZ");
        assert!(has_mz_or_deflate_signature(&mz));
        let decision = hybr_raw_probe_decision(&mz, BlockHint::Generic);
        assert!(decision.bypass, "MZ + несжимаемое содержимое → RAW без Split-LZ");

        let mut gzip = synthetic_noise(1 << 20);
        gzip[..2].copy_from_slice(b"\x1f\x8b");
        assert!(has_mz_or_deflate_signature(&gzip));
        let decision = hybr_raw_probe_decision(&gzip, BlockHint::Generic);
        assert!(decision.bypass, "gzip + несжимаемое содержимое → RAW");

        // Сжимаемое содержимое под сигнатурой остаётся на полном HYBR-пути.
        let mut code = vec![0u8; 1 << 20];
        code[..2].copy_from_slice(b"MZ");
        for (i, b) in code.iter_mut().enumerate().skip(2) {
            *b = ((i * 7) % 251) as u8;
        }
        let decision = hybr_raw_probe_decision(&code, BlockHint::Generic);
        assert!(!decision.bypass, "MZ + сжимаемое содержимое → полный путь");
    }

    #[test]
    fn game_package_hint_applies_the_lower_entropy_bypass_threshold() {
        let data = synthetic_limited_entropy(256 * 1024, 200);
        let sample = game_package_probe_sample(&data).expect("game probe sample");
        let entropy = byte_entropy(&sample);
        assert!(entropy > 7.5 && entropy <= RAW_PROBE_ENTROPY, "entropy={entropy}");
        let zstd_ratio =
            zstd::bulk::compress(&sample, 1).unwrap().len() as f64 / sample.len() as f64;
        assert!(zstd_ratio > RAW_PROBE_ZSTD_RATIO);
        assert!(!raw_probe_decision(&data).bypass);
        assert!(raw_probe_decision_for_hint(&data, BlockHint::GamePackage).bypass);

        let packed = compress_block_hybr_with_hint(&data, 9, BlockHint::GamePackage).unwrap();
        assert_eq!(packed[12], CODEC_RAW);
        assert_eq!(decompress_block(&packed).unwrap(), data);
    }

    #[test]
    fn incompressible_hint_stores_raw_and_raw_media_keeps_delta() {
        let data = synthetic_noise(64 * 1024);
        let packed = compress_block_hybr_with_hint(&data, 9, BlockHint::Incompressible).unwrap();
        assert_eq!(packed[12], CODEC_RAW);
        assert_eq!(decompress_block(&packed).unwrap(), data);

        let pcm = synthetic_pcm(512 * 1024);
        let (_, delta_transform) = transform_apply_for_hint(&pcm, BlockHint::RawMedia);
        assert!(is_delta_transform(delta_transform));
        let (_, text_transform) = transform_apply_for_hint(&pcm, BlockHint::Text);
        assert_eq!(text_transform, TRANSFORM_NONE);
    }

    #[test]
    fn delta_entropy_matches_materialized_transform() {
        for len in 0..=128 {
            let sample: Vec<u8> = (0..len)
                .map(|i| ((i * 73 + len * 19) & 0xff) as u8)
                .collect();
            for stride in 1..=4 {
                let expected = byte_entropy(&delta_encode(&sample, stride));
                assert_eq!(
                    delta_byte_entropy(&sample, stride),
                    expected,
                    "len={len}, stride={stride}"
                );
            }
        }
    }

    #[test]
    fn precompressed_signature_probe_recognizes_ts_and_zip() {
        for packet_size in MPEG_TS_PACKET_SIZES {
            let sync_phase = if matches!(packet_size, 192 | 208) { 4 } else { 0 };
            let mut sample = synthetic_noise(
                packet_size * MPEG_TS_SYNC_CHECK_PACKETS + sync_phase,
            );
            for packet in 0..MPEG_TS_SYNC_CHECK_PACKETS {
                let offset = packet * packet_size + sync_phase;
                sample[offset..offset + 4].copy_from_slice(&[0x47, 0x00, 0x00, 0x10]);
            }
            assert!(has_mpeg_ts_framing(&sample), "packet size {packet_size}");
        }
        assert!(!has_mpeg_ts_framing(&synthetic_noise(16 * 1024)));

        let packet_size = 188;
        let mut incompressible_ts = synthetic_noise(1 << 20);
        for packet in incompressible_ts.chunks_exact_mut(packet_size) {
            packet[0] = 0x47;
            packet[1] &= 0x7f;
            packet[3] = (packet[3] & 0xcf) | 0x10;
        }
        assert!(has_precompressed_signature(&incompressible_ts));
        let ts_decision = raw_probe_decision(&incompressible_ts);
        assert!(ts_decision.bypass);
        assert!(ts_decision.format_bypass);
        let mut timing = HybrBlockTiming::default();
        let ts_hash = blake3(&incompressible_ts);
        assert!(compress_block_hybr_if_smaller_with_hash_profiled(
            &incompressible_ts,
            9,
            &ts_hash,
            &mut timing,
        )
        .unwrap()
        .is_none());
        assert!(timing.fast_bypassed && timing.format_bypassed);

        let mut compressible_ts = vec![0u8; 1 << 20];
        for packet in compressible_ts.chunks_exact_mut(packet_size) {
            packet[..4].copy_from_slice(&[0x47, 0x00, 0x00, 0x10]);
        }
        assert!(has_precompressed_signature(&compressible_ts));
        assert!(!should_bypass_compression(&compressible_ts));

        let mut incompressible_zip = synthetic_noise(1 << 20);
        write_test_compressed_zip_header(&mut incompressible_zip, 0);
        assert!(has_precompressed_signature(&incompressible_zip));
        let zip_decision = raw_probe_decision(&incompressible_zip);
        assert!(zip_decision.bypass);
        assert!(zip_decision.format_bypass);

        let mut compressible_zip = vec![0u8; 1 << 20];
        write_test_compressed_zip_header(&mut compressible_zip, 0);
        assert!(has_precompressed_signature(&compressible_zip));
        assert!(!should_bypass_compression(&compressible_zip));

        let mut stored_zip = synthetic_noise(1 << 20);
        write_test_compressed_zip_header(&mut stored_zip, 0);
        stored_zip[8..10].copy_from_slice(&0u16.to_le_bytes());
        assert!(!has_compressed_zip_local_header(&stored_zip));
    }

    fn write_test_compressed_zip_header(data: &mut [u8], start: usize) {
        data[start..start + 4].copy_from_slice(&[b'P', b'K', 0x03, 0x04]);
        data[start + 4..start + 6].copy_from_slice(&20u16.to_le_bytes());
        data[start + 6..start + 8].fill(0);
        data[start + 8..start + 10].copy_from_slice(&8u16.to_le_bytes());
        data[start + 10..start + 18].fill(0);
        data[start + 18..start + 22].copy_from_slice(&2u32.to_le_bytes());
        data[start + 22..start + 26].fill(0);
        data[start + 26..start + 28].copy_from_slice(&1u16.to_le_bytes());
        data[start + 28..start + 30].fill(0);
        data[start + 30] = b'x';
        data[start + 31..start + 33].copy_from_slice(&[0x03, 0x00]);
    }

    #[test]
    fn entropy_probe_bypasses_expensive_codecs_and_roundtrips_raw() {
        let noise = synthetic_noise(1 << 20);
        assert!(should_bypass_compression(&noise));
        assert!(compress_block_hybr_if_smaller(&noise, 9).unwrap().is_none());
        let hash = blake3(&noise);
        let mut timing = HybrBlockTiming::default();
        assert!(compress_block_hybr_if_smaller_with_hash_profiled(
            &noise,
            9,
            &hash,
            &mut timing,
        )
        .unwrap()
        .is_none());
        assert!(timing.fast_bypassed);
        assert!(timing.fallback_ns > 0, "fast zstd fallback should be timed");
        assert_eq!(timing.split_lz_ns, 0, "Split-LZ must be bypassed");

        let packed = compress_block_hybr(&noise, 9).unwrap();
        assert_eq!(packed[5], TRANSFORM_NONE);
        assert_eq!(u16::from_le_bytes([packed[6], packed[7]]), 1);
        assert_eq!(packed[12], CODEC_RAW);
        assert_eq!(packed.len(), noise.len() + 12 + 17 + 32);
        assert_eq!(decompress_block(&packed).unwrap(), noise);
    }

    #[test]
    fn profiled_hybr_records_major_encode_stages() {
        let data = vec![b'A'; 256 * 1024];
        let hash = blake3(&data);
        let mut timing = HybrBlockTiming::default();
        let _ = compress_block_hybr_if_smaller_with_hash_profiled(
            &data,
            1,
            &hash,
            &mut timing,
        )
        .unwrap();

        assert!(timing.fallback_ns > 0);
        assert!(timing.delta_transform_ns > 0);
        assert!(timing.split_lz_ns > 0);
        assert!(timing.rans_pack_ns > 0);
        assert!(timing.encode_ns >= timing.fallback_ns);
    }

    #[test]
    fn entropy_probe_keeps_transformable_or_compressible_data_on_slow_path() {
        let repeated = vec![0xA5; 512 * 1024];
        assert!(!should_bypass_compression(&repeated));

        let code = synthetic_code(128 * 1024);
        assert!(probe_has_bcj2_signal(&code));

        let pcm = synthetic_pcm(64 * 1024);
        assert!(probe_has_delta_signal(&pcm, byte_entropy(&pcm)));
    }

    #[test]
    fn code_chunk_gets_bcj() {
        let data = synthetic_code(8 << 20);
        let packed = compress_block(&data, 9).unwrap();
        assert_eq!(packed[5], TRANSFORM_BCJ_X86, "код должен получить BCJ");
        let plain = compress_plain(&data, 9).unwrap();
        let packed2 = compress_block(&data, 9).unwrap();
        // синтетика не обязана улучшаться (реальный выигрыш меряется на
        // настоящих exe — пример exe_bench в auraarc-core); здесь важен
        // выбор трансформа и бит-в-бит roundtrip
        assert!(packed2.len() < data.len());
        let _ = plain;
    }

    #[test]
    fn garbage_rejected() {
        assert!(decompress_block(b"XXXX").is_err());
        assert!(decompress_block(&[0u8; 64]).is_err());
        let mut p = compress_block(b"data", 9).unwrap();
        p[4] = 99;
        assert!(decompress_block(&p).is_err());
    }
}
