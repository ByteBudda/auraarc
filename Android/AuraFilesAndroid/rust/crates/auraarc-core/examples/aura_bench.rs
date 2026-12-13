//! Замер: .aura против 7z на смешанных данных (текст + случайные байты).
use auraarc_core::archives::{compress, extract, CompressOptions, Format};
use std::time::Instant;

fn gen_data() -> (Vec<u8>, Vec<u8>) {
    // текст-подобные логи: повторяющиеся шаблоны с вариациями (сжимаются)
    let mut s = 12345u64;
    let mut text = Vec::with_capacity(40_000_000);
    let mut i = 0u32;
    while text.len() < 40_000_000 {
        s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
        let line = format!(
            "log {i:08} user {} op {} result {}\n",
            s % 100,
            s % 7,
            (s >> 5) % 1000
        );
        text.extend_from_slice(line.as_bytes());
        i += 1;
    }
    // случайный бинарник (не сжимается)
    let mut bin = Vec::with_capacity(60_000_000);
    for _ in 0..60_000_000 {
        s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
        bin.push((s >> 33) as u8);
    }
    (text, bin)
}

fn main() {
    let d = std::env::temp_dir().join("aura_bench_dir");
    let _ = std::fs::remove_dir_all(&d);
    let src = d.join("src");
    let sub = src.join("проект");
    std::fs::create_dir_all(&sub).unwrap();
    let t0 = Instant::now();
    let (text, bin) = gen_data();
    std::fs::write(src.join("логи.txt"), &text).unwrap();
    std::fs::write(sub.join("бинарный.bin"), &bin).unwrap();
    let total = text.len() + bin.len();
    println!(
        "генерация {}: {} МБ",
        t0.elapsed().as_secs_f32().round() as u32,
        total / 1024 / 1024
    );
    use std::io::Write;
    std::io::stdout().flush().ok();

    let srcs = vec![src.clone()];
    for (fmt, level) in [(Format::Aura, 6u32), (Format::SevenZip, 6)] {
        let out = d.join(format!("out.{}", fmt.ext()));
        let t0 = Instant::now();
        compress(
            &srcs,
            &out,
            &CompressOptions {
                format: fmt,
                level,
                password: None,
                auth: None,
                dedup: false,
                method: auraarc_core::aura::CompressMethod::Auto,
                volume_size: None,
            },
        )
        .expect("сжатие");
        let tc = t0.elapsed();
        let size = std::fs::metadata(&out).unwrap().len();
        let dst = d.join(format!("out_{}", fmt.ext()));
        std::fs::create_dir_all(&dst).unwrap();
        let t1 = Instant::now();
        extract(&out, &dst).expect("распаковка");
        let te = t1.elapsed();
        let ok = std::fs::read(dst.join("src/логи.txt")).unwrap() == text
            && std::fs::read(dst.join("src/проект/бинарный.bin")).unwrap() == bin;
        let mb = total / 1024 / 1024;
        println!(
            "{:?}: сжатие {:.1}с ({:.0} МБ/с), извлечение {:.1}с ({:.0} МБ/с), размер {} МБ ({}%), бит-в-бит: {ok}",
            fmt, tc.as_secs_f32(), mb as f32 / tc.as_secs_f32(), te.as_secs_f32(), mb as f32 / te.as_secs_f32(),
            size / 1024 / 1024, size * 100 / total as u64
        );
        use std::io::Write;
        std::io::stdout().flush().ok();
        let _ = std::fs::remove_dir_all(&dst);
        let _ = std::fs::remove_file(&out);
    }
    let _ = std::fs::remove_dir_all(&d);
}
