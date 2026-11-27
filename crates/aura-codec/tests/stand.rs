//! Интеграционный тест HYSD-стенда (этапы 01/05/06.2): корпус из файлов
//! разного типа (код, PCM, текст, PNG, пустой, крупный с пересечением
//! границ блоков) → pack → verify: все BLAKE3 совпадают, порядок и размеры
//! точны, preflate-режим (PNG) распознаётся и проходит проверку.

#[cfg(test)]
mod tests {
    use aura_codec::stand::{pack_dir, pack_dir_fec, verify_file, BLOCK_TARGET};
    use std::fs;
    use std::fs::OpenOptions;
    use std::io::{Seek, SeekFrom, Write as _};
    use std::path::PathBuf;
    use std::sync::Arc;

    fn synthetic_code(len: usize) -> Vec<u8> {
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

    fn write(d: &PathBuf, rel: &str, data: &[u8]) {
        let p = d.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, data).unwrap();
    }

    fn ihdr(w: u32, h: u32) -> Vec<u8> {
        let mut d = Vec::new();
        d.extend_from_slice(&w.to_be_bytes());
        d.extend_from_slice(&h.to_be_bytes());
        d.push(8); // bit depth
        d.push(0); // grayscale
        d.push(0);
        d.push(0);
        d.push(0);
        d
    }

    fn crc_update(mut crc: u32, data: &[u8]) -> u32 {
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        crc
    }

    /// Синтетический PNG (8-битный grayscale, градиент + шум), zlib-уровень `level`.
    fn synthetic_png(level: u32) -> Vec<u8> {
        use flate2::write::ZlibEncoder;
        use flate2::Compression;
        use std::io::Write as _;
        // одинаковые строки (x % 251): zlib level 1 сжимает их плохо —
        // preflate даёт заметный выигрыш (проверено зондом)
        let (w, h) = (512u32, 512u32);
        let mut rawimg = Vec::with_capacity((w as usize + 1) * h as usize);
        for _y in 0..h {
            rawimg.push(0); // фильтр None
            for x in 0..w {
                rawimg.push((x % 251) as u8);
            }
        }
        let mut z = ZlibEncoder::new(Vec::new(), Compression::new(level));
        z.write_all(&rawimg).unwrap();
        let idat = z.finish().unwrap();

        let mut c = crc_update(0xFFFF_FFFF, b"IHDR");
        c = crc_update(c, &ihdr(w, h));
        let ihdr_crc = (c ^ 0xFFFF_FFFF).to_be_bytes();
        let mut c = crc_update(0xFFFF_FFFF, b"IDAT");
        c = crc_update(c, &idat);
        let idat_crc = (c ^ 0xFFFF_FFFF).to_be_bytes();
        let c = crc_update(0xFFFF_FFFF, b"IEND");
        let iend_crc = (c ^ 0xFFFF_FFFF).to_be_bytes();

        let mut png = Vec::new();
        png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        png.extend_from_slice(&(13u32).to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&ihdr(w, h));
        png.extend_from_slice(&ihdr_crc);
        png.extend_from_slice(&(idat.len() as u32).to_be_bytes());
        png.extend_from_slice(b"IDAT");
        png.extend_from_slice(&idat);
        png.extend_from_slice(&idat_crc);
        png.extend_from_slice(&[0, 0, 0, 0]);
        png.extend_from_slice(b"IEND");
        png.extend_from_slice(&iend_crc);
        png
    }

    #[test]
    fn stand_pack_verify_roundtrip() {
        let root = std::env::temp_dir().join("aura_hysd_test");
        let _ = fs::remove_dir_all(&root);
        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();
        let code = synthetic_code(2 << 20);
        let pcm = synthetic_pcm(2 << 20);
        let notes: Vec<u8> = "текстовые заметки проекта ".repeat(40_000).into_bytes();
        let big = synthetic_code(BLOCK_TARGET + (3 << 20));
        let expected: u64 = code.len() as u64 + pcm.len() as u64 + notes.len() as u64 + big.len() as u64;
        write(&src, "code.exe", &code);
        write(&src, "audio.wav", &pcm);
        write(&src, "notes.txt", &notes);
        write(&src, "empty.bin", b"");
        // крупный файл — пересекает границы блоков
        write(&src, "big/data.bin", &big);
        let out = root.join("corpus.hysd");

        let nop = |_: u64| {};
        let rep = pack_dir(&src, &out, 9, Arc::new(nop), true).expect("pack");
        assert_eq!(rep.files, 5);
        assert_eq!(rep.raw_bytes, expected);
        assert!(rep.blocks >= 2, "должно быть несколько блоков: {}", rep.blocks);
        let v = verify_file(&out, Arc::new(nop)).expect("verify");
        assert!(v.failed.is_empty(), "провалы: {:?}", v.failed);
        assert_eq!(v.files_ok, 5);
        assert_eq!(v.raw_bytes, rep.raw_bytes);
        let _ = fs::remove_dir_all(&root);
    }

