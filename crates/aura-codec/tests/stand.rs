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

    fn referenced_block_ids(archive: &PathBuf, file_name: &str) -> Vec<u32> {
        let bytes = fs::read(archive).unwrap();
        let file_count = u64::from_le_bytes(bytes[8..16].try_into().unwrap()) as usize;
        let block_count = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize;
        let mut offset = 20usize;
        for _ in 0..block_count {
            let payload_len =
                u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
            offset += 4 + payload_len;
        }
        for _ in 0..file_count {
            let name_len =
                u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap()) as usize;
            offset += 2;
            let name = &bytes[offset..offset + name_len];
            offset += name_len + 8 + 32 + 1;
            let range_count =
                u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
            offset += 4;
            let mut blocks = Vec::with_capacity(range_count);
            for _ in 0..range_count {
                blocks.push(u32::from_le_bytes(
                    bytes[offset..offset + 4].try_into().unwrap(),
                ));
                offset += 4 + 8 + 8;
            }
            if name == file_name.as_bytes() {
                return blocks;
            }
        }
        panic!("file metadata not found for {file_name}");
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
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        crc
    }

    /// Синтетический PNG (8-битный grayscale, градиент + шум), zlib-уровень `level`.
    fn synthetic_png(level: u32) -> Vec<u8> {
        use flate2::write::ZlibEncoder;
        use flate2::Compression;
        use std::io::Write as _;
        // Раунд 58 (24): строки повторяются КАЖДЫЕ 128 строк (> 65 КиБ) —
        // за пределами окна deflate (32 КиБ): zlib-1 вынужден хранить их
        // почти целиком, а наш Split-LZ (окно 2^18 + LDM) находит повторы.
        // Именно этот класс делает preflate прибыльным в нативном конвейере.
        let (w, h) = (512u32, 512u32);
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut rnd = move || {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as u8
        };
        let mut row_cache: Vec<Vec<u8>> = Vec::new();
        let mut rawimg = Vec::with_capacity((w as usize + 1) * h as usize);
        for y in 0..h {
            rawimg.push(0); // фильтр None
            if (y % 128) as usize >= row_cache.len() {
                let row: Vec<u8> = (0..w).map(|_| rnd()).collect();
                row_cache.push(row);
            }
            let row = &row_cache[(y % 128) as usize];
            rawimg.extend_from_slice(row);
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
        let big = synthetic_noise(BLOCK_TARGET + (3 << 20));
        let expected: u64 =
            code.len() as u64 + pcm.len() as u64 + notes.len() as u64 + big.len() as u64;
        write(&src, "code.exe", &code);
        write(&src, "audio.wav", &pcm);
        write(&src, "notes.txt", &notes);
        write(&src, "empty.bin", b"");
        // Один большой игровой пакет обязан породить несколько заданий пула.
        write(&src, "big/data.ucas", &big);
        let out = root.join("corpus.hysd");

        let nop = |_: u64| {};
        let rep = pack_dir(&src, &out, 9, Arc::new(nop), true).expect("pack");
        assert_eq!(rep.files, 5);
        assert_eq!(rep.raw_bytes, expected);
        assert!(
            rep.blocks >= 2,
            "должно быть несколько блоков: {}",
            rep.blocks
        );
        let big_refs = referenced_block_ids(&out, "big/data.ucas");
        let big_blocks: std::collections::BTreeSet<_> = big_refs.iter().copied().collect();
        assert!(
            big_blocks.len() >= 2,
            "single .ucas file must reference multiple worker blocks: {big_blocks:?}"
        );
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
        let mut entry =
            |file: &mut Vec<u8>, cd: &mut Vec<u8>, name: &[u8], method: u16, data: &[u8]| {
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
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            rnd_block.push((seed >> 33) as u8);
        }
        let long_data = rnd_block.repeat(6); // 384 КиБ, повтор каждые 64 КиБ
        entry(&mut file, &mut cd, b"a.bin", 8, &long_data);
        entry(
            &mut file,
            &mut cd,
            b"lib/payload.bin",
            0,
            &b"PK\x03\x04 fake sig inside stored entry ".repeat(2000),
        );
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
    fn stand_unprofitable_zip_falls_back_and_roundtrips() {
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
        // Раунд 58 (22): с собственным оценщиком (без zstd-проб) preflate
        // на JAR стал прибыльным — наш Split-LZ экономит больше, чем стоит
        // журнал реконструкции. Оба файла проходят preflate-гейт.
        assert_eq!(rep.pf_files, 2, "preflate profitability regressed: {rep:?}");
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
        assert!(
            rep.dup_bytes >= (5 << 20) as u64,
            "dup_bytes = {}",
            rep.dup_bytes
        );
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

    #[test]
    fn invalid_fec_parameters_are_rejected_before_output_creation() {
        let root = std::env::temp_dir().join(format!("aura_fec_invalid_{}", std::process::id()));
        let src = root.join("src");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&src).unwrap();
        write(&src, "input.bin", b"small input");
        let nop = |_: u64| {};
        for mfec in [0, 129] {
            let out = root.join(format!("invalid-{mfec}.hysd"));
            let err = pack_dir_fec(&src, &out, 1, Arc::new(nop), true, Some(mfec))
                .expect_err("invalid FEC parameter was accepted");
            assert!(err.contains("m должен быть в 1..=128"), "{err}");
            assert!(
                !out.exists(),
                "output was created before validating m={mfec}"
            );
        }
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
        let data: Vec<u8> = (0..64 * 1024)
            .map(|i| (i % 251) as u8 ^ (i >> 6) as u8)
            .collect();
        write(&src, "blob.bin", &data);
        let nop = |_: u64| {};
        let rep = pack_dir_fec(&src, &out, 5, Arc::new(nop), true, Some(2)).expect("pack");
        assert!(rep.fec_parity > 0, "чётность не записана");
        // здоровый verify
        let v = verify_file(&out, Arc::new(nop)).expect("verify");
        assert!(v.failed.is_empty() && v.repaired_blocks == 0);
        // повреждаем payload первого блока (сразу после 4-байтового comp_len)
        let mut f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&out)
            .unwrap();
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

    fn malformed_hysd_header(file_count: u64, block_count: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"HYSD");
        bytes.extend_from_slice(&3u32.to_le_bytes());
        bytes.extend_from_slice(&file_count.to_le_bytes());
        bytes.extend_from_slice(&block_count.to_le_bytes());
        bytes
    }

    fn append_hysd_file_record(
        bytes: &mut Vec<u8>,
        size: u64,
        mode: u8,
        range_count: u32,
        ranges: &[(u32, u64, u64)],
    ) {
        bytes.extend_from_slice(&0u16.to_le_bytes()); // empty name
        bytes.extend_from_slice(&size.to_le_bytes());
        bytes.extend_from_slice(&[0u8; 32]);
        bytes.push(mode);
        bytes.extend_from_slice(&range_count.to_le_bytes());
        for &(block, offset, len) in ranges {
            bytes.extend_from_slice(&block.to_le_bytes());
            bytes.extend_from_slice(&offset.to_le_bytes());
            bytes.extend_from_slice(&len.to_le_bytes());
        }
    }

    #[test]
    fn malformed_hysd_seed_corpus_returns_errors_without_panics() {
        use std::panic::{catch_unwind, AssertUnwindSafe};

        let mut seeds = Vec::new();
        // Header count must be rejected before any count-derived allocation.
        seeds.push(malformed_hysd_header(u64::MAX, 0));
        seeds.push(malformed_hysd_header(1, 100_001));

        // A range cannot refer to block zero when the archive has no blocks.
        let mut missing_block = malformed_hysd_header(1, 0);
        append_hysd_file_record(&mut missing_block, 1, 0, 1, &[(0, 0, 1)]);
        seeds.push(missing_block);

        // Overflow in offset + len must be rejected during metadata parsing.
        let mut range_overflow = malformed_hysd_header(1, 1);
        range_overflow.extend_from_slice(&0u32.to_le_bytes()); // empty compressed payload
        append_hysd_file_record(&mut range_overflow, 1, 0, 1, &[(0, u64::MAX, 1)]);
        seeds.push(range_overflow);

        // A malicious range count must be checked before reserve/read loops.
        let mut range_count_overflow = malformed_hysd_header(1, 0);
        append_hysd_file_record(&mut range_count_overflow, 0, 0, u32::MAX, &[]);
        seeds.push(range_count_overflow);

        // Unknown trailing data is not silently accepted as a valid footer.
        let mut trailing = malformed_hysd_header(1, 0);
        append_hysd_file_record(&mut trailing, 0, 0, 0, &[]);
        trailing.push(0xA5);
        seeds.push(trailing);

        // Deterministic structural corpus: bounded block headers, random
        // metadata fields/ranges and a guaranteed unknown tail. Counts stay
        // small so the test exercises parser transitions rather than budgets.
        let mut state = 0x4859_5344u64;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            state
        };
        for _ in 0..128 {
            let file_count = 1 + (next() % 3);
            let block_count = (next() % 3) as u32;
            let mut archive = malformed_hysd_header(file_count, block_count);
            for _ in 0..block_count {
                let compressed_len = (next() % 32) as usize;
                archive.extend_from_slice(&(compressed_len as u32).to_le_bytes());
                for _ in 0..compressed_len {
                    archive.push((next() >> 32) as u8);
                }
            }
            for _ in 0..file_count {
                let name_len = (next() % 9) as usize;
                archive.extend_from_slice(&(name_len as u16).to_le_bytes());
                for _ in 0..name_len {
                    archive.push(b'a' + (next() % 26) as u8);
                }
                archive.extend_from_slice(&(next() % 128).to_le_bytes());
                for _ in 0..32 {
                    archive.push((next() >> 32) as u8);
                }
                archive.push((next() % 3) as u8);
                let range_count = (next() % 4) as u32;
                archive.extend_from_slice(&range_count.to_le_bytes());
                for _ in 0..range_count {
                    archive.extend_from_slice(&((next() % 4) as u32).to_le_bytes());
                    archive.extend_from_slice(&(next() % 256).to_le_bytes());
                    archive.extend_from_slice(&(next() % 64).to_le_bytes());
                }
            }
            archive.push(0xA5);
            seeds.push(archive);
        }

        let root = std::env::temp_dir().join(format!("aura_hysd_bad_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let archive = root.join("malformed.hysd");
        for (index, seed) in seeds.iter().enumerate() {
            fs::write(&archive, seed).unwrap();
            let outcome =
                catch_unwind(AssertUnwindSafe(|| verify_file(&archive, Arc::new(|_| {}))));
            assert!(outcome.is_ok(), "seed {index} panicked");
            assert!(outcome.unwrap().is_err(), "seed {index} was accepted");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn verify_rejects_range_outside_decompressed_block_without_panicking() {
        use std::panic::{catch_unwind, AssertUnwindSafe};

        let root = std::env::temp_dir().join(format!("aura_hysd_bad_range_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();
        write(&src, "tiny.bin", b"small payload");
        let archive = root.join("tiny.hysd");
        pack_dir(&src, &archive, 5, Arc::new(|_| {}), true).expect("pack");

        let mut bytes = fs::read(&archive).unwrap();
        let block_count = u32::from_le_bytes(bytes[16..20].try_into().unwrap()) as usize;
        let mut metadata = 20usize;
        for _ in 0..block_count {
            let len =
                u32::from_le_bytes(bytes[metadata..metadata + 4].try_into().unwrap()) as usize;
            metadata = metadata.checked_add(4 + len).expect("block position");
        }
        let name_len =
            u16::from_le_bytes(bytes[metadata..metadata + 2].try_into().unwrap()) as usize;
        let range_count_at = metadata + 2 + name_len + 8 + 32 + 1;
        let range_count = u32::from_le_bytes(
            bytes[range_count_at..range_count_at + 4]
                .try_into()
                .unwrap(),
        );
        assert_eq!(range_count, 1);
        let range_offset_at = range_count_at + 4 + 4;
        bytes[range_offset_at..range_offset_at + 8]
            .copy_from_slice(&(1024u64 * 1024).to_le_bytes());
        fs::write(&archive, bytes).unwrap();

        let outcome = catch_unwind(AssertUnwindSafe(|| verify_file(&archive, Arc::new(|_| {}))));
        assert!(outcome.is_ok(), "out-of-block range panicked");
        assert!(outcome.unwrap().is_err(), "out-of-block range was accepted");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_only_hysd_roundtrips_with_zero_blocks() {
        let root = std::env::temp_dir().join(format!("aura_hysd_empty_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();
        write(&src, "empty.bin", b"");
        let archive = root.join("empty.hysd");
        pack_dir(&src, &archive, 5, Arc::new(|_| {}), true).expect("pack");
        let bytes = fs::read(&archive).unwrap();
        assert_eq!(u32::from_le_bytes(bytes[16..20].try_into().unwrap()), 0);
        let report = verify_file(&archive, Arc::new(|_| {})).expect("verify");
        assert!(report.failed.is_empty());
        assert_eq!(report.files_ok, 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn solid_blocks_split_at_file_class_boundaries_and_roundtrip() {
        let root = std::env::temp_dir().join(format!("aura_hysd_classes_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();

        let mut executable = vec![0u8; 8 * 1024];
        executable[..2].copy_from_slice(b"MZ");
        write(&src, "program.exe", &executable);
        write(
            &src,
            "service.txt",
            "service started: ready\n".repeat(512).as_bytes(),
        );

        for (name, hybr) in [("classes-hybr.hysd", true), ("classes-zstd.hysd", false)] {
            let archive = root.join(name);
            let report = pack_dir(&src, &archive, 5, Arc::new(|_| {}), hybr).expect("pack");
            assert_eq!(
                report.blocks, 2,
                "CODE и TEXT должны быть в разных solid-блоках"
            );
            let verified = verify_file(&archive, Arc::new(|_| {})).expect("verify");
            assert!(verified.failed.is_empty(), "провалы: {:?}", verified.failed);
            assert_eq!(verified.files_ok, 2);
        }
        let _ = fs::remove_dir_all(&root);
    }
}
