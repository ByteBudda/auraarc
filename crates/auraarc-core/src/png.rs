//! Этап 7: precomp-PNG — перепаковка IDAT.
//!
//! При упаковке PNG-файл разбирается на чанки: всё, кроме IDAT,
//! копируется как есть, IDAT распаковывается (deflate → сырые
//! фильтрованные сканлайны). Сырые данные попадают в архив и сжимаются
//! Zstd (обычно лучше, чем deflate у PNG). При извлечении сырые данные
//! снова упаковываются deflate'ом в валидный IDAT (CRC пересчитывается).

use std::io::{Read as _, Write as _};

/// Флаг записи: содержимое — precomp-PNG блоб.
pub const PNG_CODEC: u8 = 1;

const MAGIC: &[u8; 8] = b"AURAPNG1";
const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
/// Максимальный размер PNG для precomp (большие не читаем целиком).
pub const PRECOMP_MAX: u64 = 64 * 1024 * 1024;
/// Уровень зондирующего сжатия (решение «выгодно ли»).
const PROBE_LEVEL: i32 = 5;
/// Защита от crafted-блобов.
#[cfg(not(test))]
const RAW_CAP: usize = 512 * 1024 * 1024;
/// В тестах порог меньше, чтобы проверять бомбу без 512 МиБ памяти.
#[cfg(test)]
const RAW_CAP: usize = 32 * 1024 * 1024;

const KIND_RAW: u8 = 0;
const KIND_IDAT: u8 = 1;

/// Похож ли файл на PNG (магия + разумный размер).
pub fn png_candidate(size: u64, head: Option<&[u8]>) -> bool {
    if size > PRECOMP_MAX || size < 8 + 25 {
        return false;
    }
    match head {
        Some(h) => h.starts_with(PNG_SIG),
        None => true,
    }
}

/// Данные IDAT (склеенные) + позиции остальных чанков.
struct PngScan {
    segments: Vec<(u8, Vec<u8>)>, // KIND_RAW: полный чанк; KIND_IDAT: пусто
    idat: Vec<u8>,
}

fn scan_png(png: &[u8]) -> Option<PngScan> {
    if png.len() < 8 + 12 || !png.starts_with(PNG_SIG) {
        return None;
    }
    let mut p = 8usize;
    let mut segments = Vec::new();
    let mut idat = Vec::new();
    let mut seen_iend = false;
    let mut seen_idat = false;
    while p + 8 <= png.len() {
        let len = u32::from_be_bytes(png[p..p + 4].try_into().ok()?) as usize;
        // имя чанка — ровно 4 заглавные латинские буквы (png_restore
        // собирает кандидатуру только из таких чанков)
        let ty = &png[p + 4..p + 8];
        if !ty.iter().all(|b| b.is_ascii_uppercase()) {
            return None;
        }
        let end = p.checked_add(12 + len)?;
        if end > png.len() {
            return None;
        }
        // CRC чанка (тип + данные): повреждённый PNG не перепаковываем
        let stored_crc = u32::from_be_bytes(png[end - 4..end].try_into().ok()?);
        if crate::sfx::crc32(&png[p + 4..end - 4]) != stored_crc {
            return None;
        }
        let data = &png[p + 8..p + 8 + len];
        if ty == b"IDAT" {
            // многогрупповой IDAT: png_restore вставляет ровно один IDAT,
            // такой файл не восстановился бы — не перепаковываем
            if seen_idat {
                return None;
            }
            seen_idat = true;
            idat.extend_from_slice(data);
            segments.push((KIND_IDAT, Vec::new()));
        } else {
            segments.push((KIND_RAW, png[p..end].to_vec()));
            if ty == b"IEND" {
                seen_iend = true;
            }
        }
        p = end;
    }
    if !seen_iend || idat.is_empty() {
        return None;
    }
    Some(PngScan { segments, idat })
}

/// Преобразовать PNG в precomp-блоб. None — невыгодно или не удалось.
/// Решение — по зондирующему Zstd сырых сканлайнов.
pub fn png_precomp(png: &[u8]) -> Option<Vec<u8>> {
    let scan = scan_png(png)?;
    let mut raw = Vec::new();
    {
        let d = flate2::read::ZlibDecoder::new(&scan.idat[..]);
        // decompression bomb: не разворачиваем IDAT больше RAW_CAP —
        // take читает максимум RAW_CAP+1 байт, проверка ниже по факту
        let mut limited = d.take(RAW_CAP as u64 + 1);
        limited.read_to_end(&mut raw).ok()?;
    }
    // защита: сырые сканлайны не должны быть абсурдно велики
    if raw.len() > RAW_CAP {
        return None;
    }
    // зондирующее сжатие: выгодно ли Zstd против deflate PNG
    let probe = zstd::bulk::compress(&raw, PROBE_LEVEL).ok()?;
    let seg_bytes: usize = scan
        .segments
        .iter()
        .map(|(k, v)| 5 + if *k == KIND_RAW { v.len() } else { 0 })
        .sum();
    let est = 8 + 4 + seg_bytes + 8 + probe.len();
    if est >= png.len() * 97 / 100 {
        return None;
    }

    let mut blob = Vec::with_capacity(est + raw.len());
    blob.extend_from_slice(MAGIC);
    blob.extend_from_slice(&(scan.segments.len() as u32).to_le_bytes());
    for (kind, seg) in &scan.segments {
        blob.push(*kind);
        blob.extend_from_slice(&(seg.len() as u32).to_le_bytes());
        if *kind == KIND_RAW {
            blob.extend_from_slice(seg);
        }
    }
    blob.extend_from_slice(&(raw.len() as u64).to_le_bytes());
    blob.extend_from_slice(&raw);
    Some(blob)
}

