//! Раунд 57 (10.2): e2e-пробник иконок SFX (ручной, не для CI).
//!
//! Что проверяет:
//! 1) программная генерация тестового .ico (32bpp BMP 32x32);
//! 2) вставку .ico в заглушку через UpdateResourceW (RT_ICON + RT_GROUP_ICON)
//!    — результат проверяется обратным чтением ресурсов (RT_GROUP_ICON есть);
//! 3) Icon= в конфиге (base64) — roundtrip сериализации;
//! 4) сборку установщика с иконкой и тихий прогон установки.
//!
//! Запуск: cargo run -p auraarc-sfx --release --example icon_probe --
//!         <заглушка> <файл-источник> <каталог установки>
#[cfg(windows)]
use auraarc_core::archives::{compress_to_bytes, CompressOptions, Format};
#[cfg(windows)]
use auraarc_core::sfx::{SfxConfig, ShortcutSpec};
#[cfg(windows)]
use std::path::{Path, PathBuf};

/// Собрать минимальный валидный .ico: одна картинка 32x32 32bpp-BMP
/// (BITMAPINFOHEADER с удвоенной высотой + XOR + AND-маска).
#[cfg(windows)]
fn make_test_ico() -> Vec<u8> {
    const W: u32 = 32;
    const H: u32 = 32;
    // BITMAPINFOHEADER (40 байт), biHeight = 2*H (двойная высота — иконки)
    let mut bmp = Vec::new();
    bmp.extend_from_slice(&40u32.to_le_bytes());
    bmp.extend_from_slice(&(W as i32).to_le_bytes());
    bmp.extend_from_slice(&((2 * H) as i32).to_le_bytes());
    bmp.extend_from_slice(&1u16.to_le_bytes()); // planes
    bmp.extend_from_slice(&32u16.to_le_bytes()); // bpp
    bmp.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    bmp.extend_from_slice(&((W * H * 4) as u32).to_le_bytes()); // размер XOR
    bmp.extend_from_slice(&0i32.to_le_bytes()); // ppm
    bmp.extend_from_slice(&0i32.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes()); // палитра
    bmp.extend_from_slice(&0u32.to_le_bytes()); // важные цвета
                                                // XOR: циановый (38 C8 F8) квадрат с фиолетовым (8B 7C FF) углом, BGRA
    let mut xor = Vec::with_capacity((W * H * 4) as usize);
    for y in 0..H {
        for x in 0..W {
            let (b, g, r, a) = if x >= W / 2 && y >= H / 2 {
                (0xFF, 0x7C, 0x8B, 0xFF)
            } else {
                (0xF8, 0xC8, 0x38, 0xFF)
            };
            xor.extend_from_slice(&[b, g, r, a]);
        }
    }
    // AND-маска: 1 бит/пиксель, строки по 4 байта (32 пикселя = 32 бита),
    // 0 = непрозрачно; высота маски = H
    let and = vec![0u8; (4 * H) as usize];
    let data_len = (bmp.len() + xor.len() + and.len()) as u32;

    let mut ico = Vec::new();
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type = icon
    ico.extend_from_slice(&1u16.to_le_bytes()); // count
                                                // запись каталога: 32x32 (0x20), colors 0, planes 1, bpp 32
    ico.extend_from_slice(&[32, 32, 0, 0]);
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&32u16.to_le_bytes());
    ico.extend_from_slice(&data_len.to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes()); // 6 + 16
    ico.extend_from_slice(&bmp);
    ico.extend_from_slice(&xor);
    ico.extend_from_slice(&and);
    ico
}

#[cfg(not(windows))]
fn main() {
    eprintln!("icon_probe: вставка иконки через UpdateResourceW доступна только на Windows");
    std::process::exit(2);
}

#[cfg(windows)]
fn main() {
    main_impl();
}

