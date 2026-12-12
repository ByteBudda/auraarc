//! Пробник SFX end-to-end (ручной, не для CI): сжимает источники в 7z
//! (как страница SFX), собирает установщик из заглушки и запускает тихо.
//! Запуск: cargo run -p auraarc-core --release --example sfx_probe --
//!         <заглушка> <исходник> <куда установить>
use auraarc_core::archives::{compress_to_bytes, CompressOptions, Format};
use auraarc_core::sfx::{SfxConfig, ShortcutSpec};
use std::path::PathBuf;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 3 {
        eprintln!("использование: sfx_probe <stub.exe> <исходник> <каталог>");
        std::process::exit(2);
    }
    let stub = std::fs::read(&args[0]).expect("заглушка");
    let target = args[2].clone();
    let ui_mode = args.get(3).map(String::as_str) == Some("ui");
    let module = args.get(4).cloned().unwrap_or_else(|| "glass".into());
    // опционально: путь к BMP-картинке фона, текст README и лицензии
    let image_b64 = match args.get(5) {
        Some(p) => std::fs::read(p)
            .map(|bytes| {
                use base64::Engine;
                base64::engine::general_purpose::STANDARD.encode(bytes)
            })
            .unwrap_or_default(),
        None => String::new(),
    };
    let readme_text = match args.get(6) {
        Some(p) => std::fs::read_to_string(p).unwrap_or_default(),
        None => String::new(),
    };
    let license_text = match args.get(7) {
        Some(p) => std::fs::read_to_string(p).unwrap_or_default(),
        None => String::new(),
    };

    // payload — как в реальном потоке страницы SFX (раунд 54): свой
    // движок .aura; стабы распаковывают только его (без 7z-экстрактора)
    let archive = compress_to_bytes(
        &[PathBuf::from(&args[1])],
        &CompressOptions {
            auth: None,
            format: Format::Aura,
            level: 9,
            password: None,
            dedup: false,
            method: auraarc_core::aura::CompressMethod::Hybr,
            volume_size: None,
        },
    )
    .expect("сжатие .aura");

    let cfg = SfxConfig {
        password_hint: String::new(),
        license_keys: Vec::new(),
        light: false,
        title: "AuraArc SFX Пробник".into(),
        begin_prompt: if ui_mode {
            "Установить приложение?".into()
        } else {
            String::new()
        },
        extract_title: "Установка…".into(),
        install_path: format!("{}*", target),
        run_programs: vec![],
        run_wait: true,
        shortcuts: vec![ShortcutSpec {
            loc: "desktop".into(),
            name: "sfx-probe".into(),
            target: "%TARGET%\\файл1.txt".into(),
            args: String::new(),
            icon: String::new(),
        }],
        finish_message: if ui_mode {
            "Установка завершена!".into()
        } else {
            String::new()
        },
        auto_start: true,
        silent: !ui_mode, // тихая установка — без окон
        overwrite: 1,
        delete_temp: false,
        elevation: false,
        progress: false,
        module,
        image: image_b64,
        icon: String::new(),
        readme: readme_text,
        license: license_text,
    };
    let installer = auraarc_core::sfx::build_installer(&stub, &archive, &cfg, None)
        .expect("сборка установщика");
    std::fs::create_dir_all(&target).expect("каталог");
    let out = PathBuf::from(&target).join("sfx-probe-installer.exe");
    std::fs::write(&out, &installer).expect("записать установщик");
    println!("установщик: {}", out.display());

    // прогон установки (ui-режим показывает карточки, иначе тихо)
    let mut cmd = std::process::Command::new(&out);
    if !ui_mode {
        cmd.arg("/S");
    }
    let status = cmd
        .arg(format!("/D={}", target))
        .status()
        .expect("запуск установщика");
    println!("код выхода установщика: {}", status.code().unwrap_or(-1));
    println!("содержимое каталога:");
    for e in std::fs::read_dir(&target).unwrap() {
        println!("  {}", e.unwrap().path().display());
    }
}
