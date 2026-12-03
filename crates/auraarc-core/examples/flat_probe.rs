//! extract_selected_flat_ex: overwrite=false — дедуп «(2)», overwrite=true — замена.
use auraarc_core::archives::{compress, extract_selected_flat_ex, CompressOptions, Format};
use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("src2");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("doc.exe"), "v1").unwrap();
    let arc = dir.join("flat.zip");
    let _ = std::fs::remove_file(&arc);
    compress(
        &[src.clone()],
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

    // существующий файл в каталоге назначения
    let dst = dir.join("doc.exe");
    std::fs::write(&dst, "старая версия").unwrap();

    // overwrite=false → «doc (2).exe»
    extract_selected_flat_ex(&arc, &dir, &[1], None, false).unwrap();
    assert!(dir.join("doc (2).exe").exists(), "нет doc (2).exe");
    assert_eq!(std::fs::read(&dst).unwrap(), "старая версия".as_bytes());

    // overwrite=true → замена
    extract_selected_flat_ex(&arc, &dir, &[1], None, true).unwrap();
    assert_eq!(std::fs::read(&dst).unwrap(), b"v1", "замена не сработала");
    println!("OK: дедуп и замена работают");
}