#[cfg(windows)]
fn main_impl() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 3 {
        eprintln!("использование: icon_probe <stub.exe> <файл-источник> <каталог установки>");
        std::process::exit(2);
    }
    let stub = std::fs::read(&args[0]).expect("заглушка");
    let src = args[1].clone();
    let target = args[2].clone();

    // 1. Тестовый .ico — на диск (его же можно открыть в Проводнике)
    let ico_bytes = make_test_ico();
    let ico_path = std::env::temp_dir().join("auraarc_icon_probe.ico");
    std::fs::write(&ico_path, &ico_bytes).expect("записать ico");
    println!("[1] тестовый .ico сгенерирован: {}", ico_path.display());
    // разбор собственного парсера
    let entries = auraarc_core::sfx::parse_ico(&ico_bytes).expect("парсер ico");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].width, 32);
    assert_eq!(entries[0].bit_count, 32);
    println!("    parse_ico: 1 картинка 32x32 32bpp [OK]");

    // 2. Вставка .ico в заглушку через UpdateResourceW
    let work = std::env::temp_dir().join("auraarc_icon_probe.exe");
    std::fs::write(&work, &stub).expect("записать копию заглушки");
    auraarc_sfx::embed::embed_icon_in_exe(&work, &ico_bytes).expect("UpdateResourceW");
    assert!(
        auraarc_sfx::embed::has_group_icon(&work),
        "RT_GROUP_ICON не найден после вставки"
    );
    println!("[2] иконка вставлена в стаб, RT_GROUP_ICON на месте [OK]");

    // 3. Icon= в конфиге: roundtrip (base64 туда-обратно)
    use base64::Engine;
    let ico_b64 = base64::engine::general_purpose::STANDARD.encode(&ico_bytes);
    let cfg0 = SfxConfig {
        icon: ico_b64.clone(),
        ..Default::default()
    };
    let back = SfxConfig::parse(&cfg0.serialize());
    assert_eq!(back.icon, ico_b64, "Icon= потерялся при сериализации");
    assert_eq!(
        auraarc_core::sfx::ico_first_image(&ico_bytes),
        Some(entries[0].data.clone()),
    );
    println!("[3] Icon= roundtrip + ico_first_image [OK]");

    // 4. Сборка установщика из стаба С УЖЕ ВШИТОЙ иконкой (в готовый
    // установщик вставлять нельзя: UpdateResourceW переписывает PE и
    // затирает оверлей с payload/трейлером — так же делает приложение).
    // Ярлык указывает на сам установщик (у него вшита наша иконка):
    // SetIconLocation("%TARGET%\\...exe", 0).
    let payload = compress_to_bytes(
        &[PathBuf::from(&src)],
        &CompressOptions {
            auth: None,
            format: Format::SevenZip,
            level: 9,
            password: None,
            dedup: false,
            method: auraarc_core::aura::CompressMethod::Auto,
            volume_size: None,
        },
    )
    .expect("сжатие payload");
    let with_icon_stub = std::fs::read(&work).expect("прочитать стаб с иконкой");
    let cfg = SfxConfig {
        icon: ico_b64,
        // тихая установка без окон (прогресс выключен) — headless-прогон
        begin_prompt: String::new(),
        silent: true,
        progress: false,
        shortcuts: vec![ShortcutSpec {
            loc: "desktop".into(),
            name: "icon-probe".into(),
            target: "%TARGET%\\файл1.txt".into(),
            args: String::new(),
            icon: format!("%TARGET%\\{},0", exe_name(Path::new(&src))),
        }],
        ..Default::default()
    };
    let installer = auraarc_core::sfx::build_installer(&with_icon_stub, &payload, &cfg, None, None)
        .expect("сборка установщика");
    std::fs::create_dir_all(&target).expect("каталог установки");
    let out = Path::new(&target).join("icon-probe-installer.exe");
    std::fs::write(&out, &installer).expect("записать установщик");
    // контроль: трейлер установщика цел (оверлей не затронут)
    let tail = &installer[installer.len() - 64..];
    assert_eq!(
        &tail[0..8],
        b"AArcSFX1",
        "трейлер затёрт — вставка сломала оверлей"
    );
    assert!(auraarc_sfx::embed::has_group_icon(&out));
    println!("[4] установщик собран: {}", out.display());
    println!("    размер: {} байт", installer.len());

    let status = std::process::Command::new(&out)
        .arg("/S")
        .arg(format!("/D={}", target))
        .status()
        .expect("запуск установщика");
    println!(
        "    код выхода установщика: {}",
        status.code().unwrap_or(-1)
    );
    println!("    содержимое каталога:");
    for e in std::fs::read_dir(&target).unwrap() {
        println!("      {}", e.unwrap().path().display());
    }
    println!(
        "итог: проверь exe/ярлык в Проводнике — иконка 32x32 циановый квадрат с фиолетовым углом"
    );
}

/// Имя файла-источника в каталоге установки (для ярлыка).
#[cfg(windows)]
fn exe_name(target: &Path) -> String {
    target
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "файл1.txt".into())
}
