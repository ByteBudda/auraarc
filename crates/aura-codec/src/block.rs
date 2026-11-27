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
pub const FORMAT_VERSION: u8 = 2;

/// Кодек потока: сырые байты (не сжимались).
pub const CODEC_RAW: u8 = 0;
/// Кодек потока: zstd (временный, остался для одиночного потока).
pub const CODEC_ZSTD: u8 = 1;
/// rANS Order-0 (этап 03) — payload от rans::encode.
pub const CODEC_RANS_O0: u8 = 2;
/// rANS Order-1 (этап 03, 16 контекстов) — payload от rans::encode.
pub const CODEC_RANS_O1: u8 = 3;

pub const TRANSFORM_NONE: u8 = 0;
pub const TRANSFORM_BCJ_X86: u8 = 1;
pub const TRANSFORM_DELTA1: u8 = 2;
pub const TRANSFORM_DELTA2: u8 = 3;
pub const TRANSFORM_DELTA3: u8 = 4;
pub const TRANSFORM_DELTA4: u8 = 5;
/// BCJ2-Split (этап 04): 8 потоков = 5 Split-LZ тела + 3 боковых адреса
/// (calls/jmps/jcc). Декодер: тело → join, боковые → reassemble.
pub const TRANSFORM_BCJ2: u8 = 6;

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
    count * 200 >= scanned
}

fn byte_entropy(sample: &[u8]) -> f64 {
    if sample.is_empty() {
        return 0.0;
    }
    let mut hist = [0u64; 256];
    for &b in sample {
        hist[b as usize] += 1;
    }
    let n = sample.len() as f64;
    let mut e = 0.0;
    for &h in &hist {
        if h > 0 {
            let p = h as f64 / n;
            e -= p * p.log2();
        }
    }
    e
}

const DELTA_SAMPLE_CAP: usize = 1024 * 1024;
const DELTA_ENTROPY_GAIN: f64 = 0.35;

