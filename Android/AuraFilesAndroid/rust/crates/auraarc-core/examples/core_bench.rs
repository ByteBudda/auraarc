//! Бенчмарк ядра .aura на разных массивах данных (раунд 58).
//!
//! Генерирует репрезентативные типы данных (текст, JSON/XML, машинный код,
//! PCM, уже сжатые контейнеры, несжимаемый мусор, смешанный корпус) и для
//! каждого измеряет: время упаковки, коэффициент, время распаковки, корректность.
//! Запуск: cargo run -p auraarc-core --release --example core_bench -- [уровень]
//! Профилировка записи/синхронизации: AURA_PROFILE=1 (см. PackProfile::report).
use auraarc_core::aura::{compress_aura_m, extract_aura, open_index, CompressMethod};
use std::path::{Path, PathBuf};
use std::time::Instant;

fn lcg(seed: &mut u64) -> u32 {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (*seed >> 33) as u32
}

/// Текст с реальной структурой слов и переносами.
fn gen_text(len: usize, seed: &mut u64) -> Vec<u8> {
    let words = [
        "the", "quick", "brown", "fox", "jumps", "over", "lazy", "dog", "rust", "code", "data",
        "compress", "archive", "chunk", "stream", "block", "level", "window", "match", "delta",
    ];
    let mut v = Vec::with_capacity(len + 16);
    while v.len() < len {
        let n = 3 + (lcg(seed) as usize) % 12;
        for _ in 0..n {
            v.extend_from_slice(words[lcg(seed) as usize % words.len()].as_bytes());
            v.push(b' ');
        }
        v.push(b'\n');
    }
    v.truncate(len);
    v
}

/// JSON/XML-подобные данные (много повторяющихся ключей и разметки).
fn gen_json(len: usize, seed: &mut u64) -> Vec<u8> {
    let mut v = Vec::with_capacity(len + 64);
    v.extend_from_slice(b"{\"items\":[\n");
    while v.len() < len - 32 {
        v.extend_from_slice(
            format!(
                "{{\"id\":{},\"name\":\"item-{}\",\"tags\":[\"a\",\"b\",\"c\"],\"score\":{:.2}}},\n",
                lcg(seed) % 100000,
                lcg(seed) % 1000,
                (lcg(seed) % 10000) as f64 / 100.0
            )
            .as_bytes(),
        );
    }
    v.extend_from_slice(b"\n]}\n");
    v.truncate(len);
    v
}

/// Машинный код: заголовок MZ-подобный + поток инструкций с E8/E9 относительными
/// адресами (5%) и случайным заполнением — типичный .exe/.dll/.rlib.
fn gen_code(len: usize, seed: &mut u64) -> Vec<u8> {
    let mut v = vec![0u8; len];
    v[0..2].copy_from_slice(b"MZ");
    for i in 16..len {
        let r = lcg(seed);
        v[i] = if r % 20 == 0 {
            [0xE8u8, 0xE9, 0x8D, 0x48, 0x89][r as usize % 5]
        } else {
            (r % 256) as u8
        };
    }
    v
}

