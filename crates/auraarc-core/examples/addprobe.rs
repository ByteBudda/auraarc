//! Воспроизведение rebuild из rewrite.rs: создать zip → распаковать во
//! временную папку → добавить файл → пересобрать с именем «имя.zip.new.zip»
//! → переименовать → прочитать список.
//! cargo run -p auraarc-core --release --example addprobe -- <workdir>
use auraarc_core::archives::{compress, extract, list_entries, CompressOptions, Format};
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
    let dir = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.txt"), "aaa").unwrap();
    let arc = dir.join("probe.zip");
    let _ = std::fs::remove_file(&arc);
    compress(
        &[src],
        &arc,
        &CompressOptions {
            auth: None,
            format: Format::Zip,
            level: 6,
            password: None,
            dedup: false,
            method: auraarc_core::aura::CompressMethod::Auto,
            volume_size: None,
        },
    )
    .unwrap_or_else(|e| panic!("создание: {e}"));

    // extract-all во временную папку
    let tmp = dir.join("tmp_extract");
    let _ = std::fs::remove_dir_all(&tmp);
    extract(&arc, &tmp).unwrap_or_else(|e| panic!("извлечение: {e}"));

    // «добавляем» файл
    std::fs::write(tmp.join("added.txt"), "новое содержимое").unwrap();

    // пересборка в «имя.zip.new.zip»
    let tmp_out = dir.join("probe.zip.new.zip");
    let _ = std::fs::remove_file(&tmp_out);
    compress(
        &top_level(&tmp),
        &tmp_out,
        &CompressOptions {
            auth: None,
            format: Format::Zip,
            level: 6,
            password: None,
            dedup: false,
            method: auraarc_core::aura::CompressMethod::Auto,
            volume_size: None,
        },
    )
    .unwrap_or_else(|e| panic!("пересборка: {e}"));

    std::fs::rename(&tmp_out, &arc).unwrap();
    let entries = list_entries(&arc).unwrap_or_else(|e| panic!("чтение: {e}"));
    println!("OK: {} записей", entries.len());
    for e in &entries {
        println!("  {}", e.path);
    }
}
