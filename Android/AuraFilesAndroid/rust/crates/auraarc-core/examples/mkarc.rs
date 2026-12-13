//! Создание 7z с ASCII-паролем (для e2e-теста оверлея пароля).
//! cargo run -p auraarc-core --release --example mkarc -- <dir> <password>
use auraarc_core::archives::{compress, CompressOptions, Format};
use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    let pass = std::env::args().nth(2).unwrap_or_else(|| "test123".into());
    let src = dir.join("mkarc_src");
    std::fs::create_dir_all(src.join("подпапка")).unwrap();
    std::fs::write(src.join("файл1.txt"), "содержимое один").unwrap();
    std::fs::write(src.join("подпапка/файл2.txt"), "содержимое два").unwrap();
    let arc = dir.join("mkarc.7z");
    let _ = std::fs::remove_file(&arc);
    compress(
        &[src],
        &arc,
        &CompressOptions {
            auth: None,
            format: Format::SevenZip,
            level: 5,
            password: Some(pass),
            dedup: false,
            method: auraarc_core::aura::CompressMethod::Auto,
            volume_size: None,
        },
    )
    .unwrap_or_else(|e| panic!("создание: {e}"));
    println!("создан {}", arc.display());
}
