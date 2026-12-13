//! Проба паролей: 7z/zip с шифрованием AES-256 (создание + извлечение).
//! cargo run -p auraarc-core --release --example pass_probe -- <tmpdir>
use auraarc_core::archives::{password_required, CompressOptions, Format};
use std::path::PathBuf;

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let dir = PathBuf::from(dir);
    let src = dir.join("pass_probe_src");
    std::fs::create_dir_all(src.join("подпапка")).unwrap();
    std::fs::write(src.join("секрет.txt"), "секретное содержимое").unwrap();
    std::fs::write(src.join("подпапка/вложенный.txt"), "вложенное").unwrap();

    for (fmt, ext) in [(Format::SevenZip, "7z"), (Format::Zip, "zip")] {
        let arc = dir.join(format!("pass_probe.{}", ext));
        let _ = std::fs::remove_file(&arc);
        auraarc_core::archives::compress(
            &[src.clone()],
            &arc,
            &CompressOptions {
                auth: None,
                format: fmt,
                level: 5,
                password: Some("пароль123".into()),
                dedup: false,
                method: auraarc_core::aura::CompressMethod::Auto,
                volume_size: None,
            },
        )
        .unwrap_or_else(|e| panic!("создание {} с паролем: {e}", ext));

        // диагностика: compression method из локального заголовка первой записи
        if ext == "zip" {
            let bytes = std::fs::read(&arc).unwrap();
            let idx = bytes
                .windows(4)
                .position(|w| w == [0x50, 0x4B, 0x03, 0x04])
                .unwrap();
            println!(
                "{}: local header method bytes = 0x{:02X} 0x{:02X}",
                ext,
                bytes[idx + 8],
                bytes[idx + 9]
            );
        }
        let req = password_required(&arc);
        println!("{}: password_required = {}", ext, req);
        if ext == "7z" {
            assert!(req, "{}: пароль должен требоваться", ext);
        }

        // неверный пароль → ошибка
        let bad = auraarc_core::archives::extract_with_password(
            &arc,
            &dir.join("pass_bad"),
            Some("неверный"),
        );
        println!("{}: неверный пароль → {}", ext, bad.is_err());

        // верный пароль
        let dest = dir.join(format!("pass_ok_{}", ext));
        let _ = std::fs::remove_dir_all(&dest);
        auraarc_core::archives::extract_with_password(&arc, &dest, Some("пароль123"))
            .unwrap_or_else(|e| panic!("извлечение {} с паролем: {e}", ext));
        let ok = std::fs::read_to_string(dest.join("pass_probe_src/секрет.txt")).unwrap();
        println!("{}: содержимое после распаковки = {:?}", ext, ok.trim());
        assert!(ok.contains("секретное"));

        // без пароля → ошибка
        let noreq = auraarc_core::archives::extract(&arc, &dir.join("pass_none"));
        println!("{}: без пароля → {}", ext, noreq.is_err());
        assert!(noreq.is_err());
    }
    println!("PASS");
}
