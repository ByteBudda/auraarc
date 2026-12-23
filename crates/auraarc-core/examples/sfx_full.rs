//! Полный пробник SFX: сборка установщика с кириллицей во всех полях
//! (RunProgram, ярлык, readme) и тихая установка с проверкой результата.
//! Запуск: cargo run -p auraarc-core --release --example sfx_full --
//!         <заглушка-стаб> [ui]
use auraarc_core::archives::{compress_to_bytes, CompressOptions, Format};
use auraarc_core::sfx::{read_installer_config, SfxConfig, ShortcutSpec};
use std::path::PathBuf;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let stub_path = args
        .first()
        .cloned()
        .unwrap_or_else(|| "C:/Users/ByteBudda/Desktop/AuraArc/bin/auraarc-sfx.exe".into());
    let ui_mode = args.iter().any(|a| a == "ui");

    // рабочие каталоги
    let work = std::env::temp_dir().join("auraarc_sfx_full_test");
    let _ = std::fs::remove_dir_all(&work);
    let payload_dir = work.join("payload");
    let target = std::env::temp_dir().join("AuraArcSfxTest");
    let _ = std::fs::remove_dir_all(&target);
    std::fs::create_dir_all(&payload_dir).expect("payload");
    std::fs::create_dir_all(&target).expect("target");

    // payload: кириллические имена, вложенный каталог; в архив кладём
    // СОДЕРЖИМОЕ payload (как страница SFX — выбранные файлы и папки)
    std::fs::write(
        payload_dir.join("Программа.bat"),
        "@echo off\r\necho установлен > \"%~dp0ran_ok.txt\"\r\n",
    )
    .expect("bat");
    std::fs::write(payload_dir.join("Тест.txt"), "кириллический текст\n").expect("txt");
    let sub = payload_dir.join("Вложенная папка");
    std::fs::create_dir_all(&sub).expect("sub");
    std::fs::write(sub.join("файл в папке.txt"), "вложение\n").expect("sub file");

    let sources: Vec<PathBuf> = ["Программа.bat", "Тест.txt", "Вложенная папка"]
        .iter()
        .map(|n| payload_dir.join(n))
        .collect();

    let archive = compress_to_bytes(
        &sources,
        &CompressOptions {
            auth: None,
            // раунд 56: payload — свой движок .aura + шифрование паролем
            format: Format::Aura,
            level: 9,
            password: Some("пароль123".into()),
            dedup: false,
            method: auraarc_core::aura::CompressMethod::Hybr,
            volume_size: None,
        },
    )
    .expect("сжатие");

    let cfg = SfxConfig {
        light: false,
        title: "AuraArc Тест-Установщик".into(),
        begin_prompt: "Установить тестовое приложение?".into(),
        extract_title: "Распаковка…".into(),
        install_path: format!("{}*", target.display()),
        run_programs: vec!["\"%TARGET%\\Программа.bat\"".into()],
        run_wait: true,
        shortcuts: vec![ShortcutSpec {
            loc: "desktop".into(),
            name: "Проба SFX".into(),
            target: "%TARGET%\\Тест.txt".into(),
            args: String::new(),
            icon: String::new(),
        }],
        finish_message: "Установка успешно завершена!".into(),
        auto_start: true,
        silent: !ui_mode,
        overwrite: 1,
        delete_temp: false,
        elevation: false,
        progress: false,
        module: "glass".into(),
        image: String::new(),
        icon: String::new(),
        readme: "Спасибо, что используете AuraArc!".into(),
        license: String::new(),
        // раунд 56: пароль payload + лицензионный ключ
        password_hint: "1".into(),
        license_keys: vec![auraarc_core::sfx::license_key_hash("AURA-2026-KEY")],
        // Раунд 59 (10.5): поля payload заполняет сборщик срезов.
        payload_file: String::new(),
        volume_files: Vec::new(),
        volume_size: 0,
        payload_total: 0,
        volume_hashes: Vec::new(),
        volume_lens: Vec::new(),
        language: "ru".into(),
        registry: Vec::new(),
        // Раунд 66 (10.6): деинсталлятор не создаём в этом примере.
        uninstall: false,
        uninstall_name: String::new(),
        config_mac: String::new(),
    };

    let stub = std::fs::read(&stub_path).expect("заглушка auraarc-sfx.exe");
    let installer = auraarc_core::sfx::build_installer(&stub, &archive, &cfg, None, None)
        .expect("сборка установщика");
    let out = work.join("AuraArc_Setup.exe");
    std::fs::write(&out, &installer).expect("запись установщика");
    println!("установщик: {}", out.display());

    // контроль: конфиг читается и кириллица не искажена
    let cfg_back = read_installer_config(&installer).expect("конфиг читается");
    let parsed = auraarc_core::sfx::SfxConfig::parse(&cfg_back);
    println!("config: title='{}'", parsed.title);
    println!("config: run_programs={:?}", parsed.run_programs);
    println!("config: shortcuts={:?}", parsed.shortcuts);
    println!("config: readme='{}'", parsed.readme);
    println!(
        "config: password_hint='{}' keys={} ",
        parsed.password_hint,
        parsed.license_keys.len()
    );

    let check = |p: &str, cond: bool| {
        println!(
            "{} {p}",
            if cond {
                "[OK]".to_string()
            } else {
                "[FAIL]".to_string()
            }
        );
    };

    // раунд 56: без ключа/пароля установка не выполняется (код 1602)
    let try_run = |args: &[&str]| -> i32 {
        let mut cmd = std::process::Command::new(&out);
        cmd.args(args);
        cmd.status()
            .expect("запуск установщика")
            .code()
            .unwrap_or(-1)
    };
    let c1 = try_run(&["/S", &format!("/D={}", target.display())]);
    check("без /KEY и /P → отказ (1602)", c1 == 1602);
    let c2 = try_run(&[
        "/S",
        &format!("/D={}", target.display()),
        "/KEY=НЕВЕРНЫЙ-КЛЮЧ",
    ]);
    check("неверный /KEY → отказ (1602)", c2 == 1602);

    // тихая установка с верным ключом и паролем
    let c3 = try_run(&[
        "/S",
        &format!("/D={}", target.display()),
        "/KEY=AURA-2026-KEY",
        "/P=пароль123",
    ]);
    println!("код выхода: {c3}");
    check("верный /KEY+/P → код 0", c3 == 0);

    // проверки
    check(
        "ran_ok.txt (RunProgram с кириллицей)",
        target.join("ran_ok.txt").exists(),
    );
    check("Тест.txt", target.join("Тест.txt").exists());
    check(
        "Вложенная папка/файл в папке.txt",
        target
            .join("Вложенная папка")
            .join("файл в папке.txt")
            .exists(),
    );
    let link = std::env::var("USERPROFILE")
        .map(|h| PathBuf::from(h).join("Desktop").join("Проба SFX.lnk"))
        .unwrap();
    check("ярлык «Проба SFX.lnk» на рабочем столе", link.exists());

    // содержимое цели
    for e in std::fs::read_dir(&target).unwrap().flatten() {
        println!("  файл: {}", e.path().display());
    }
}
