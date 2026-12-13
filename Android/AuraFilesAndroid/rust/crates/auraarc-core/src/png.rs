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
/// Максимальный распакованный IDAT: ограничивает PNG decompression bombs.
#[cfg(not(test))]
pub const PRECOMP_RAW_MAX: usize = 64 * 1024 * 1024;
/// Тестовый предел позволяет проверить отказ без выделения 64 МиБ.
#[cfg(test)]
pub const PRECOMP_RAW_MAX: usize = 32 * 1024 * 1024;
/// IDAT raw + другие PNG chunks и компактный индекс сегментов.
pub const PRECOMP_BLOB_MAX: usize = 128 * 1024 * 1024 + 512 * 1024;
/// Уровень зондирующего сжатия (решение «выгодно ли»).
const RAW_CAP: usize = PRECOMP_RAW_MAX;

const KIND_RAW: u8 = 0;
const KIND_IDAT: u8 = 1;
/// Раунд 58 (43): аудит K-7 — хвост после IEND (0..7 байт) хранится как
/// есть, восстановление байт-в-байт.
const KIND_TRAIL: u8 = 2;
const MAX_SEGMENTS: usize = 65_536;

/// Похож ли файл на PNG (магия + разумный размер).
pub fn png_candidate(size: u64, head: Option<&[u8]>) -> bool {
    if !(8 + 25..=PRECOMP_MAX).contains(&size) {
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
        // Раунд 58 (43): аудит K-7 — ancillary-чанки (gAMA, pHYs, tEXt,
        // iCCP, tIME, bKGD…) содержат строчные буквы в имени; они и так
        // копируются как RAW, запрет не нужен. Требуем 4 ASCII-буквы.
        let ty = &png[p + 4..p + 8];
        if !ty.iter().all(|b| b.is_ascii_alphabetic()) {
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
    // Раунд 58 (43): аудит K-7 — хвост < 8 байт после IEND не отбрасываем
    if p < png.len() {
        segments.push((KIND_TRAIL, png[p..].to_vec()));
    }
    Some(PngScan { segments, idat })
}

/// Преобразовать PNG в precomp-блоб. None — невыгодно или не удалось.
/// Решение — по зондирующему Zstd сырых сканлайнов.
pub fn png_precomp(png: &[u8]) -> Option<Vec<u8>> {
    if png.len() as u64 > PRECOMP_MAX {
        return None;
    }
    let scan = scan_png(png)?;
    if scan.segments.len() > MAX_SEGMENTS {
        return None;
    }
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
    // Раунд 58 (27): проба на собственном оценщике (жадный L9 + rANS-счёт)
    // — пробы обязаны совпадать с финальным кодеком, а не с чужим.
    // Оценщик по своим потокам не включает табличные оверхеды контейнера,
    // поэтому добавляем консервативную плашку на заголовки/сегменты.
    let probe = aura_codec::lz_split::sample_coded_len(&raw) as usize;
    let seg_bytes = scan
        .segments
        .iter()
        .try_fold(0usize, |total, (kind, seg)| {
            total
                .checked_add(5)?
                .checked_add(if *kind == KIND_IDAT { 0 } else { seg.len() })
        })?;
    let est = 8usize
        .checked_add(4)?
        .checked_add(seg_bytes)?
        .checked_add(8)?
        .checked_add(probe.saturating_add(1024))?;
    if est >= png.len() * 97 / 100 {
        return None;
    }
    let blob_capacity = 8usize
        .checked_add(4)?
        .checked_add(seg_bytes)?
        .checked_add(8)?
        .checked_add(raw.len())?;
    if blob_capacity > PRECOMP_BLOB_MAX {
        return None;
    }

    let mut blob = Vec::new();
    blob.try_reserve_exact(blob_capacity).ok()?;
    blob.extend_from_slice(MAGIC);
    blob.extend_from_slice(&(scan.segments.len() as u32).to_le_bytes());
    for (kind, seg) in &scan.segments {
        blob.push(*kind);
        blob.extend_from_slice(&(seg.len() as u32).to_le_bytes());
        if *kind != KIND_IDAT {
            blob.extend_from_slice(seg);
        }
    }
    blob.extend_from_slice(&(raw.len() as u64).to_le_bytes());
    blob.extend_from_slice(&raw);
    (blob.len() <= PRECOMP_BLOB_MAX).then_some(blob)
}

/// Восстановить PNG из precomp-блоба с общим лимитом выходного размера.
pub fn png_restore(blob: &[u8]) -> Result<Vec<u8>, String> {
    png_restore_limited(blob, PRECOMP_MAX as usize)
}

pub(crate) fn png_restore_limited(blob: &[u8], max_output: usize) -> Result<Vec<u8>, String> {
    if max_output > PRECOMP_MAX as usize || max_output < PNG_SIG.len() {
        return Err("Повреждённый precomp-PNG (лимит выходного размера)".into());
    }
    if blob.len() > PRECOMP_BLOB_MAX {
        return Err("Повреждённый precomp-PNG (blob превышает лимит)".into());
    }
    if blob.len() < 8 + 4 + 5 + 8 || &blob[..8] != MAGIC {
        return Err("Повреждённый precomp-PNG (магия)".into());
    }
    let mut p = 8usize;
    let n = u32::from_le_bytes(
        blob[p..p + 4]
            .try_into()
            .map_err(|_| "Повреждённый precomp-PNG (счётчик чанков)")?,
    ) as usize;
    if n > MAX_SEGMENTS {
        return Err("Повреждённый precomp-PNG (счётчик чанков)".into());
    }
    p += 4;
    let mut out = Vec::new();
    out.try_reserve_exact(blob.len().min(max_output))
        .map_err(|_| "Повреждённый precomp-PNG (не удалось выделить PNG)")?;
    out.extend_from_slice(PNG_SIG);
    // IDAT-сегмент — заполнитель: сырые данные лежат ПОСЛЕ всех сегментов
    let mut idat_at: Option<usize> = None;
    for _ in 0..n {
        let header_end = p
            .checked_add(5)
            .filter(|&end| end <= blob.len())
            .ok_or("Повреждённый precomp-PNG (сегменты)")?;
        let kind = blob[p];
        let len = u32::from_le_bytes(
            blob[p + 1..header_end]
                .try_into()
                .map_err(|_| "Повреждённый precomp-PNG (сегменты)")?,
        ) as usize;
        p = header_end;
        match kind {
            KIND_RAW | KIND_TRAIL => {
                let segment_end = p
                    .checked_add(len)
                    .filter(|&end| end <= blob.len())
                    .ok_or("Повреждённый precomp-PNG (чанк)")?;
                let output_end = out
                    .len()
                    .checked_add(len)
                    .filter(|&end| end <= max_output)
                    .ok_or("Повреждённый precomp-PNG (выходной PNG превышает лимит)")?;
                out.try_reserve_exact(output_end - out.len())
                    .map_err(|_| "Повреждённый precomp-PNG (не удалось выделить чанк)")?;
                out.extend_from_slice(&blob[p..segment_end]);
                p = segment_end;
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
    let raw_header_end = p
        .checked_add(8)
        .filter(|&end| end <= blob.len())
        .ok_or("Повреждённый precomp-PNG (нет сырых данных)")?;
    let raw_len_u64 = u64::from_le_bytes(
        blob[p..raw_header_end]
            .try_into()
            .map_err(|_| "Повреждённый precomp-PNG (нет сырых данных)")?,
    );
    let raw_len = usize::try_from(raw_len_u64)
        .map_err(|_| "Повреждённый precomp-PNG (размер сырых данных вне адресного пространства)")?;
    p = raw_header_end;
    let raw_end = p
        .checked_add(raw_len)
        .filter(|&end| end <= blob.len())
        .ok_or("Повреждённый precomp-PNG (сырые данные)")?;
    if raw_len > RAW_CAP || raw_end != blob.len() {
        return Err("Повреждённый precomp-PNG (сырые данные)".into());
    }
    let raw = &blob[p..raw_end];
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(raw)
        .map_err(|e| format!("precomp-PNG: {e}"))?;
    let idat = enc.finish().map_err(|e| format!("precomp-PNG: {e}"))?;
    let idat_len = u32::try_from(idat.len())
        .map_err(|_| "Повреждённый precomp-PNG (IDAT превышает форматный лимит)")?;
    let chunk_capacity = 12usize
        .checked_add(idat.len())
        .ok_or("Повреждённый precomp-PNG (IDAT размер переполнен)")?;
    let mut chunk = Vec::new();
    chunk
        .try_reserve_exact(chunk_capacity)
        .map_err(|_| "Повреждённый precomp-PNG (не удалось выделить IDAT)")?;
    chunk.extend_from_slice(&idat_len.to_be_bytes());
    chunk.extend_from_slice(b"IDAT");
    chunk.extend_from_slice(&idat);
    let crc = crate::sfx::crc32(&chunk[4..]);
    chunk.extend_from_slice(&crc.to_be_bytes());
    let final_len = out
        .len()
        .checked_add(chunk.len())
        .filter(|&len| len <= max_output)
        .ok_or("Повреждённый precomp-PNG (выходной PNG превышает лимит)")?;
    out.try_reserve_exact(final_len - out.len())
        .map_err(|_| "Повреждённый precomp-PNG (не удалось выделить IDAT в PNG)")?;
    out.splice(at..at, chunk);
    Ok(out)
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
    fn precomp_blob_restores_raw_png_scanlines() {
        let mut seed = 0xA5A5_1234u64;
        let mut pattern = Vec::with_capacity(64 * 1024);
        for _ in 0..64 * 1024 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            pattern.push((seed >> 32) as u8);
        }
        let mut raw = Vec::with_capacity(pattern.len() * 4);
        for _ in 0..4 {
            raw.extend_from_slice(&pattern);
        }
        let png = make_test_png(&raw, 256, 256);
        let blob = png_precomp(&png).expect("повтор за окном deflate выгоден для precomp");
        assert!(blob.len() <= PRECOMP_BLOB_MAX);
        let restored = png_restore(&blob).expect("restore");
        assert!(png_restore_limited(&blob, restored.len() - 1).is_err());
        let restored_scan = scan_png(&restored).expect("restored PNG");
        let mut decoder = flate2::read::ZlibDecoder::new(&restored_scan.idat[..]);
        let mut decoded = Vec::new();
        decoder.read_to_end(&mut decoded).unwrap();
        assert_eq!(decoded, raw);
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

    #[test]
    fn ancillary_chunks_and_trail_roundtrip() {
        // Раунд 58 (43): аудит K-7 — ancillary-чанки и хвост после IEND
        // не мешают precomp, восстановление байт-в-байт
        let mut seed = 0x0BEE_F00Du64;
        let mut pattern = Vec::with_capacity(64 * 1024);
        for _ in 0..64 * 1024 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            pattern.push((seed >> 32) as u8);
        }
        let mut raw = Vec::with_capacity(pattern.len() * 4);
        for _ in 0..4 {
            raw.extend_from_slice(&pattern);
        }
        let png = make_test_png(&raw, 256, 256);
        let mut with_extra = png.clone();
        // вставляем tEXt после IHDR
        let text: &[u8] = b"Comment\0AuraArc audit K-7";
        let mut chunk = Vec::new();
        chunk.extend_from_slice(&(text.len() as u32).to_be_bytes());
        chunk.extend_from_slice(b"tEXt");
        chunk.extend_from_slice(text);
        let crc = crate::sfx::crc32(&chunk[4..]);
        chunk.extend_from_slice(&crc.to_be_bytes());
        let at = 8 + 12 + 13; // после IHDR
        with_extra.splice(at..at, chunk.iter().copied());
        // хвост после IEND
        with_extra.extend_from_slice(b"\x00\x01\x02\x03");
        let blob = png_precomp(&with_extra).expect("ancillary не должен блокировать precomp");
        let restored = png_restore(&blob).expect("restore");
        assert_eq!(restored, with_extra, "байт-в-байт");
    }
}