/// 16-битный PCM с формой волны и умеренным шумом (несжатый WAV).
fn gen_pcm(len: usize, seed: &mut u64) -> Vec<u8> {
    let mut v = Vec::with_capacity(len * 2);
    let mut amp = 0i32;
    for _i in 0..len {
        amp = (amp + (lcg(seed) % 512) as i32 - 256).clamp(-32000, 32000);
        amp = amp * 995 / 1000 + (lcg(seed) % 96) as i32 - 48;
        let s = amp as i16;
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

/// Уже сжатые данные: ZIP-заголовок + случайный поток (не сжимается).
fn gen_precompressed(len: usize, seed: &mut u64) -> Vec<u8> {
    let mut v = Vec::with_capacity(len);
    v.extend_from_slice(b"PK\x03\x04");
    while v.len() < len {
        v.push(lcg(seed) as u8);
    }
    v
}

/// Несжимаемые случайные байты (высокоэнтропийные).
fn gen_random(len: usize, seed: &mut u64) -> Vec<u8> {
    (0..len).map(|_| lcg(seed) as u8).collect()
}

/// Смешанный корпус: типичные пользовательские данные вперемешку.
fn gen_mixed(len: usize, seed: &mut u64) -> Vec<u8> {
    let mut v = Vec::with_capacity(len);
    while v.len() < len {
        let part = 64 * 1024 + (lcg(seed) as usize) % (512 * 1024);
        let chunk = match lcg(seed) % 5 {
            0 => gen_text(part, seed),
            1 => gen_json(part, seed),
            2 => gen_code(part, seed),
            3 => gen_pcm(part / 2, seed),
            _ => gen_precompressed(part, seed),
        };
        v.extend_from_slice(&chunk);
    }
    v.truncate(len);
    v
}

struct Corpus {
    #[allow(dead_code)]
    name: String,
    files: Vec<PathBuf>,
    total: u64,
}

fn build_corpus(root: &Path, name: &str, size_mib: u64) -> Corpus {
    let dir = root.join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let total_bytes = size_mib * 1024 * 1024;
    let mut files: Vec<PathBuf> = Vec::new();
    let mut seed = match name {
        "text" => 0xA1,
        "json" => 0xB2,
        "code" => 0xC3,
        "pcm" => 0xD4,
        "precompressed" => 0xE5,
        "random" => 0xF6,
        _ => 0x77,
    };
    // «many»: тысячи мелких файлов — худший случай для экстракции
    // (создание дерева, метаданные, много системных вызовов).
    if name == "many" {
        let count = 2048usize;
        let file_size = (total_bytes / count as u64) as usize;
        for i in 0..count {
            let data = gen_mixed(file_size, &mut seed);
            let sub = dir.join(format!("d{:02}", i % 32));
            let _ = std::fs::create_dir_all(&sub);
            let p = sub.join(format!("f_{i:04}.dat"));
            std::fs::write(&p, &data).unwrap();
            files.push(p);
        }
        let total: u64 = files
            .iter()
            .map(|p| std::fs::metadata(p).unwrap().len())
            .sum();
        return Corpus {
            name: name.to_string(),
            files,
            total,
        };
    }
    let total_bytes = size_mib * 1024 * 1024;
    let mut files = Vec::new();
    match name {
        // единый большой файл — типичный случай UE5 .ucas/.pak
        "code" | "pcm" | "precompressed" | "random" | "text" | "json" => {
            let len = total_bytes as usize / 2;
            let data = match name {
                "code" => gen_code(len, &mut seed),
                "pcm" => gen_pcm(len, &mut seed),
                "precompressed" => gen_precompressed(len, &mut seed),
                "random" => gen_random(len, &mut seed),
                "text" => gen_text(len, &mut seed),
                _ => gen_json(len, &mut seed),
            };
            let p = dir.join(format!("{name}.bin"));
            std::fs::write(&p, &data).unwrap();
            files.push(p);
        }
        // смешанный корпус: много файлов разного типа (десятки тысяч мелких
        // не эмулируем — 20 файлов по 2-6 МиБ достаточно для картины)
        _ => {
            let mut left = total_bytes;
            let mut i = 0;
            while left > 0 {
                let part =
                    (2 * 1024 * 1024 + (lcg(&mut seed) as u64) % (4 * 1024 * 1024)).min(left);
                let data = gen_mixed(part as usize, &mut seed);
                let p = dir.join(format!("file_{i:03}.dat"));
                std::fs::write(&p, &data).unwrap();
                files.push(p);
                left -= part;
                i += 1;
            }
        }
    }
    let total = files
        .iter()
        .map(|p| std::fs::metadata(p).unwrap().len())
        .sum();
    Corpus {
        name: name.to_string(),
        files,
        total,
    }
}

fn fmt_mib_per_s(bytes: u64, ms: f64) -> String {
    if ms <= 0.0 {
        return "n/a".into();
    }
    format!("{:.0}", (bytes as f64 / 1048576.0) / (ms / 1000.0))
}

fn main() {
    let level: u32 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(5);
    let size_mib: u64 = std::env::var("AURA_BENCH_MIB")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(64);
    let root = std::env::temp_dir().join("aura_core_bench");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    println!(
        "=== core_bench: уровень {level}, метод HYBR, типы данных по {SIZE_MIB} МиБ ===",
        SIZE_MIB = 64
    );
    let names = [
        "text",
        "json",
        "code",
        "pcm",
        "precompressed",
        "random",
        "mixed",
        "many",
    ];
    let mut results = Vec::new();
    for name in names {
        let corpus = build_corpus(&root, name, size_mib);
        let arc = root.join(format!("{name}.aura"));
        let t0 = Instant::now();
        if let Err(e) = compress_aura_m(
            &corpus.files,
            &arc,
            level,
            None,
            CompressMethod::Hybr,
            false,
        ) {
            eprintln!("{name}: ошибка упаковки: {e}");
            continue;
        }
        let pack_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let packed_size = std::fs::metadata(&arc).unwrap().len();
        let t1 = Instant::now();
        let (index, _, _) = match open_index(&arc) {
            Ok(x) => x,
            Err(e) => {
                eprintln!("{name}: ошибка чтения индекса: {e}");
                continue;
            }
        };
        let index_ms = t1.elapsed().as_secs_f64() * 1000.0;
        let out = root.join(format!("{name}_out"));
        let t2 = Instant::now();
        if let Err(e) = extract_aura(&arc, &out, &index, None) {
            eprintln!("{name}: ошибка распаковки: {e}");
            continue;
        }
        let extract_ms = t2.elapsed().as_secs_f64() * 1000.0;
        // корректность: байт-в-байт
        let mut ok = true;
        for f in &corpus.files {
            let rel = f.file_name().unwrap();
            let src = std::fs::read(f).unwrap();
            match std::fs::read(out.join(rel)) {
                Ok(dst) if dst == src => {}
                _ => {
                    ok = false;
                    eprintln!("{name}: НЕ СОВПАЛ {}", rel.to_string_lossy());
                }
            }
        }
        let ratio = packed_size as f64 / corpus.total as f64 * 100.0;
        println!(
            "{name:>14}: {ratio:5.1}%  pack {pack_ms:7.0} ms ({:>4} МиБ/с)  index {index_ms:6.0} ms  extract {extract_ms:7.0} ms ({:>4} МиБ/с)  {}",
            fmt_mib_per_s(corpus.total, pack_ms),
            fmt_mib_per_s(corpus.total, extract_ms),
            if ok { "roundtrip OK" } else { "ROUNDTRIP FAIL" },
        );
        results.push((name, ratio, pack_ms, extract_ms));
        let _ = std::fs::remove_file(&arc);
        let _ = std::fs::remove_dir_all(&out);
        let _ = std::fs::remove_dir_all(&root.join(name));
    }
    let _ = std::fs::remove_dir_all(&root);
    let _ = results;
}
