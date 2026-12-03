//! extract_selected_dedup: существующий файл остаётся, новый — «имя (2).ext».
use auraarc_core::archives::{compress, extract_selected_dedup, CompressOptions, Format};
use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("pkg");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("app.exe"), "новая версия").unwrap();
    let arc = dir.join("pkg.zip");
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

    // в каталоге назначения уже есть pkg/app.exe
    let dst = dir.join("pkg").join("app.exe");
    std::fs::write(&dst, "старая версия").unwrap();

    extract_selected_dedup(&arc, &dir, &[1]).unwrap();

    assert_eq!(
        std::fs::read(&dst).unwrap(),
        "старая версия".as_bytes(),
        "существующий перезаписан"
    );
    let dup = dir.join("pkg").join("app (2).exe");
    assert!(dup.exists(), "нет app (2).exe");
    assert_eq!(std::fs::read(&dup).unwrap(), "новая версия".as_bytes());
    println!("OK: старый цел, новый рядом как «app (2).exe»");
}
