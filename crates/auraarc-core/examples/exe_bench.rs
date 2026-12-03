//! Замер BCJ на реальном exe: сжатие с фильтром и без (одинаковый уровень).
use auraarc_core::aura::{compress_aura_m, open_index, CompressMethod};
use std::time::Instant;

fn main() {
    let exe = std::env::args().nth(1).expect("путь к exe");
    let src = std::path::PathBuf::from(exe);
    let size = std::fs::metadata(&src).unwrap().len();
    println!(
        "источник: {} ({:.1} МиБ)",
        src.display(),
        size as f64 / 1048576.0
    );
    let d = std::env::temp_dir().join("aura_exe_bench");
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    for (level, method, tag) in [
        (9u32, CompressMethod::Zstd, "zstd-19"),
        (12, CompressMethod::Auto, "best-of+BCJ"),
    ] {
        let out = d.join(format!("b{}.aura", tag.replace('+', "_")));
        let t0 = Instant::now();
        compress_aura_m(&[src.clone()], &out, level, None, method, false).unwrap();
        let t = t0.elapsed().as_secs_f32();
        let n = std::fs::metadata(&out).unwrap().len();
        let (index, _, _) = open_index(&out).unwrap();
        let bcj = index.chunks.iter().filter(|c| (c.codec >> 4) == 1).count();
        println!(
            "{:14} ур.{}: {:.1} с ({:.1} МБ/с) → {:.2} МиБ ({:.1}%), BCJ-чанков: {}/{}",
            tag,
            level,
            t,
            size as f32 / 1048576.0 / t,
            n as f64 / 1048576.0,
            n * 100 / size,
            bcj,
            index.chunks.len()
        );
    }
    let _ = std::fs::remove_dir_all(&d);
}
