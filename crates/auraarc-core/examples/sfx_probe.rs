//! Пробник SFX end-to-end (ручной, не для CI): сжимает источники в 7z
//! (как страница SFX), собирает установщик из заглушки и запускает тихо.
//! Запуск: cargo run -p auraarc-core --release --example sfx_probe --
//!         <заглушка> <исходник> <куда установить>
use auraarc_core::archives::{compress_to_bytes, CompressOptions, Format};
use auraarc_core::sfx::{PayloadPlacement, SfxConfig, ShortcutSpec, SplitBuildOptions};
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
        // Раунд 59 (10.5): поля payload заполняет сборщик срезов.
        payload_file: String::new(),
        volume_files: Vec::new(),
        volume_size: 0,
        payload_total: 0,
        volume_hashes: Vec::new(),
        volume_lens: Vec::new(),
        language: "ru".into(),
        registry: Vec::new(),
        // Раунд 66 (10.6): деинсталлятор не требуется для пробы.
        uninstall: false,
        uninstall_name: String::new(),
        config_mac: String::new(),
    };
    // Раунд 59 (10.5): необязательный режим размещения 9-м аргументом —
    // embedded (как раньше) | first (первый том внутри, остальные рядом) |
    // external (весь payload рядом). 10-й аргумент — размер тома, байт.
    let mode = args.get(8).map(String::as_str).unwrap_or("embedded");
    let mut part_files: Vec<(String, Vec<u8>)> = Vec::new();
    let installer = if mode == "first" || mode == "external" {
        let placement = if mode == "first" {
            PayloadPlacement::FirstVolumeExternalRest
        } else {
            PayloadPlacement::External
        };
        let vol_size: u64 = args
            .get(9)
            .and_then(|s| s.parse().ok())
            .unwrap_or(4096)
            .max(4096);
        let opts = SplitBuildOptions {
            volume_size: vol_size,
            placement,
            slice_sizes: None,
            part_names: None,
        };
        let mut main_buf: Vec<u8> = Vec::new();
        let mut arc_cursor = std::io::Cursor::new(&archive);
        let mut write_part =
            |name: &str, reader: &mut dyn std::io::Read, _len: u64| -> Result<(), String> {
                let mut data = Vec::new();
                reader.read_to_end(&mut data).map_err(|e| e.to_string())?;
                part_files.push((name.to_string(), data));
                Ok(())
            };
        let mut progress = |_done: u64| -> Result<(), String> { Ok(()) };
        auraarc_core::sfx::build_installer_split_to_writers(
            &mut main_buf,
            &stub,
            &mut arc_cursor,
            archive.len() as u64,
            &cfg,
            None,
            &opts,
            "sfx-probe-installer",
            &mut write_part,
            &mut progress,
        )
        .expect("разрезанная сборка установщика");
        drop(write_part);
        main_buf
    } else {
        auraarc_core::sfx::build_installer(&stub, &archive, &cfg, None, None).expect("сборка установщика")
    };
    for (name, data) in &part_files {
        println!("том payload: {name} ({} байт)", data.len());
    }
    std::fs::create_dir_all(&target).expect("каталог");
    let out = PathBuf::from(&target).join("sfx-probe-installer.exe");
    std::fs::write(&out, &installer).expect("записать установщик");
    // Linux-стаб должен быть исполняемым, иначе запуск даст Permission denied
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755));
    }
    for (name, data) in &part_files {
        std::fs::write(PathBuf::from(&target).join(name), data).expect("записать том payload");
    }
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
