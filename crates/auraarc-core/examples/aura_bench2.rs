//! Замер распаковки на сжимаемых данных (текст 150 МБ) — где LZMA2 vs Zstd.
use auraarc_core::archives::{compress, extract, CompressOptions, Format};
use std::time::Instant;

fn main() {
    let d = std::env::temp_dir().join("aura_bench2_dir");
    let _ = std::fs::remove_dir_all(&d);
    let src = d.join("src");
    std::fs::create_dir_all(&src).unwrap();
    // 150 МБ текста: логи + повторяющиеся блоки JSON/XML
    let mut s = 999u64;
    let mut text = Vec::with_capacity(150_000_000);
    let json = r#"{"id":{},"user":"иван петров","email":"user{}@mail.ru","items":[{"sku":"КНИГА-{}","qty":{},"price":{}},{"sku":"РЮКЗАК-{}","qty":1,"price":1990.0}],"sum":{}}"#;
    let mut i = 0u64;
    while text.len() < 150_000_000 {
        s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
        let line = json
            .replace("{}", &(s % 100000).to_string())
            .replace("{}", &(i % 10000).to_string());
        text.extend_from_slice(line.as_bytes());
        text.extend_from_slice(b"\n");
        i += 1;
    }
    std::fs::write(src.join("заказы.jsonl"), &text).unwrap();
    println!("текст: {} МБ", text.len() / 1024 / 1024);
    use std::io::Write;
    std::io::stdout().flush().ok();

    for (fmt, level) in [
        (Format::Aura, 6u32),
        (Format::Aura, 12u32),
        (Format::SevenZip, 6),
    ] {
        let tag = format!("{}{}", fmt.ext(), level);
        let out = d.join(format!("out.{ext}", ext = fmt.ext()));
        let t0 = Instant::now();
        compress(
            &[src.clone()],
            &out,
            &CompressOptions {
                auth: None,
                format: fmt,
                level,
                password: None,
                dedup: false,
                method: auraarc_core::aura::CompressMethod::Auto,
                volume_size: None,
            },
        )
        .expect("сжатие");
        let tc = t0.elapsed();
        let size = std::fs::metadata(&out).unwrap().len();
        let dst = d.join(format!("out2.{tag}"));
        std::fs::create_dir_all(&dst).unwrap();
        let t1 = Instant::now();
        extract(&out, &dst).expect("распаковка");
        let te = t1.elapsed();
        let ok = std::fs::read(dst.join("src/заказы.jsonl")).unwrap() == text;
        let mb = text.len() / 1024 / 1024;
        println!(
            "{:?}: сжатие {:.1}с ({:.0} МБ/с), извлечение {:.1}с ({:.0} МБ/с), {} МБ ({}%), бит-в-бит: {ok}",
            fmt, tc.as_secs_f32(), mb as f32 / tc.as_secs_f32(), te.as_secs_f32(), mb as f32 / te.as_secs_f32(),
            size / 1024 / 1024, size * 100 / text.len() as u64
        );
        std::io::stdout().flush().ok();
        let _ = std::fs::remove_dir_all(&dst);
        let _ = std::fs::remove_file(&out);
    }
    let _ = std::fs::remove_dir_all(&d);
}