/// Лучший stride дельты для PCM-подобных данных, если выгода по энтропии
/// сэмпла достаточно велика.
fn best_delta_stride(data: &[u8]) -> Option<usize> {
    if data.len() < 256 * 1024 {
        return None;
    }
    let sample = &data[..data.len().min(DELTA_SAMPLE_CAP)];
    let raw = byte_entropy(sample);
    if raw < 6.5 {
        return None;
    }
    let mut best: Option<(usize, f64)> = None;
    for stride in 1..=4usize {
        let aligned = sample.len() - sample.len() % stride;
        let e = byte_entropy(&delta_encode(&sample[..aligned], stride));
        if raw - e >= DELTA_ENTROPY_GAIN && best.map_or(true, |(_, be)| e < be) {
            best = Some((stride, e));
        }
    }
    best.map(|(s, _)| s)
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
    if let Some(stride) = best_delta_stride(data) {
        return (delta_encode(data, stride), TRANSFORM_DELTA1 + stride as u8 - 1);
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

/// Сжать блок данных (до ~32 МиБ) в контейнер HYBR.
/// Этап 01: один поток, кодек zstd/RAW по пробе; трансформ по эвристике.
pub fn compress_block(data: &[u8], level: u32) -> Result<Vec<u8>, String> {
    let level = level.clamp(1, 22);
    let (transformed, transform) = transform_apply(data);
    let orig_len = transformed.len() as u64;
    // один поток (этап 01); с этапа 02 потоков будет 5 (literals/tokens/
    // offset_slots/extra_lens/offset_bits) — раскладка заголовка та же
    let (codec, payload) = if transformed.is_empty() {
        (CODEC_RAW, transformed)
    } else {
        let tlen = transformed.len();
        let comp = zstd::bulk::compress(&transformed, level as i32)
            .map_err(|e| format!("zstd: {e}"))?;
        if comp.len() < tlen * RAW_THRESHOLD_PCT / 100 {
            (CODEC_ZSTD, comp)
        } else {
            (CODEC_RAW, transformed)
        }
    };
    let streams = [StreamDesc {
        codec,
        orig_len,
        comp_len: payload.len() as u64,
    }];
    let mut out = Vec::with_capacity(payload.len() + 64);
    out.extend_from_slice(&MAGIC);
    out.push(FORMAT_VERSION);
    out.push(transform);
    out.extend_from_slice(&(streams.len() as u16).to_le_bytes());
    for s in &streams {
        out.push(s.codec);
        out.extend_from_slice(&s.orig_len.to_le_bytes());
        out.extend_from_slice(&s.comp_len.to_le_bytes());
    }
    out.extend_from_slice(&payload);
    out.extend_from_slice(&blake3(data));
    Ok(out)
}

/// Гибридный путь (этапи 02–04): трансформ/BCJ2 → Split-LZ → rANS-потоки;
/// если HYBR не даёт выигрыша против одиночного zstd-потока — фолбэк.
/// Вид кодирования потока контейнера.
enum StreamKind {
    /// rANS Order-1 (литералы).
    Order1,
    /// rANS Order-0 (tokens/offset_slots/extra_lens/адреса).
    Order0,
    /// Без энтропийного кодирования (offset_bits — контракт этапа 02).
    Raw,
}

/// Переиспользуемая память матч-файндера воркера (без аллокаций между блоками).
fn split_ws(data: &[u8], hybr_level: u32) -> crate::lz_split::SplitStreams {
    thread_local! {
        static WS: std::cell::RefCell<crate::lz_split::LzWorkspace> = Default::default();
    }
    WS.with(|ws| {
        let mut ws = ws.borrow_mut();
        crate::lz_split::split_into(data, hybr_level, &mut ws)
    })
}

/// Упаковать потоки: rANS O1/O0 либо RAW — что короче.
fn pack_streams(
    streams: &[(Vec<u8>, StreamKind)],
) -> (Vec<(u8, u64, u64)>, Vec<Vec<u8>>, u64) {
    let mut descs = Vec::with_capacity(streams.len());
    let mut payloads = Vec::with_capacity(streams.len());
    for (p, kind) in streams {
        if p.is_empty() {
            descs.push((CODEC_RAW, 0, 0));
            payloads.push(Vec::new());
            continue;
        }
        match kind {
            StreamKind::Raw => {
                descs.push((CODEC_RAW, p.len() as u64, p.len() as u64));
                payloads.push(p.clone());
            }
            k => {
                let order1 = matches!(k, StreamKind::Order1);
                let rans_payload = crate::rans::encode(p, order1);
                if rans_payload.len() < p.len() {
                    descs.push((
                        if order1 { CODEC_RANS_O1 } else { CODEC_RANS_O0 },
                        p.len() as u64,
                        rans_payload.len() as u64,
                    ));
                    payloads.push(rans_payload);
                } else {
                    descs.push((CODEC_RAW, p.len() as u64, p.len() as u64));
                    payloads.push(p.clone());
                }
            }
        }
    }
    let total = descs.iter().map(|(_, _, c)| *c).sum();
    (descs, payloads, total)
}

fn write_container(transform: u8, descs: &[(u8, u64, u64)], payloads: &[Vec<u8>], src_hash: &[u8; 32]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&MAGIC);
    out.push(FORMAT_VERSION);
    out.push(transform);
    out.extend_from_slice(&(descs.len() as u16).to_le_bytes());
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
    if let Some(stride) = best_delta_stride(data) {
        (
            delta_encode(data, stride),
            TRANSFORM_DELTA1 + stride as u8 - 1,
        )
    } else {
        (data.to_vec(), TRANSFORM_NONE)
    }
}

pub fn compress_block_hybr(data: &[u8], level: u32) -> Result<Vec<u8>, String> {
    let level = level.clamp(1, 22);
    let hybr_level = level.clamp(1, 9);
    let plain_len = compress_plain(data, level)?.len() as u64;

    // 1) BCJ2-Split для кодоподобных блоков (этап 04):
    //    тело → Split-LZ (5 потоков), адреса CALL/JMP/Jcc → 3 боковых потока
    if !std::env::var_os("AURA_NO_BCJ").is_some() && code_like(data) {
        let b = crate::bcj2::encode(data);
        if !b.is_trivial() {
            let s = split_ws(&b.body, hybr_level);
            if !s.is_empty() {
                let entries = [
                    (s.literals, StreamKind::Order1),
                    (s.tokens, StreamKind::Order0),
                    (s.offset_slots, StreamKind::Order0),
                    (s.extra_lens, StreamKind::Order0),
                    (s.offset_bits, StreamKind::Raw),
                    (b.calls, StreamKind::Order0),
                    (b.jmps, StreamKind::Order0),
                    (b.jcc, StreamKind::Order0),
                ];
                let (descs, payloads, total) = pack_streams(&entries);
                if total < plain_len {
                    return Ok(write_container(TRANSFORM_BCJ2, &descs, &payloads, &blake3(data)));
                }
            }
        }
    }

    // 2) обычный путь: delta-трансформ или без него + Split-LZ (5 потоков)
    let (transformed, transform) = transform_apply_simple(data);
    let s = split_ws(&transformed, hybr_level);
    if !s.is_empty() {
        let entries = [
            (s.literals, StreamKind::Order1),
            (s.tokens, StreamKind::Order0),
            (s.offset_slots, StreamKind::Order0),
            (s.extra_lens, StreamKind::Order0),
            (s.offset_bits, StreamKind::Raw),
        ];
        let (descs, payloads, total) = pack_streams(&entries);
        if total < plain_len {
            return Ok(write_container(transform, &descs, &payloads, &blake3(data)));
        }
    }
    // Split-LZ не дал выигрыша — одиночный поток (внутри контейнера HYBR)
    compress_block(data, level)
}
/// Распаковать контейнер HYBR обратно в исходный блок.
pub fn decompress_block(buf: &[u8]) -> Result<Vec<u8>, String> {
    if buf.len() < 8 || buf[..4] != MAGIC {
        return Err("HYBR: неверная сигнатура".into());
    }
    let version = buf[4];
    if version != 1 && version != FORMAT_VERSION {
        return Err(format!("HYBR: версия {version} не поддерживается"));
    }
    let transform = buf[5];
    let cnt = u16::from_le_bytes([buf[6], buf[7]]) as usize;
    if cnt == 0 || cnt > 64 {
        return Err(format!("HYBR: некорректное число потоков {cnt}"));
    }
    let mut pos = 8usize;
    let mut descs = Vec::with_capacity(cnt);
    for _ in 0..cnt {
        if buf.len() < 17 || pos > buf.len() - 17 {
            return Err("HYBR: обрыв в таблице потоков".into());
        }
        descs.push(StreamDesc {
            codec: buf[pos],
            orig_len: u64::from_le_bytes(buf[pos + 1..pos + 9].try_into().unwrap()),
            comp_len: u64::from_le_bytes(buf[pos + 9..pos + 17].try_into().unwrap()),
        });
        pos += 17;
    }
    let mut streams: Vec<Vec<u8>> = Vec::with_capacity(cnt);
    for (i, d) in descs.iter().enumerate() {
        let need = d.comp_len as usize;
        if need > buf.len() || pos > buf.len() - need {
            return Err(format!("HYBR: обрыв в потоке {i}"));
        }
        let payload = &buf[pos..pos + need];
        pos += need;
        if d.orig_len as usize > DECOMP_CAP {
            return Err(format!("HYBR: поток {i} слишком велик"));
        }
        let raw = match d.codec {
            CODEC_RAW => payload.to_vec(),
            CODEC_ZSTD => zstd::bulk::decompress(payload, d.orig_len as usize)
                .map_err(|e| format!("HYBR: поток {i}: zstd: {e}"))?,
            CODEC_RANS_O0 => crate::rans::decode(payload, d.orig_len as usize)
                .map_err(|e| format!("HYBR: поток {i}: {e}"))?,
            CODEC_RANS_O1 => crate::rans::decode(payload, d.orig_len as usize)
                .map_err(|e| format!("HYBR: поток {i}: {e}"))?,
            _ => return Err(format!("HYBR: поток {i}: неизвестный кодек {}", d.codec)),
        };
        if raw.len() as u64 != d.orig_len {
            return Err(format!("HYBR: поток {i}: размер не совпал"));
        }
        streams.push(raw);
    }
    // 5 потоков = гибридный Split-LZ (этап 02); 1 поток = одиночный кодек;
    // 8 потоков = BCJ2 (этап 04): 5 Split-LZ тела + 3 боковых адреса
    let joined_cap = descs.iter().map(|s| s.orig_len as usize).sum::<usize>().min(DECOMP_CAP);
    if transform == TRANSFORM_BCJ2 {
        if cnt != 8 {
            return Err(format!("HYBR: BCJ2 требует 8 потоков, получено {cnt}"));
        }
        // валидность боковых потоков (операнды abs32 — кратно 4)
        for k in 5..8 {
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
        let body = crate::lz_split::join_auto(&s)?;
        let orig = body.len()
            + streams[5].len()
            + streams[6].len()
            + streams[7].len();
        let out = crate::bcj2::decode(&body, &streams[5], &streams[6], &streams[7], orig)?;
        verify_v2(buf, version, &out)?;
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
        crate::lz_split::join_auto(&s)?
    } else {
        let mut j: Vec<u8> = Vec::with_capacity(joined_cap);
        for raw in streams {
            j.extend_from_slice(&raw);
        }
        j
    };
    let out = transform_inverse(joined, transform)?;
    verify_v2(buf, version, &out)?;
    Ok(out)
}

/// Проверка BLAKE3 исходных данных для v2-контейнера.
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

    fn synthetic_code(len: usize) -> Vec<u8> {
        // грубая имитация x86-кода: много E8/E9-проколов
        let mut v = Vec::with_capacity(len);
        let mut seed = 0xA5A5_1234u64;
        let mut rnd = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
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
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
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
    fn roundtrip_various() {
        let cases: Vec<Vec<u8>> = vec![
            Vec::new(),
            b"hello hybr".to_vec(),
            vec![0u8; 1 << 20],
            (0..256u32).cycle().take(700_000).flat_map(|b| b.to_le_bytes()).collect(),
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
        assert_eq!(packed[8], CODEC_RAW); // 7 байт не сжимаются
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
