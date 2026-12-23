//! Сборка релизного установщика AuraArc (Windows) из заготовок:
//! стаб auraarc-sfx (профиль sfxfull) + payload из трёх бинарей в корне
//! (AuraArc.exe, auraarc-sfx.exe, auraarc-sfx-lite.exe) + конфиг как у
//! релизного AuraArc_*.Installer.exe (заголовки, %LocalAppData%\AuraArc,
//! ярлыки рабочего стола и меню «Пуск», лицензия, фоновая картинка).
//!
//! Запуск:
//!   cargo run --release -p auraarc-core --example mk_installer --
//!     <stub-auraarc-sfx.exe> <payload-dir> <out-installer.exe> \
//!     <installer.bmp> <License.md>
//!
//! Используется локальной пересборкой и GitHub Actions (release.yml).
use auraarc_core::archives::{compress_to_bytes, CompressMethod, CompressOptions, Format};
use auraarc_core::sfx::{build_installer, RegistrySpec, ShortcutSpec, SfxConfig};
use std::path::PathBuf;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let need = "mk_installer <stub> <payload-dir> <out> <installer.bmp> <License.md>";
    if args.len() < 5 {
        eprintln!("usage: {need}");
        std::process::exit(2);
    }
    let stub_path = PathBuf::from(&args[0]);
    let payload_dir = PathBuf::from(&args[1]);
    let out_path = PathBuf::from(&args[2]);
    let image_path = PathBuf::from(&args[3]);
    let license_path = PathBuf::from(&args[4]);

    // payload: три бинаря в корне (как в релизном установщике)
    let mut sources: Vec<PathBuf> = Vec::new();
    for name in ["AuraArc.exe", "auraarc-sfx.exe", "auraarc-sfx-lite.exe", "uninstall.exe"] {
        let p = payload_dir.join(name);
        assert!(p.is_file(), "payload: нет файла {}", p.display());
        sources.push(p);
    }
    let archive = compress_to_bytes(
        &sources,
        &CompressOptions {
            auth: None,
            format: Format::Aura,
            level: 22,
            password: None,
            dedup: false,
            method: CompressMethod::Lzma2,
            volume_size: None,
        },
    )
    .expect("сжатие payload");

    let image_bmp = std::fs::read(&image_path).expect("installer.bmp");
    use base64::Engine as _;
    let image = base64::engine::general_purpose::STANDARD.encode(&image_bmp);
    let license = std::fs::read_to_string(&license_path).expect("License.md");

    let cfg = SfxConfig {
        light: false,
        title: "AuraArc Установщик".into(),
        begin_prompt: "Установить приложение?".into(),
        extract_title: "AuraArc Установщик".into(),
        install_path: "%LocalAppData%\\AuraArc*".into(),
        run_programs: vec!["\"%TARGET%\\AuraArc.exe\"".into()],
        run_wait: false,
        shortcuts: vec![
            ShortcutSpec {
                loc: "desktop".into(),
                name: "AuraArc".into(),
                target: "%TARGET%\\AuraArc.exe".into(),
                args: String::new(),
                icon: "%TARGET%\\AuraArc.exe".into(),
            },
            ShortcutSpec {
                loc: "startmenu".into(),
                name: "AuraArc".into(),
                target: "%TARGET%\\AuraArc.exe".into(),
                args: String::new(),
                icon: "%TARGET%\\AuraArc.exe".into(),
            },
        ],
        finish_message: String::new(),
        auto_start: false,
        silent: false,
        overwrite: 1,
        delete_temp: false,
        elevation: true,
        progress: true,
        module: "glass".into(),
        image,
        icon: String::new(),
        readme: String::new(),
        license,
        password_hint: String::new(),
        license_keys: Vec::new(),
        payload_file: String::new(),
        volume_files: Vec::new(),
        volume_size: 0,
        payload_total: 0,
        volume_hashes: Vec::new(),
        volume_lens: Vec::new(),
        language: "ru".into(),
        registry: vec![
            // .aura file association
            RegistrySpec {
                hive: "HKCR".into(),
                key: ".aura".into(),
                name: String::new(),
                value_type: "REG_SZ".into(),
                value: "AuraArc.Archive".into(),
            },
            RegistrySpec {
                hive: "HKCR".into(),
                key: "AuraArc.Archive".into(),
                name: String::new(),
                value_type: "REG_SZ".into(),
                value: "AuraArc Archive".into(),
            },
            RegistrySpec {
                hive: "HKCR".into(),
                key: "AuraArc.Archive\\DefaultIcon".into(),
                name: String::new(),
                value_type: "REG_SZ".into(),
                value: "%TARGET%\\AuraArc.exe,0".into(),
            },
            RegistrySpec {
                hive: "HKCR".into(),
                key: "AuraArc.Archive\\shell\\open\\command".into(),
                name: String::new(),
                value_type: "REG_SZ".into(),
                value: "\"%TARGET%\\AuraArc.exe\" \"%1\"".into(),
            },
            // Context menu for all files
            RegistrySpec {
                hive: "HKCR".into(),
                key: "*\\shell\\AuraArc".into(),
                name: String::new(),
                value_type: "REG_SZ".into(),
                value: "Open with AuraArc".into(),
            },
            RegistrySpec {
                hive: "HKCR".into(),
                key: "*\\shell\\AuraArc\\command".into(),
                name: String::new(),
                value_type: "REG_SZ".into(),
                value: "\"%TARGET%\\AuraArc.exe\" \"%1\"".into(),
            },
            // Context menu for directories
            RegistrySpec {
                hive: "HKCR".into(),
                key: "Directory\\shell\\AuraArc".into(),
                name: String::new(),
                value_type: "REG_SZ".into(),
                value: "Compress with AuraArc".into(),
            },
            RegistrySpec {
                hive: "HKCR".into(),
                key: "Directory\\shell\\AuraArc\\command".into(),
                name: String::new(),
                value_type: "REG_SZ".into(),
                value: "\"%TARGET%\\AuraArc.exe\" \"%1\"".into(),
            },
            // App registration in HKLM
            RegistrySpec {
                hive: "HKLM".into(),
                key: "Software\\AuraArc".into(),
                name: "InstallPath".into(),
                value_type: "REG_SZ".into(),
                value: "%TARGET%".into(),
            },
            RegistrySpec {
                hive: "HKLM".into(),
                key: "Software\\AuraArc".into(),
                name: "Version".into(),
                value_type: "REG_SZ".into(),
                value: "0.3.31-rc".into(),
            },
        ],
        // Раунд 66 (10.6): создать деинсталлятор.
        uninstall: true,
        uninstall_name: "uninstall.exe".into(),
        config_mac: String::new(),
    };

    let stub = std::fs::read(&stub_path).expect("стаб auraarc-sfx.exe");
    let installer = build_installer(&stub, &archive, &cfg, None, None).expect("сборка установщика");
    std::fs::write(&out_path, &installer).expect("запись установщика");
    println!("установщик: {} ({} байт)", out_path.display(), installer.len());
}
