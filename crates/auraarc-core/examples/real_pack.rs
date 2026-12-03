//! Раунд 58: бенчмарк на РЕАЛЬНЫХ данных пользователя (без GUI-надстройки).
//!
//! Использование:
//!   real_pack.exe <pack|extract> <вход> <архив/каталог> <уровень>
//! pack:   real_pack.exe pack <каталог> <архив.aura> <уровень>
//! extract: real_pack.exe extract <архив.aura> <каталог>

use std::path::Path;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 4 {
        eprintln!("real_pack <pack|extract> <вход> <архив/каталог> [уровень]");
        std::process::exit(1);
    }
    let mode = args[1].as_str();
    let a = Path::new(&args[2]);
    let b = Path::new(&args[3]);
    match mode {
        "pack" => {
            let level: u32 = args.get(4).map(|v| v.parse().unwrap_or(5)).unwrap_or(5);
            // рекурсивный обход каталога/файла
            let mut files = Vec::new();
            if a.is_file() {
                files.push(a.to_path_buf());
            } else {
                // Раунд 58 (61): источники — записи ВЕРХНЕГО уровня
                // (каталоги и файлы). Раньше collect собирал все файлы
                // рекурсивно, каждый становился отдельным корнем и хранился
                // под basename: иерархия каталогов терялась, одинаковые
                // имена переименовывались в «x (1)» и diff -r не сходился.
                for e in std::fs::read_dir(a).expect("read_dir").flatten() {
                    files.push(e.path());
                }
            }
            files.sort();
            let total: u64 = files
                .iter()
                .filter_map(|f| std::fs::metadata(f).ok())
                .map(|m| m.len())
                .sum();
            println!(
                "источников: {} файлов, {} МиБ; уровень {}",
                files.len(),
                total / (1024 * 1024),
                level
            );
            let t = Instant::now();
            auraarc_core::aura::compress_aura_m(
                &files,
                b,
                level,
                None,
                auraarc_core::aura::CompressMethod::Hybr,
                false,
            )
            .expect("pack");
            let dt = t.elapsed().as_secs_f64();
            let out = std::fs::metadata(b).map(|m| m.len()).unwrap_or(0);
            println!(
                "pack: {} с ({:.0} МиБ/с), архив {} МиБ, ratio {:.1}%",
                dt,
                total as f64 / 1048576.0 / dt,
                out / (1024 * 1024),
                out as f64 * 100.0 / total as f64
            );
        }
        "extract" => {
            let index = auraarc_core::aura::open_index(a).expect("index").0;
            let t = Instant::now();
            auraarc_core::aura::extract_aura(a, b, &index, None).expect("extract");
            let dt = t.elapsed().as_secs_f64();
            let total: u64 = index
                .files
                .iter()
                .map(|f| f.size)
                .sum();
            println!(
                "extract: {} с ({:.0} МиБ/с), {} записей",
                dt,
                total as f64 / 1048576.0 / dt,
                index.files.len()
            );
        }
        _ => eprintln!("режим: pack | extract"),
    }
}
