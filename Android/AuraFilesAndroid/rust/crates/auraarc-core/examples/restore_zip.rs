//! Восстановление: 7z-контент в файле .zip → извлечь и пересобрать как zip.
//! restore_zip <bad.zip> — извлекает во временный каталог и пересобирает zip.
use auraarc_core::archives::{compress, extract, CompressOptions, Format};
use std::path::{Path, PathBuf};

fn top_level(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

fn main() {
    let bad = PathBuf::from(std::env::args().nth(1).expect("путь"));
    let tmp = std::env::temp_dir().join(format!("restore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    // детектор формата — по расширению: читаем копию с именем .7z
    let as7z = tmp.with_file_name(format!("restore-src.7z"));
    std::fs::copy(&bad, &as7z).unwrap();
    extract(&as7z, &tmp).unwrap_or_else(|e| panic!("извлечение: {e}"));
    let _ = std::fs::remove_file(&as7z);
    let out = tmp.parent().unwrap().join(format!(
        "{}.new.zip",
        bad.file_name().unwrap().to_string_lossy()
    ));
    let _ = std::fs::remove_file(&out);
    compress(
        &top_level(&tmp),
        &out,
        &CompressOptions {
            format: Format::Zip,
            level: 6,
            password: None,
            auth: None,
            dedup: false,
            method: auraarc_core::aura::CompressMethod::Auto,
            volume_size: None,
        },
    )
    .unwrap_or_else(|e| panic!("упаковка: {e}"));
    std::fs::rename(&out, &bad).unwrap_or_else(|e| panic!("замена: {e}"));
    let _ = std::fs::remove_dir_all(&tmp);
    println!("восстановлен как zip: {}", bad.display());
}
