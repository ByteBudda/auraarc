//! Репродукция: дедуп должен быть не больше solid на данных с копиями.
use auraarc_core::aura::{compress_aura_m, CompressMethod};

fn main() {
    let d = std::env::temp_dir().join("aura_dedup_repro");
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    // корпус: 120 МиБ текста + 60 МиБ псевдослучайных бинарников + полная копия всего
    let mut files = Vec::new();
    let mut s = 12345u64;
    fn rnd(s: &mut u64) -> u8 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
        (*s >> 33) as u8
    }
    for i in 0..3 {
        let mut text = Vec::with_capacity(40_000_000);
        for j in 0..400_000 {
            let mut line = format!(
                "строка лога {i}-{j}: статус ok, детали операции, пользователь ivan@mail.ru\n"
            );
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1);
            line.push(char::from_u32(97 + (s % 26) as u32).unwrap());
            text.extend_from_slice(line.as_bytes());
        }
        let f = d.join(format!("t{i}.log"));
        std::fs::write(&f, &text).unwrap();
        files.push(f);
        let mut bin = Vec::with_capacity(20_000_000);
        for _ in 0..20_000_000 {
            bin.push(rnd(&mut s));
        }
        let f = d.join(format!("b{i}.bin"));
        std::fs::write(&f, &bin).unwrap();
        files.push(f);
    }
    // полная копия первого файла (дедуп обязан съесть её бесплатно)
    std::fs::copy(d.join("t0.log"), d.join("copy_t0.log")).unwrap();
    files.push(d.join("copy_t0.log"));
    let mut total = 0u64;
    for f in &files {
        total += std::fs::metadata(f).unwrap().len();
    }
    println!(
        "источников: {} ({:.0} МиБ)",
        files.len(),
        total as f64 / 1048576.0
    );
    for (dedup, level, method) in [
        (false, 9u32, CompressMethod::Auto),
        (true, 9, CompressMethod::Auto),
        (true, 12, CompressMethod::Auto),
    ] {
        let out = d.join(format!("o{}_{:?}.aura", if dedup { 1 } else { 0 }, method));
        let t0 = std::time::Instant::now();
        compress_aura_m(&files, &out, level, None, method, dedup).unwrap();
        let n = std::fs::metadata(&out).unwrap().len();
        println!(
            "dedup={} ур.{}: {:.1} с → {:.1} МиБ ({:.0}%)",
            dedup,
            level,
            t0.elapsed().as_secs_f32(),
            n as f64 / 1048576.0,
            n * 100 / total
        );
    }
    let _ = std::fs::remove_dir_all(&d);
}