/// Восстановить PNG из precomp-блоба.
pub fn png_restore(blob: &[u8]) -> Result<Vec<u8>, String> {
    if blob.len() < 8 + 4 + 5 + 8 || &blob[..8] != MAGIC {
        return Err("Повреждённый precomp-PNG (магия)".into());
    }
    let mut p = 8usize;
    let n = u32::from_le_bytes(blob[p..p + 4].try_into().unwrap()) as usize;
    if n > 65536 {
        return Err("Повреждённый precomp-PNG (счётчик чанков)".into());
    }
    p += 4;
    let mut out = Vec::with_capacity(blob.len());
    out.extend_from_slice(PNG_SIG);
    // IDAT-сегмент — заполнитель: сырые данные лежат ПОСЛЕ всех сегментов
    let mut idat_at: Option<usize> = None;
    for _ in 0..n {
        if p + 5 > blob.len() {
            return Err("Повреждённый precomp-PNG (сегменты)".into());
        }
        let kind = blob[p];
        let len = u32::from_le_bytes(blob[p + 1..p + 5].try_into().unwrap()) as usize;
        p += 5;
        match kind {
            KIND_RAW => {
                if p + len > blob.len() {
                    return Err("Повреждённый precomp-PNG (чанк)".into());
                }
                out.extend_from_slice(&blob[p..p + len]);
                p += len;
            }
            KIND_IDAT => {
                if len != 0 || idat_at.is_some() {
                    return Err("Повреждённый precomp-PNG (IDAT)".into());
                }
                idat_at = Some(out.len());
            }
            _ => return Err("Повреждённый precomp-PNG (тип сегмента)".into()),
        }
    }
    let Some(at) = idat_at else {
        return Err("Повреждённый precomp-PNG (нет IDAT)".into());
    };
    // сырые сканлайны после сегментов
    if p + 8 > blob.len() {
        return Err("Повреждённый precomp-PNG (нет сырых данных)".into());
    }
    let raw_len = u64::from_le_bytes(blob[p..p + 8].try_into().unwrap()) as usize;
    p += 8;
    if raw_len > RAW_CAP || p + raw_len > blob.len() {
        return Err("Повреждённый precomp-PNG (сырые данные)".into());
    }
    let raw = &blob[p..p + raw_len];
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(raw)
        .map_err(|e| format!("precomp-PNG: {e}"))?;
    let idat = enc.finish().map_err(|e| format!("precomp-PNG: {e}"))?;
    let mut chunk = Vec::with_capacity(12 + idat.len());
    chunk.extend_from_slice(&(idat.len() as u32).to_be_bytes());
    chunk.extend_from_slice(b"IDAT");
    chunk.extend_from_slice(&idat);
    let crc = crate::sfx::crc32(&chunk[4..]);
    chunk.extend_from_slice(&crc.to_be_bytes());
    out.splice(at..at, chunk);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decompression_bomb_rejected() {
        // IDAT разворачивается больше RAW_CAP — precomp должен отказаться
        let bomb = vec![0u8; RAW_CAP + 1];
        let png = make_test_png(&bomb, 1024, 1024);
        assert!(
            png_precomp(&png).is_none(),
            "бомба не должна перепаковываться"
        );
    }

    #[test]
    fn multi_idat_not_recompressed() {
        // второй IDAT: png_restore вставил бы один — не перепаковываем
        let raw = vec![0u8; 64 * 64 * 3];
        let png = make_test_png(&raw, 64, 64);
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(&raw).unwrap();
        let idat = enc.finish().unwrap();
        // разрезаем IDAT на два самостоятельных чанка с корректными CRC
        let mut split = Vec::new();
        split.extend_from_slice(&png[..8]);
        let ihdr_end = 8 + 12 + 13;
        split.extend_from_slice(&png[8..ihdr_end]);
        for part in [&idat[..idat.len() / 2], &idat[idat.len() / 2..]] {
            let mut c = Vec::new();
            c.extend_from_slice(&(part.len() as u32).to_be_bytes());
            c.extend_from_slice(b"IDAT");
            c.extend_from_slice(part);
            let crc = crate::sfx::crc32(&c[4..]);
            c.extend_from_slice(&crc.to_be_bytes());
            split.extend_from_slice(&c);
        }
        split.extend_from_slice(&png[png.len() - 12..]);
        assert!(scan_png(&split).is_none(), "второй IDAT → None");
    }
}

/// Собрать минимальный валидный PNG (для тестов): сигнатура + IHDR + IDAT + IEND.
#[cfg(test)]
pub fn make_test_png(raw_scanlines: &[u8], width: u32, height: u32) -> Vec<u8> {
    use crate::sfx::crc32;
    let chunk = |ty: &[u8; 4], data: &[u8]| -> Vec<u8> {
        let mut c = Vec::with_capacity(12 + data.len());
        c.extend_from_slice(&(data.len() as u32).to_be_bytes());
        c.extend_from_slice(ty);
        c.extend_from_slice(data);
        let crc = crc32(&c[4..4 + data.len() + 4]);
        c.extend_from_slice(&crc.to_be_bytes());
        c
    };
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8 бит, RGB
    let idat = {
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        use std::io::Write as _;
        enc.write_all(raw_scanlines).unwrap();
        enc.finish().unwrap()
    };
    let mut png = Vec::new();
    png.extend_from_slice(PNG_SIG);
    png.extend_from_slice(&chunk(b"IHDR", &ihdr));
    png.extend_from_slice(&chunk(b"IDAT", &idat));
    png.extend_from_slice(&chunk(b"IEND", &[]));
    png
}