    /// Синтетический zip (3 записи: 2 deflate + 1 stored с PK-байтами внутри).
    fn make_zip_file() -> Vec<u8> {
        use aura_codec::preflate::crc32;
        let mut file = Vec::new();
        let mut cd = Vec::new();
        let mut cd_count = 0u16;
        let mut entry = |file: &mut Vec<u8>, cd: &mut Vec<u8>, name: &[u8], method: u16, data: &[u8]| {
            let off = file.len() as u32;
            let (comp, crc, method, comp_data) = if method == 8 {
                use flate2::write::DeflateEncoder;
                use flate2::Compression;
                use std::io::Write as _;
                let mut e = DeflateEncoder::new(Vec::new(), Compression::new(1));
                e.write_all(data).unwrap();
                let c = e.finish().unwrap();
                (c.len() as u32, crc32(data), 8u16, c)
            } else {
                (data.len() as u32, crc32(data), 0u16, data.to_vec())
            };
            file.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            file.extend_from_slice(&20u16.to_le_bytes());
            file.extend_from_slice(&0u16.to_le_bytes());
            file.extend_from_slice(&method.to_le_bytes());
            file.extend_from_slice(&0u16.to_le_bytes());
            file.extend_from_slice(&0u16.to_le_bytes());
            file.extend_from_slice(&crc.to_le_bytes());
            file.extend_from_slice(&comp.to_le_bytes());
            file.extend_from_slice(&(data.len() as u32).to_le_bytes());
            file.extend_from_slice(&(name.len() as u16).to_le_bytes());
            file.extend_from_slice(&0u16.to_le_bytes());
            file.extend_from_slice(name);
            file.extend_from_slice(&comp_data);
            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&comp.to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&off.to_le_bytes());
            cd.extend_from_slice(name);
            cd_count += 1;
        };
        // данные с повтором образа 64 КиБ — за пределами окна deflate (32 КиБ):
        // deflate-9 уходит в литералы, HYBR сокращает повтор целиком
        let mut rnd_block = Vec::with_capacity(64 * 1024);
        let mut seed = 0x1234_5678u64;
        for _ in 0..64 * 1024 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            rnd_block.push((seed >> 33) as u8);
        }
        let long_data = rnd_block.repeat(6); // 384 КиБ, повтор каждые 64 КиБ
        entry(&mut file, &mut cd, b"a.bin", 8, &long_data);
        entry(&mut file, &mut cd, b"lib/payload.bin", 0, &b"PK\x03\x04 fake sig inside stored entry ".repeat(2000));
        entry(&mut file, &mut cd, b"b.bin", 8, &long_data);
        let cd_off = file.len() as u32;
        let cd_size = cd.len() as u32;
        file.extend_from_slice(&cd);
        file.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        file.extend_from_slice(&0u16.to_le_bytes());
        file.extend_from_slice(&0u16.to_le_bytes());
        file.extend_from_slice(&cd_count.to_le_bytes());
        file.extend_from_slice(&cd_count.to_le_bytes());
        file.extend_from_slice(&cd_size.to_le_bytes());
        file.extend_from_slice(&cd_off.to_le_bytes());
        file.extend_from_slice(&0u16.to_le_bytes());
        file
    }

    #[test]
    fn stand_preflate_zip() {
        let root = std::env::temp_dir().join("aura_hysd_pfzip");
        let _ = fs::remove_dir_all(&root);
        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();
        let zip = make_zip_file();
        assert!(zip.len() >= 4 * 1024);
        write(&src, "libs/app.jar", &zip);
        write(&src, "img/photo.png", &synthetic_png(1));
        let out = root.join("pfzip.hysd");
        let nop = |_: u64| {};
        let rep = pack_dir(&src, &out, 9, Arc::new(nop), true).expect("pack");
        assert_eq!(rep.pf_files, 2, "preflate не сработал: {rep:?}");
        let v = verify_file(&out, Arc::new(nop)).expect("verify");
        assert!(v.failed.is_empty(), "провалы: {:?}", v.failed);
        assert_eq!(v.files_ok, 2);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stand_dedup_duplicates() {
        let root = std::env::temp_dir().join("aura_hysd_dedup");
        let _ = fs::remove_dir_all(&root);
        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();
        let data = synthetic_code(4 << 20);
        write(&src, "a.bin", &data);
        write(&src, "b.bin", &data); // полный дубликат
        write(&src, "c.bin", &data[..3 << 20]); // частичный дубликат
        let out = root.join("dedup.hysd");
        let nop = |_: u64| {};
        let rep = pack_dir(&src, &out, 9, Arc::new(nop), true).expect("pack");
        assert!(rep.dup_chunks > 0, "дедуп не сработал: {rep:?}");
        // 12 МиБ исходных, уникальных — 4 + 1 = 5 МиБ чанков минимум
        assert!(rep.dup_bytes >= (5 << 20) as u64, "dup_bytes = {}", rep.dup_bytes);
        let v = verify_file(&out, Arc::new(nop)).expect("verify");
        assert!(v.failed.is_empty(), "провалы: {:?}", v.failed);
        assert_eq!(v.files_ok, 3);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stand_preflate_png() {
        let root = std::env::temp_dir().join("aura_hysd_pf");
        let _ = fs::remove_dir_all(&root);
        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();
        let png = synthetic_png(1);
        assert!(png.len() >= 4 * 1024, "PNG слишком мал для preflate-порога");
        write(&src, "img/photo.png", &png);
        write(&src, "notes.txt", b"not a png");
        let out = root.join("pf.hysd");
        let nop = |_: u64| {};
        let rep = pack_dir(&src, &out, 9, Arc::new(nop), true).expect("pack");
        assert_eq!(rep.pf_files, 1, "preflate не сработал: {rep:?}");
        let v = verify_file(&out, Arc::new(nop)).expect("verify");
        assert!(v.failed.is_empty(), "провалы: {:?}", v.failed);
        assert_eq!(v.files_ok, 2);
        let _ = fs::remove_dir_all(&root);
    }

    /// FEC: упаковка с чётностью, повреждение payload'а блока на диске,
    /// verify восстанавливает блок из чётности.
    #[test]
    fn stand_fec_repair() {
        let root = std::env::temp_dir().join(format!("aura_fec_{}", std::process::id()));
        let src = root.join("src");
        let out = root.join("a.hysd");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&src).unwrap();
        let data: Vec<u8> = (0..64 * 1024).map(|i| (i % 251) as u8 ^ (i >> 6) as u8).collect();
        write(&src, "blob.bin", &data);
        let nop = |_: u64| {};
        let rep = pack_dir_fec(&src, &out, 5, Arc::new(nop), true, Some(2)).expect("pack");
        assert!(rep.fec_parity > 0, "чётность не записана");
        // здоровый verify
        let v = verify_file(&out, Arc::new(nop)).expect("verify");
        assert!(v.failed.is_empty() && v.repaired_blocks == 0);
        // повреждаем payload первого блока (сразу после 4-байтового comp_len)
        let mut f = OpenOptions::new().read(true).write(true).open(&out).unwrap();
        f.seek(SeekFrom::Start(24 + 20)).unwrap();
        f.write_all(&[0xFFu8; 16]).unwrap();
        drop(f);
        // восстановление из FEC
        let v = verify_file(&out, Arc::new(nop)).expect("verify");
        assert!(v.failed.is_empty(), "провалы: {:?}", v.failed);
        assert_eq!(v.files_ok, 1);
        assert_eq!(v.repaired_blocks, 1, "блок не восстановлен");
        let _ = fs::remove_dir_all(&root);
    }

    /// HYBR v2: повреждение контейнера блока → decompress_block ошибается
    /// (BLAKE3 ловит подмену данных).
    #[test]
    fn hybr_v2_integrity() {
        use aura_codec::block::{compress_block_hybr, decompress_block};
        let data: Vec<u8> = (0..8192).map(|i| (i % 251) as u8).collect();
        let packed = compress_block_hybr(&data, 5).unwrap();
        assert!(decompress_block(&packed).unwrap() == data);
        let mut bad = packed.clone();
        let mid = bad.len() / 2;
        for b in &mut bad[mid..mid + 8] {
            *b ^= 0xFF;
        }
        assert!(decompress_block(&bad).is_err(), "повреждение не поймано");
    }
}
