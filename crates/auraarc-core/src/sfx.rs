//! Собственный SFX-модуль AuraArc: конфигурация установщика, трейлер
//! и сборка самораспаковывающегося установщика.
//!
//! Формат файла установщика (после PE-кода заглушки):
//!   [7z.dll blob (опционально)] [7z-архив] [конфиг UTF-8] [трейлер 64 байта]
//!
//! Трейлер:
//!   0..8   magic "AArcSFX1"
//!   8..16  dll_offset   (0 = не встроена)
//!   16..24 dll_len
//!   24..32 arc_offset
//!   32..40 arc_len
//!   40..48 cfg_offset
//!   48..56 cfg_len
//!   56..60 flags (bit0 = встроена 7z.dll)
//!   60..64 crc32 (по dll+arc+cfg)
//!
//! Конфиг — UTF-8, строки `Key="Value"` с экранированием `\` и `"`,
//! между маркерами ;;!@AuraArcInstall@!UTF-8! и ;;!@AuraArcInstallEnd@!.

pub const SFX_MAGIC: [u8; 8] = *b"AArcSFX1";
pub const SFX_MAGIC_V2: [u8; 8] = *b"AArcSFX2";
pub const TRAILER_SIZE: usize = 64;
pub const TRAILER_SIZE_V2: usize = 72; // +8 bytes sig_len
pub const FLAG_EMBED_DLL: u32 = 0x1;
/// Раунд 59 (10.5): payload разрезан на срезы; в файле установщика лежит
/// только первый срез (`arc_len` = его длина), остальные — соседними
/// файлами из `SfxConfig.volume_files`.
pub const FLAG_PAYLOAD_MULTI: u32 = 0x2;
/// Раунд 59 (10.5): payload полностью внешний (`arc_len` = 0; рядом с exe —
/// `payload_file` (один файл) или набор `volume_files` при MULTI).
pub const FLAG_PAYLOAD_EXTERNAL: u32 = 0x4;
/// Раунд 68: установщик подписан (CMS detached signature в overlay
/// между конфигом и трейлером). Трейлер V2 имеет поле sig_len.
pub const FLAG_HAS_SIGNATURE: u32 = 0x8;

/// Магик секции подписи в overlay (после конфига, перед трейлером).
const SIG_SECTION_MAGIC: [u8; 4] = *b"SIG1";

use crate::signer::Signer;

pub const CFG_BEGIN: &str = ";;!@AuraArcInstall@!UTF-8!";
pub const CFG_END: &str = ";;!@AuraArcInstallEnd@!";

// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct ShortcutSpec {
    /// "desktop" | "startmenu"
    pub loc: String,
    pub name: String,
    pub target: String,
    pub args: String,
    /// Раунд 57: иконка ярлыка — "путь[,индекс]" (переменные окружения
    /// и %TARGET% поддерживаются; "" — иконка берётся от target).
    pub icon: String,
}

/// Раунд 67 (10.7): запись в реестр Windows (или эквивалент на unix).
#[derive(Clone, Debug, PartialEq)]
pub struct RegistrySpec {
    /// Ветка реестра: "HKLM" | "HKCU" | "HKCR" | "HKU".
    pub hive: String,
    /// Путь к ключу, например "Software\\MyApp".
    pub key: String,
    /// Имя значения; "" — значение по умолчанию.
    pub name: String,
    /// Тип значения: "REG_SZ" | "REG_DWORD" | "REG_EXPAND_SZ" | "REG_MULTI_SZ".
    pub value_type: String,
    /// Значение (для REG_DWORD — десятичная строка).
    pub value: String,
}

/// Модель конфигурации установщика AuraArc.
#[derive(Clone, Debug, PartialEq)]
pub struct SfxConfig {
    pub title: String,
    pub begin_prompt: String,      // "" — без вопроса
    pub extract_title: String,     // заголовок окна прогресса
    pub install_path: String,      // с переменными окружения; "*" в конце — спросить пользователя
    pub run_programs: Vec<String>, // относительно каталога установки; %TARGET% — путь установки
    pub run_wait: bool,            // ждать завершения RunProgram
    pub shortcuts: Vec<ShortcutSpec>,
    /// Раунд 67 (10.7): записи в реестр (hive,key,name,type,value).
    pub registry: Vec<RegistrySpec>,
    pub finish_message: String, // "" — без сообщения
    pub auto_start: bool,       // запустить RunProgram после закрытия
    pub silent: bool,           // без диалогов
    pub overwrite: u32,         // 0 — спрашивать, 1 — перезаписывать, 2 — пропускать
    pub delete_temp: bool,
    pub elevation: bool, // запуск с правами администратора
    pub progress: bool,  // показывать окно прогресса
    pub module: String,  // SFX-модуль: "glass" | "classic"
    /// Раунд 55: тема установщика (светлая/тёмная) — фиксируется в конфиге
    /// при сборке (по settings.dark_theme); старые конфиги — как модуль.
    pub light: bool,
    pub image: String, // фоновая картинка карточки: base64 BMP ("" — нет)
    /// Раунд 57: иконка окон установщика — base64 PNG или ICO ("" — нет).
    /// Стаб делает HICON через CreateIconFromResourceEx → WM_SETICON.
    pub icon: String,
    pub readme: String,  // README-текст ("" — нет)
    pub license: String, // текст лицензии ("" — нет)
    /// Раунд 56: пароль payload (подсказка/подпись диалога; "" — без пароля,
    /// "1" — пароль есть, стандартный текст вопроса)
    pub password_hint: String,
    /// Раунд 56: лицензионные ключи — BLAKE3-хэши нормализованного ввода
    /// (hex, lowercase); пусто — ключ не требуется
    pub license_keys: Vec<String>,
    /// Раунд 59 (10.5): внешний однофайловый payload — имя файла рядом
    /// с установщиком (только имя, без каталога; "" — не внешний).
    pub payload_file: String,
    /// Раунд 59 (10.5): имена соседних файлов срезов payload (только имена).
    /// При «вшит только первый том» — срезы 2..N; при внешнем многотомном —
    /// все срезы 1..N.
    pub volume_files: Vec<String>,
    /// Раунд 59 (10.5): размер среза payload в байтах (последний срез может
    /// быть короче); 0 — payload не разрезан.
    pub volume_size: u64,
    /// Раунд 59 (10.5): полная длина собранного .aura (сумма срезов);
    /// 0 — не задана (старые конфиги).
    pub payload_total: u64,
    /// Раунд 59 (10.5): BLAKE3 (hex) каждого среза по порядку; при внешнем
    /// однофайловом payload — один хэш всего файла. Пусто — без проверки.
    pub volume_hashes: Vec<String>,
    /// Раунд 59 (10.5): точные длины срезов по порядку (для неравномерных
    /// исходных томов готового .aura); пусто — равномерный `volume_size`.
    pub volume_lens: Vec<u64>,
    /// Раунд 59 (10.8): язык карточек установщика — «ru» | «en»;
    /// "" — автоопределение по системной локали при запуске стаба.
    pub language: String,
    /// Раунд 66 (10.6): создавать ли деинсталлятор (записать manifest.json,
    /// uninstall.exe, ключ Uninstall в реестре).
    pub uninstall: bool,
    /// Раунд 66 (10.6): имя uninstall.exe (по умолчанию "uninstall.exe").
    pub uninstall_name: String,
    /// Аудит 2026-12-13 (К-4): BLAKE3 keyed-хэш от сериализованного конфига.
    /// Ключ — константа ядра SFX. Позволяет обнаружить подмену конфига с
    /// пересчётом CRC32 (CRC32 не криптостойкий). Пусто — без проверки MAC.
    pub config_mac: String,
}

impl Default for SfxConfig {
    fn default() -> Self {
        Self {
            title: "AuraArc Установщик".into(),
            begin_prompt: "Установить приложение?".into(),
            extract_title: "Установка…".into(),
            install_path: "%LocalAppData%\\AuraArc*".into(),
            run_programs: Vec::new(),
            run_wait: true,
            shortcuts: Vec::new(),
            registry: Vec::new(),
            finish_message: String::new(),
            auto_start: true,
            silent: false,
            overwrite: 1,
            delete_temp: false,
            elevation: false,
            progress: true,
            module: "glass".into(),
            light: false,
            image: String::new(),
            icon: String::new(),
            readme: String::new(),
            license: String::new(),
            password_hint: String::new(),
            license_keys: Vec::new(),
            payload_file: String::new(),
            volume_files: Vec::new(),
            volume_size: 0,
            payload_total: 0,
            volume_hashes: Vec::new(),
            volume_lens: Vec::new(),
            language: String::new(),
            uninstall: false,
            uninstall_name: String::new(),
            config_mac: String::new(),
        }
    }
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        // запятая — разделитель полей Shortcut, экранируем её же
        .replace(',', "\\,")
        // управляющие переносы — иначе реальный \r\n разорвёт строку конфига
        .replace('\r', "\\r")
        .replace('\n', "\\n")
}

fn add_line(s: &mut String, k: &str, v: &str) {
    if !v.is_empty() {
        s.push_str(&format!("{k}=\"{}\"\r\n", escape(v)));
    }
}

impl SfxConfig {
    /// Сериализация конфигурации в текстовый блок.
    pub fn serialize(&self) -> String {
        let mut s = String::new();
        s.push_str(CFG_BEGIN);
        s.push_str("\r\n");
        add_line(&mut s, "Title", &self.title);
        add_line(&mut s, "BeginPrompt", &self.begin_prompt);
        add_line(&mut s, "ExtractTitle", &self.extract_title);
        add_line(&mut s, "InstallPath", &self.install_path);
        for (i, rp) in self.run_programs.iter().enumerate() {
            let key = if i == 0 {
                "RunProgram".to_string()
            } else {
                format!("RunProgram{}", i + 1)
            };
            add_line(&mut s, &key, rp);
        }
        if self.run_wait {
            s.push_str("RunProgramWait=\"1\"\r\n");
        }
        for sc in &self.shortcuts {
            // каждое поле экранируется отдельно: запятые внутри поля
            // превращаются в \, и не ломают разбор loc,name,target,args
            // Раунд 57: пятое поле (иконка ярлыка) — только если задано,
            // старые конфиги/стабы остаются совместимы
            let mut v = format!(
                "{},{},{},{}",
                escape(&sc.loc),
                escape(&sc.name),
                escape(&sc.target),
                escape(&sc.args)
            );
            if !sc.icon.is_empty() {
                v.push(',');
                v.push_str(&escape(&sc.icon));
            }
            s.push_str(&format!("Shortcut=\"{v}\"\r\n"));
        }
        for r in &self.registry {
            // Формат: Registry="hive,key,name,type,value"
            let mut v = format!(
                "{},{},{},{}",
                escape(&r.hive),
                escape(&r.key),
                escape(&r.name),
                escape(&r.value_type),
            );
            v.push(',');
            v.push_str(&escape(&r.value));
            s.push_str(&format!("Registry=\"{v}\"\r\n"));
        }
        add_line(&mut s, "FinishMessage", &self.finish_message);
        if self.auto_start {
            s.push_str("AutoStart=\"1\"\r\n");
        }
        if self.silent {
            s.push_str("Silent=\"1\"\r\n");
        }
        s.push_str(&format!("Overwrite=\"{}\"\r\n", self.overwrite));
        if self.delete_temp {
            s.push_str("DeleteTemp=\"1\"\r\n");
        }
        if self.elevation {
            s.push_str("Elevation=\"1\"\r\n");
        }
        if self.progress {
            // Раунд 58 (43): \r\n обязателен — голый \n приклеивал следующую
            // строку (Module=) к значению Progress, парсер терял оба ключа и
            // окно прогресса SFX не включалось никогда (аудит K-1).
            s.push_str("Progress=\"1\"\r\n");
        }
        if !self.module.is_empty() {
            add_line(&mut s, "Module", &self.module);
        }
        // Light пишем всегда: иначе для module=classic + light=false
        // парсер применит старый fallback «тема по модулю»
        add_line(&mut s, "Light", if self.light { "1" } else { "0" });
        if !self.image.is_empty() {
            add_line(&mut s, "Image", &self.image);
        }
        if !self.icon.is_empty() {
            add_line(&mut s, "Icon", &self.icon);
        }
        if !self.readme.is_empty() {
            add_line(&mut s, "Readme", &self.readme);
        }
        if !self.license.is_empty() {
            add_line(&mut s, "License", &self.license);
        }
        add_line(&mut s, "PasswordHint", &self.password_hint);
        for k in &self.license_keys {
            add_line(&mut s, "LicenseKey", k);
        }
        // Раунд 59 (10.5/10.8): размещение payload и язык карточек.
        // Пустые значения не пишем — старые конфиги/стабы не замечают ключей.
        add_line(&mut s, "PayloadFile", &self.payload_file);
        for f in &self.volume_files {
            if !f.is_empty() {
                add_line(&mut s, "VolumeFile", f);
            }
        }
        if self.volume_size > 0 {
            s.push_str(&format!("VolumeSize=\"{}\"\r\n", self.volume_size));
        }
        if self.payload_total > 0 {
            s.push_str(&format!("PayloadTotal=\"{}\"\r\n", self.payload_total));
        }
        for h in &self.volume_hashes {
            if !h.is_empty() {
                add_line(&mut s, "VolumeHash", h);
            }
        }
        for len in &self.volume_lens {
            s.push_str(&format!("VolumeLen=\"{len}\"\r\n"));
        }
        add_line(&mut s, "Language", &self.language);
        if self.uninstall {
            s.push_str("Uninstall=\"1\"\r\n");
        }
        if !self.uninstall_name.is_empty() {
            add_line(&mut s, "UninstallName", &self.uninstall_name);
        }
        // Аудит 2026-12-13 (К-4): MAC конфига — BLAKE3 keyed от байт конфига
        // (без самого поля ConfigMac), ключ — константа ядра SFX. Позволяет
        // обнаружить подмену конфига с пересчётом CRC32.
        let mac = config_mac(s.as_bytes());
        add_line(&mut s, "ConfigMac", &mac);
        s.push_str(CFG_END);
        s.push_str("\r\n");
        s
    }

    /// Разбор текстового блока конфигурации (обратная операция к `serialize`).
    ///
    /// Формат: строки `Key="Value"`, комментарии и маркеры (`;;!@…`) пропускаются.
    /// Поля `Shortcut=loc,name,target,args` разделяются по **сырому** значению
    /// (до unescape): запятая внутри поля записана как `\,` и не ломает разбор.
    pub fn parse(block: &str) -> Self {
        // нейтральное состояние разбора: отсутствующая строка не должна
        // наследовать «умные» дефолты модели (run_wait=true, overwrite=1…)
        // Раунд 58 (44): аудит K-11 — нумерованные RunProgram2..N собираются
        // по номеру, а не по порядку строк в конфиге (ручная правка не
        // меняет порядок запуска)
        let mut indexed_rps: Vec<(usize, String)> = Vec::new();
        let mut s = Self {
            title: String::new(),
            begin_prompt: String::new(),
            extract_title: String::new(),
            install_path: String::new(),
            run_programs: Vec::new(),
            run_wait: false,
            shortcuts: Vec::new(),
            registry: Vec::new(),
            finish_message: String::new(),
            auto_start: false,
            silent: false,
            overwrite: 0,
            delete_temp: false,
            elevation: false,
            progress: false,
            module: String::new(),
            image: String::new(),
            icon: String::new(),
            readme: String::new(),
            license: String::new(),
            password_hint: String::new(),
            license_keys: Vec::new(),
            payload_file: String::new(),
            volume_files: Vec::new(),
            volume_size: 0,
            payload_total: 0,
            volume_hashes: Vec::new(),
            volume_lens: Vec::new(),
            language: String::new(),
            uninstall: false,
            uninstall_name: String::new(),
            config_mac: String::new(),
            // раунд 55: если ключа Light нет — тема по модулю (старые конфиги)
            light: true,
        };
        let mut light_seen = false;
        for raw in block.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let key = k.trim().to_string();
            // снять ровно одну пару кавычек (trim_matches съел бы и экранированную
            // \" на краю значения); сырое значение — для Shortcut
            let mut raw_value = v.trim();
            raw_value = raw_value.strip_prefix('"').unwrap_or(raw_value);
            raw_value = raw_value.strip_suffix('"').unwrap_or(raw_value);
            let raw_value = raw_value.to_string();
            let value = unescape(&raw_value);
            match key.as_str() {
                "Title" => s.title = value,
                "BeginPrompt" => s.begin_prompt = value,
                "ExtractTitle" => s.extract_title = value,
                "InstallPath" => s.install_path = value,
                "RunProgram" => {
                    if !value.is_empty() {
                        indexed_rps.push((1, value));
                    }
                }
                _ if key.starts_with("RunProgram") && key != "RunProgramWait" => {
                    if let Some(n) = key
                        .strip_prefix("RunProgram")
                        .and_then(|suffix| suffix.parse::<usize>().ok())
                    {
                        if n >= 2 && !value.is_empty() {
                            indexed_rps.push((n, value));
                        }
                    }
                }
                "RunProgramWait" => s.run_wait = value == "1",
                "Shortcut" => {
                    let fields = split_shortcut_fields(&raw_value);
                    if fields.len() >= 3 {
                        let un = |p: &str| unescape(p.trim());
                        s.shortcuts.push(ShortcutSpec {
                            loc: un(&fields[0]),
                            name: un(&fields[1]),
                            target: un(&fields[2]),
                            args: fields
                                .get(3)
                                .map(|p| unescape(p.trim()))
                                .unwrap_or_default(),
                            // раунд 57: 5-е поле — иконка ярлыка (опционально;
                            // старые конфиги из 4 полей — пустая иконка)
                            icon: fields
                                .get(4)
                                .map(|p| unescape(p.trim()))
                                .unwrap_or_default(),
                        });
                    }
                }
                "Registry" => {
                    let fields = split_shortcut_fields(&raw_value);
                    if fields.len() >= 5 {
                        let un = |p: &str| unescape(p.trim());
                        s.registry.push(RegistrySpec {
                            hive: un(&fields[0]),
                            key: un(&fields[1]),
                            name: un(&fields[2]),
                            value_type: un(&fields[3]),
                            value: un(&fields[4]),
                        });
                    }
                }
                "FinishMessage" => s.finish_message = value,
                "AutoStart" => s.auto_start = value == "1",
                "Silent" => s.silent = value == "1",
                // невалидное значение — самый безопасный режим «спрашивать»
                "Overwrite" => s.overwrite = value.parse().unwrap_or(0),
                "DeleteTemp" => s.delete_temp = value == "1",
                "Elevation" => s.elevation = value == "1",
                "Progress" => s.progress = value == "1",
                "Module" => s.module = value,
                "Light" => {
                    s.light = value == "1";
                    light_seen = true;
                }
                "Image" => s.image = value,
                // раунд 57: иконка окон установщика (base64 PNG/ICO)
                "Icon" => s.icon = value,
                "Readme" => s.readme = value,
                "License" => s.license = value,
                "PasswordHint" => s.password_hint = value,
                "LicenseKey" if !value.is_empty() => {
                    s.license_keys.push(value.to_lowercase());
                }
                // Раунд 59 (10.5/10.8): размещение payload и язык.
                "PayloadFile" => s.payload_file = value,
                "VolumeFile" if !value.is_empty() => {
                    s.volume_files.push(value);
                }
                "VolumeSize" => s.volume_size = value.parse().unwrap_or(0),
                "PayloadTotal" => s.payload_total = value.parse().unwrap_or(0),
                "VolumeHash" if !value.is_empty() => {
                    s.volume_hashes.push(value.to_lowercase());
                }
                "VolumeLen" => {
                    if let Ok(n) = value.parse::<u64>() {
                        s.volume_lens.push(n);
                    }
                }
                "Language" => s.language = value,
                "Uninstall" => s.uninstall = value == "1",
                "UninstallName" => s.uninstall_name = value,
                "ConfigMac" => s.config_mac = value,
                _ => {}
            }
        }
        // порядок запуска — по номеру суффикса (RunProgram = 1)
        indexed_rps.sort_by_key(|(index, _)| *index);
        s.run_programs = indexed_rps.into_iter().map(|(_, v)| v).collect();
        if !light_seen {
            // старые конфиги: классический модуль был светлым
            s.light = s.module == "classic";
        }
        if s.title.is_empty() {
            s.title = "AuraArc".into();
        }
        s
    }
}

/// Раунд 56: нормализация ввода лицензионного ключа — без пробелов,
/// дефисов/подчёркиваний, верхний регистр. Хэш от нормализованного вида.
fn key_normalize(input: &str) -> String {
    input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
        .flat_map(|c| c.to_uppercase())
        .collect()
}

/// Аудит 2026-12-13 (В-8): формат v2 — `v2$<salt_hex>$<hash_hex>`,
/// Argon2id(нормализованный ключ, случайная соль 16 Б на каждый ключ).
/// Раньше — несолёный быстрый BLAKE3: словарные ключи перебирались
/// офлайн по одному установщику за миллисекунды на догадку.
/// Старые записи (голый hex BLAKE3) по-прежнему принимаются при проверке
/// (совместимость со собранными установщиками) — см. `license_key_ok`.
const LICENSE_ARGON2_M_KIB: u32 = 19456;
const LICENSE_ARGON2_T: u32 = 2;
const LICENSE_ARGON2_P: u32 = 1;

fn license_derive(norm: &str, salt: &[u8]) -> Option<[u8; 32]> {
    use argon2::Argon2;
    let params = argon2::Params::new(
        LICENSE_ARGON2_M_KIB,
        LICENSE_ARGON2_T,
        LICENSE_ARGON2_P,
        Some(32),
    )
    .ok()?;
    let a2 = Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = [0u8; 32];
    a2.hash_password_into(norm.as_bytes(), salt, &mut out)
        .ok()?;
    Some(out)
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let b = s.as_bytes();
    for i in (0..b.len()).step_by(2) {
        let hi = char::from(b[i]).to_digit(16)? as u8;
        let lo = char::from(b[i + 1]).to_digit(16)? as u8;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

/// Хэш лицензионного ключа для конфига установщика (формат v2, см. выше).
/// Сам ключ в exe не попадает — только солёный Argon2id-хэш.
pub fn license_key_hash(input: &str) -> String {
    let norm = key_normalize(input);
    let mut salt = [0u8; 16];
    if getrandom::getrandom(&mut salt).is_err() {
        // Катастрофический сбой системного RNG: детерминированная соль из
        // самого ключа (уникальна на значение, перебор всё равно платит
        // Argon2 на догадку) — лучше, чем паника или нулевой вектор.
        let h = blake3::hash(norm.as_bytes());
        salt.copy_from_slice(&h.as_bytes()[..16]);
    }
    match license_derive(&norm, &salt) {
        Some(hash) => format!("v2${}${}", hex_lower(&salt), hex_lower(&hash)),
        // Argon2 недоступен (не должно случаться на валидных параметрах) —
        // легаси-формат, который проверка по-прежнему понимает.
        None => blake3::hash(norm.as_bytes()).to_hex().to_string(),
    }
}

/// Сравнение байтов без раннего выхода.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Проверка ключа по списку хэшей из конфига. Пустой список = любой ввод.
/// Принимает записи v2 (соль+Argon2id) и легаси (голый BLAKE3-hex).
pub fn license_key_ok(keys: &[String], input: &str) -> bool {
    if keys.is_empty() {
        return true;
    }
    let norm = key_normalize(input);
    if norm.is_empty() {
        return false;
    }
    // Легаси-кандидат считаем один раз, только если список его содержит.
    let legacy_h = blake3::hash(norm.as_bytes()).to_hex().to_string();
    keys.iter().any(|stored| {
        if let Some(rest) = stored.strip_prefix("v2$") {
            let mut parts = rest.split('$');
            let (Some(salt_hex), Some(hash_hex), None) = (parts.next(), parts.next(), parts.next())
            else {
                return false;
            };
            let (Some(salt), Some(expected)) = (hex_decode(salt_hex), hex_decode(hash_hex)) else {
                return false;
            };
            match license_derive(&norm, &salt) {
                Some(got) => ct_eq(&got, &expected),
                None => false,
            }
        } else {
            stored.eq_ignore_ascii_case(&legacy_h)
        }
    })
}

/// Аудит 2026-12-13 (К-4): BLAKE3 keyed-хэш от байт конфигурации установщика.
/// Ключ — константа ядра SFX (не лежит в конфиге), поэтому подменить конфиг
/// с пересчётом CRC32 недостаточно: нужен и ключ MAC. Пустая строка — без MAC.
pub fn config_mac(cfg_bytes: &[u8]) -> String {
    const CONFIG_MAC_KEY: [u8; 32] = *b"0123456789abcdef0123456789abcdef";
    let mut hasher = blake3::Hasher::new_keyed(&CONFIG_MAC_KEY);
    hasher.update(cfg_bytes);
    hasher.finalize().to_hex().to_string()
}

/// Проверка MAC конфига установщика. Возвращает Ok(()) если MAC совпадает
/// или не задан (пустой — старые конфиги без MAC), Err — если подделка.
pub fn verify_config_mac(cfg_bytes: &[u8], stored_mac: &str) -> Result<(), String> {
    if stored_mac.is_empty() {
        // Старый конфиг без MAC — принимаем (обратная совместимость),
        // но CRC32 по-прежнему проверяется вызывающим.
        return Ok(());
    }
    let expected = config_mac(cfg_bytes);
    if !ct_eq(expected.as_bytes(), stored_mac.as_bytes()) {
        return Err("Конфиг установщика подделан (MAC не совпал)".into());
    }
    Ok(())
}

/// Убрать строку `ConfigMac="..."` и маркер `CFG_END` из текста конфига
/// (для пересчёта MAC). Сохраняет исходные разделители строк (`\r\n`),
/// иначе MAC не совпадёт с тем, что был вычислен при сериализации.
pub fn strip_config_mac_line(cfg_text: &str) -> String {
    let mut out = String::new();
    for line in cfg_text.split_inclusive('\n') {
        if line.trim_start().starts_with("ConfigMac=") {
            continue;
        }
        if line.trim() == CFG_END {
            continue;
        }
        out.push_str(line);
    }
    out
}

/// Разделение значения Shortcut на поля: запятая разделяет поля,
/// только если она не экранирована (`\,` — часть поля).
/// Поля возвращаются «сырыми» — с последовательностями экранирования.
fn split_shortcut_fields(raw: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut escaped = false;
    for c in raw.chars() {
        if escaped {
            cur.push('\\');
            cur.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == ',' {
            fields.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    if escaped {
        cur.push('\\');
    }
    fields.push(cur);
    fields
}

/// Разворачивание экранирования (`\\`, `\"`, `\n`, `\t`, `\r`, `\,`).
pub fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some('r') => out.push('\r'),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(',') => out.push(','),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sc(loc: &str, name: &str, target: &str, args: &str) -> ShortcutSpec {
        ShortcutSpec {
            loc: loc.into(),
            name: name.into(),
            target: target.into(),
            args: args.into(),
            icon: String::new(),
        }
    }

    /// Раунд 57: синтетический .ico с двумя 32bpp-BMP картинками 16x16 и
    /// 32x32 (данные — просто заполненные буферы, парсер их не валидирует).
    fn sample_ico() -> Vec<u8> {
        let mut ico = Vec::new();
        ico.extend_from_slice(&0u16.to_le_bytes());
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&2u16.to_le_bytes());
        let img1 = vec![0u8; 100];
        let img2 = vec![7u8; 200];
        // запись 1: 16x16, 0 цветов, planes=1, bitcount=32
        ico.extend_from_slice(&[16, 16, 0, 0]);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(img1.len() as u32).to_le_bytes());
        ico.extend_from_slice(&22u32.to_le_bytes()); // 6 + 2*16
                                                     // запись 2: 32x32
        ico.extend_from_slice(&[32, 32, 0, 0]);
        ico.extend_from_slice(&1u16.to_le_bytes());
        ico.extend_from_slice(&32u16.to_le_bytes());
        ico.extend_from_slice(&(img2.len() as u32).to_le_bytes());
        ico.extend_from_slice(&(22 + img1.len() as u32).to_le_bytes());
        ico.extend_from_slice(&img1);
        ico.extend_from_slice(&img2);
        ico
    }

    #[test]
    fn roundtrip_default() {
        let c = SfxConfig::default();
        let mut rt = SfxConfig::parse(&c.serialize());
        rt.config_mac = String::new(); // MAC вычисляется при сериализации
        assert_eq!(rt, c);
    }

    // Раунд 58 (43), аудит K-1: Progress должен заканчиваться \r\n, иначе
    // следующая строка (Module) приклеивается и теряется при разборе.
    #[test]
    fn progress_line_does_not_glue_next_key() {
        let mut c = SfxConfig::default();
        c.progress = true;
        c.module = "classic".into();
        let text = c.serialize();
        assert!(
            text.contains("Progress=\"1\"\r\n"),
            "Progress без \\r\\n: {text:?}"
        );
        let parsed = SfxConfig::parse(&text);
        assert!(parsed.progress, "Progress потерян при разборе");
        assert_eq!(parsed.module, "classic", "Module приклеился к Progress");
    }

    #[test]
    fn installer_stream_matches_in_memory_build() {
        // Раунд 58 (44), аудит K-9: потоковая сборка (архив из Read) должна
        // давать БАЙТ-В-БАЙТ тот же установщик, что и сборка в памяти
        let stub = vec![0x4Au8; 7000];
        let archive: Vec<u8> = (0..250_000u32).map(|i| (i % 251) as u8).collect();
        let cfg = SfxConfig {
            title: "Тест".into(),
            ..SfxConfig::default()
        };
        let expected = build_installer(&stub, &archive, &cfg, None, None).unwrap();
        let mut streamed = Vec::new();
        let len = build_installer_to_writer(
            &mut streamed,
            &stub,
            &mut std::io::Cursor::new(&archive),
            archive.len() as u64,
            &cfg,
            None,
            None,
        )
        .unwrap();
        assert_eq!(len as usize, expected.len());
        assert_eq!(streamed, expected, "потоковая сборка == сборке в памяти");
        // трейлер парсится и CRC совпадает
        let trailer = Trailer::parse(&streamed).expect("трейлер");
        assert_eq!(trailer.arc_len as usize, archive.len());
    }

    /// Раунд 59 (10.5): поля размещения payload и язык переживают
    /// сериализацию конфига.
    #[test]
    fn payload_fields_roundtrip() {
        let mut c = SfxConfig::default();
        c.language = "en".into();
        c.payload_total = 123456;
        c.volume_size = 40960;
        c.volume_files = vec!["setup-2.bin".into(), "setup-3.bin".into()];
        c.volume_hashes = vec!["aa11".into(), "bb22".into(), "cc33".into()];
        c.volume_lens = vec![40960, 40960, 40576];
        let mut rt = SfxConfig::parse(&c.serialize());
        rt.config_mac = String::new();
        assert_eq!(rt, c);
        let mut e = SfxConfig::default();
        e.payload_file = "data.aura".into();
        e.language = "ru".into();
        let mut rt2 = SfxConfig::parse(&e.serialize());
        rt2.config_mac = String::new();
        assert_eq!(rt2, e);
    }

    fn split_pattern_archive() -> Vec<u8> {
        (0..100_000u32).map(|i| (i % 251) as u8).collect()
    }

    fn build_split_collect(
        archive: &[u8],
        opts: &SplitBuildOptions,
    ) -> (Vec<u8>, Vec<(String, Vec<u8>)>) {
        let stub = vec![0x4Au8; 7000];
        let cfg = SfxConfig::default();
        let mut main_out: Vec<u8> = Vec::new();
        let mut parts: Vec<(String, Vec<u8>)> = Vec::new();
        let mut cursor = std::io::Cursor::new(archive);
        let mut write_part =
            |name: &str, reader: &mut dyn std::io::Read, _len: u64| -> Result<(), String> {
                let mut data = Vec::new();
                std::io::Read::read_to_end(reader, &mut data).map_err(|e| e.to_string())?;
                parts.push((name.to_string(), data));
                Ok(())
            };
        let mut progress = |_done: u64| Ok::<(), String>(());
        let report = build_installer_split_to_writers(
            &mut main_out,
            &stub,
            &mut cursor,
            archive.len() as u64,
            &cfg,
            None,
            opts,
            "Setup",
            &mut write_part,
            &mut progress,
        )
        .expect("разрезанная сборка");
        assert_eq!(report.main_len as usize, main_out.len());
        (main_out, parts)
    }

    fn assemble_from_dir(dir: &std::path::Path, main: &[u8]) -> Result<Vec<u8>, String> {
        let trailer = Trailer::parse(main).expect("трейлер");
        let cfg = SfxConfig::parse(&read_installer_config(main).expect("конфиг"));
        let mut out: Vec<u8> = Vec::new();
        assemble_sfx_payload(&dir.join("Setup.exe"), &trailer, &cfg, &mut out)?;
        Ok(out)
    }

    /// Раунд 59 (10.5): «вшит только первый том» — срезы собираются обратно
    /// в исходный архив; отсутствующий/битый том диагностируется по имени.
    #[test]
    fn split_first_volume_assembly_roundtrip() {
        let archive = split_pattern_archive();
        let opts = SplitBuildOptions {
            volume_size: 32_768,
            placement: PayloadPlacement::FirstVolumeExternalRest,
            slice_sizes: None,
            part_names: None,
        };
        let (main, parts) = build_split_collect(&archive, &opts);
        let trailer = Trailer::parse(&main).expect("трейлер");
        assert!(trailer.flags & FLAG_PAYLOAD_MULTI != 0, "флаг MULTI");
        assert!(trailer.flags & FLAG_PAYLOAD_EXTERNAL == 0, "без EXTERNAL");
        assert_eq!(trailer.arc_len, 32_768, "в exe только первый срез");
        assert_eq!(parts.len(), 3, "срезы 2..4 снаружи: {parts:?}");

        let dir = std::env::temp_dir().join(format!("aura_sfx_split_first_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Setup.exe"), &main).unwrap();
        for (name, data) in &parts {
            std::fs::write(dir.join(name), data).unwrap();
        }
        assert_eq!(assemble_from_dir(&dir, &main).unwrap(), archive);

        // отсутствующий том — ошибка с именем файла
        let victim = parts[1].0.clone();
        std::fs::remove_file(dir.join(&victim)).unwrap();
        let err = assemble_from_dir(&dir, &main).unwrap_err();
        assert!(err.contains(&victim), "ошибка называет том: {err}");
        assert!(err.contains("Не найден"), "ошибка честная: {err}");

        // битый том — ошибка контрольной суммы с именем файла
        let mut bad = parts[1].1.clone();
        bad[0] ^= 0xFF;
        std::fs::write(dir.join(&victim), &bad).unwrap();
        let err = assemble_from_dir(&dir, &main).unwrap_err();
        assert!(err.contains(&victim), "ошибка называет том: {err}");
        assert!(err.contains("контрольная сумма"), "ошибка честная: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Раунд 59 (10.5): неравномерные исходные тома готового .aura —
    /// границы и имена файлов сохраняются точно (первый том внутри).
    #[test]
    fn split_ready_volumes_preserve_boundaries_and_names() {
        let archive = split_pattern_archive();
        let opts = SplitBuildOptions {
            volume_size: 0,
            placement: PayloadPlacement::FirstVolumeExternalRest,
            slice_sizes: Some(vec![10_000, 30_000, 60_000]),
            part_names: Some(vec![
                "data-1.aura".into(),
                "data-2.aura".into(),
                "data-3.aura".into(),
            ]),
        };
        let (main, parts) = build_split_collect(&archive, &opts);
        let trailer = Trailer::parse(&main).expect("трейлер");
        assert_eq!(trailer.arc_len, 10_000, "вшит ровно первый исходный том");
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].0, "data-2.aura");
        assert_eq!(parts[0].1.len(), 30_000);
        assert_eq!(parts[1].0, "data-3.aura");
        assert_eq!(parts[1].1.len(), 60_000);
        let cfg = SfxConfig::parse(&read_installer_config(&main).expect("конфиг"));
        assert_eq!(cfg.volume_lens, vec![10_000, 30_000, 60_000]);

        let dir = std::env::temp_dir().join(format!("aura_sfx_split_ready_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Setup.exe"), &main).unwrap();
        for (name, data) in &parts {
            std::fs::write(dir.join(name), data).unwrap();
        }
        assert_eq!(assemble_from_dir(&dir, &main).unwrap(), archive);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Раунд 59 (10.5): «первый том внутри» при объёме больше архива
    /// вырождается в обычный встроенный установщик (флагов срезов нет).
    #[test]
    fn split_first_single_volume_is_embedded() {
        let archive = split_pattern_archive();
        let opts = SplitBuildOptions {
            volume_size: 4 * 1024 * 1024,
            placement: PayloadPlacement::FirstVolumeExternalRest,
            slice_sizes: None,
            part_names: None,
        };
        let (main, parts) = build_split_collect(&archive, &opts);
        assert!(parts.is_empty(), "внешних файлов нет: {parts:?}");
        let trailer = Trailer::parse(&main).expect("трейлер");
        assert_eq!(trailer.flags & !FLAG_EMBED_DLL, 0, "без флагов срезов");
        assert_eq!(trailer.arc_len as usize, archive.len());
        let dir =
            std::env::temp_dir().join(format!("aura_sfx_split_single_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Setup.exe"), &main).unwrap();
        assert_eq!(assemble_from_dir(&dir, &main).unwrap(), archive);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Раунд 59 (10.5): внешний payload — многотомный набор и одиночный файл.
    #[test]
    fn split_external_assembly_roundtrip() {
        let archive = split_pattern_archive();
        // многотомный внешний: в exe нет ни байта архива
        let opts = SplitBuildOptions {
            volume_size: 40_000,
            placement: PayloadPlacement::External,
            slice_sizes: None,
            part_names: None,
        };
        let (main, parts) = build_split_collect(&archive, &opts);
        let trailer = Trailer::parse(&main).expect("трейлер");
        assert!(trailer.flags & FLAG_PAYLOAD_EXTERNAL != 0, "флаг EXTERNAL");
        assert!(trailer.flags & FLAG_PAYLOAD_MULTI != 0, "флаг MULTI");
        assert_eq!(trailer.arc_len, 0);
        assert_eq!(parts.len(), 3);
        let dir = std::env::temp_dir().join(format!("aura_sfx_split_ext_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Setup.exe"), &main).unwrap();
        for (name, data) in &parts {
            std::fs::write(dir.join(name), data).unwrap();
        }
        assert_eq!(assemble_from_dir(&dir, &main).unwrap(), archive);
        let _ = std::fs::remove_dir_all(&dir);

        // одиночный внешний файл (том больше архива)
        let opts = SplitBuildOptions {
            volume_size: 4 * 1024 * 1024,
            placement: PayloadPlacement::External,
            slice_sizes: None,
            part_names: None,
        };
        let (main, parts) = build_split_collect(&archive, &opts);
        let trailer = Trailer::parse(&main).expect("трейлер");
        assert!(trailer.flags & FLAG_PAYLOAD_EXTERNAL != 0);
        assert!(
            trailer.flags & FLAG_PAYLOAD_MULTI == 0,
            "один файл — без MULTI"
        );
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].0, "Setup.aura");
        let dir = std::env::temp_dir().join(format!("aura_sfx_split_ext1_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Setup.exe"), &main).unwrap();
        std::fs::write(dir.join(&parts[0].0), &parts[0].1).unwrap();
        assert_eq!(assemble_from_dir(&dir, &main).unwrap(), archive);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Раунд 59 (10.4a): готовый .aura как источник — набор томов находится
    /// по любому тому, одиночный архив валиден сам по себе.
    #[test]
    fn validate_aura_source_finds_volumes() {
        let dir = std::env::temp_dir().join(format!("aura_sfx_src_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        // несжимаемые данные ~1 МиБ — нарезка на мелкие тома даст несколько
        let mut seed: u64 = 0xA11CE;
        let data: Vec<u8> = (0..1024 * 1024)
            .map(|_| {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                (seed >> 33) as u8
            })
            .collect();
        std::fs::write(dir.join("src/blob.bin"), &data).unwrap();
        let arc = dir.join("data.aura");
        crate::aura::compress_aura(&[dir.join("src/blob.bin")], &arc, 3).unwrap();
        // одиночный источник
        let vols = validate_aura_source(&arc, None).expect("одиночный .aura");
        assert_eq!(vols, vec![arc.clone()]);
        // многотомный источник по среднему тому
        let base = dir.join("pack.aura");
        let split = crate::volumes::split_aura(&arc, &base, 64 * 1024).unwrap();
        assert!(split.len() >= 2);
        let vols = validate_aura_source(&split[1].0, None).expect("многотомный .aura");
        assert_eq!(vols.len(), split.len());
        assert_eq!(vols[0], split[0].0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Раунд 58 (51): редактирование готового установщика — замена конфига
    /// без перепаковки: payload не меняется, новый конфиг читается,
    /// CRC в трейлере согласован, размер файла меняется корректно.
    #[test]
    fn write_installer_config_edits_without_repack() {
        let stub = vec![0x5Au8; 3000];
        let archive: Vec<u8> = (0..80_000u32).map(|i| (i % 97) as u8).collect();
        let mut cfg = SfxConfig::default();
        cfg.title = "Версия 1".into();
        let installer = build_installer(&stub, &archive, &cfg, None, None).unwrap();
        let trailer = Trailer::parse(&installer).expect("трейлер исходного");
        let dir = std::env::temp_dir().join(format!("aura_sfx_edit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("setup.exe");
        std::fs::write(&path, &installer).unwrap();

        // редактирование: новый заголовок, другой модуль и тема
        let mut new_cfg = SfxConfig::default();
        new_cfg.title = "Версия 2 — ООО «Аура»".into();
        new_cfg.module = "classic".into();
        new_cfg.light = true;
        new_cfg.install_path = "%LocalAppData%\\Новый".into();
        write_installer_config(&path, &new_cfg).expect("правка конфига");

        let edited = std::fs::read(&path).unwrap();
        // payload (стаб+dll+архив) не тронут
        assert_eq!(
            &edited[..archive.len() + stub.len()],
            &installer[..archive.len() + stub.len()]
        );
        // трейлер валиден, конфиг читается
        let t2 = Trailer::parse(&edited).expect("трейлер после правки");
        assert_eq!(t2.cfg_offset, trailer.cfg_offset);
        let back = read_installer_sfx_config(&path).unwrap();
        assert_eq!(back.title, new_cfg.title);
        assert_eq!(back.module, "classic");
        assert!(back.light);
        assert_eq!(back.install_path, new_cfg.install_path);
        // CRC согласован (как в стабе: dll+arc+cfg)
        let mut state = crc32_begin();
        let dll_len = t2.dll_len as usize;
        if dll_len > 0 {
            crc32_feed(
                &mut state,
                &edited[t2.dll_offset as usize..t2.dll_offset as usize + dll_len],
            );
        }
        let ao = t2.arc_offset as usize;
        let al = t2.arc_len as usize;
        crc32_feed(&mut state, &edited[ao..ao + al]);
        let co = t2.cfg_offset as usize;
        let cl = t2.cfg_len as usize;
        crc32_feed(&mut state, &edited[co..co + cl]);
        assert_eq!(crc32_finish(state), t2.crc32);
        // повторная правка поверх отредактированного
        let mut cfg3 = new_cfg.clone();
        cfg3.title = "Версия 3".into();
        write_installer_config(&path, &cfg3).unwrap();
        assert_eq!(read_installer_sfx_config(&path).unwrap().title, "Версия 3");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Раунд 58 (53): правка СОДЕРЖИМОГО — замена/добавление/удаление
    /// записей payload без смены стаба; конфиг сохраняется.
    #[test]
    fn edit_installer_payload_replaces_adds_removes() {
        use crate::aura::{append_aura_m, compress_aura};
        let stub = vec![0x3Bu8; 2000];
        // payload: настоящий .aura с файлом data.txt
        let srcdir = std::env::temp_dir().join(format!("aura_sfx_pl_src_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&srcdir);
        std::fs::create_dir_all(&srcdir).unwrap();
        std::fs::write(srcdir.join("data.txt"), b"v1 old content").unwrap();
        let payload = srcdir.join("payload.aura");
        compress_aura(&[srcdir.join("data.txt")], &payload, 4).unwrap();
        let archive = std::fs::read(&payload).unwrap();

        let cfg = SfxConfig::default();
        let installer = build_installer(&stub, &archive, &cfg, None, None).unwrap();
        let dir = std::env::temp_dir().join(format!("aura_sfx_pl_edit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("setup.exe");
        std::fs::write(&path, &installer).unwrap();
        let stub_before: Vec<u8> = installer[..2000].to_vec();

        // правка: data.txt → v2, добавить new.bin, удалить nothing
        let v2 = dir.join("v2.txt");
        std::fs::write(&v2, b"v2 new content").unwrap();
        let newfile = dir.join("new.bin");
        std::fs::write(&newfile, b"NEW").unwrap();
        edit_installer_payload(
            &path,
            &cfg,
            4,
            None,
            &PayloadEdit {
                remove: vec![],
                replace: vec![("data.txt".into(), v2.clone())],
                add: vec![newfile.clone()],
            },
        )
        .expect("правка payload");

        let edited = std::fs::read(&path).unwrap();
        // стаб не изменился, трейлер валиден
        assert_eq!(&edited[..2000], &stub_before[..]);
        let t = Trailer::parse(&edited).expect("трейлер после правки payload");
        assert!(t.arc_len > 0);

        // payload читается: извлекаем и проверяем содержимое
        let payload_out = dir.join("payload_new.aura");
        std::fs::write(
            &payload_out,
            &edited[t.arc_offset as usize..(t.arc_offset + t.arc_len) as usize],
        )
        .unwrap();
        let (index, _, _) = crate::aura::open_index(&payload_out).unwrap();
        let names: Vec<&str> = index.files.iter().map(|f| f.name.as_str()).collect();
        // замена = та же запись с новым содержимым (имя сохраняется)
        assert!(
            names.contains(&"data.txt"),
            "замена под тем же именем: {names:?}"
        );
        assert!(
            names.iter().any(|n| n.contains("new.bin")),
            "добавление: {names:?}"
        );
        let outdir = dir.join("out");
        std::fs::create_dir_all(&outdir).unwrap();
        crate::aura::extract_aura(&payload_out, &outdir, &index, None).unwrap();
        assert_eq!(
            std::fs::read(outdir.join("data.txt")).unwrap(),
            b"v2 new content"
        );
        assert_eq!(std::fs::read(outdir.join("new.bin")).unwrap(), b"NEW");
        // конфиг сохранился
        assert_eq!(
            read_installer_sfx_config(&path).unwrap().title,
            SfxConfig::default().title
        );
        let _ = append_aura_m; // silence unused if any
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&srcdir);
    }

    #[test]
    fn roundtrip_many_file_specific_run_programs() {
        let mut config = SfxConfig::default();
        config.run_programs = (0..140)
            .map(|index| format!("\"%TARGET%\\\\app-{index}.exe\" --mode={index}"))
            .collect();
        let mut rt = SfxConfig::parse(&config.serialize());
        rt.config_mac = String::new();
        assert_eq!(rt, config);
    }

    #[test]
    fn roundtrip_tricky_fields() {
        let c = SfxConfig {
            light: false,
            title: "Программа \"Альфа\"".into(),
            begin_prompt: "Установить?\r\nПуть: C:\\Program Files, версия 2".into(),
            extract_title: "Установка…\\".into(),
            install_path: "%LocalAppData%\\App, тест*".into(),
            run_programs: vec!["app.exe, --flag=1".into(), "C:\\bin\\run.cmd".into()],
            run_wait: false,
            shortcuts: vec![
                sc(
                    "desktop",
                    "Мой архив, версия 2",
                    "C:\\Program Files\\App\\app.exe",
                    "--open, \"%1\"",
                ),
                sc("startmenu", "Читатель \\чтение\\", "%TARGET%\\read.exe", ""),
            ],
            finish_message: "Готово!\nСтрока 2, с запятой".into(),
            auto_start: true,
            silent: true,
            overwrite: 2,
            delete_temp: true,
            elevation: true,
            progress: false,
            module: "classic".into(),
            image: String::new(),
            icon: "iVBORw0KGgo=".into(),
            readme: String::new(),
            license: String::new(),
            password_hint: String::new(),
            license_keys: Vec::new(),
            ..Default::default()
        };
        let mut rt = SfxConfig::parse(&c.serialize());
        rt.config_mac = String::new();
        assert_eq!(rt, c);
    }

    #[test]
    fn shortcut_comma_survives() {
        let c = SfxConfig {
            shortcuts: vec![sc("desktop", "a,b", "t,g", "x, y")],
            ..Default::default()
        };
        let rt = SfxConfig::parse(&c.serialize());
        assert_eq!(rt.shortcuts.len(), 1);
        assert_eq!(rt.shortcuts[0].name, "a,b");
        assert_eq!(rt.shortcuts[0].target, "t,g");
        assert_eq!(rt.shortcuts[0].args, "x, y");
        assert_eq!(rt.shortcuts[0].loc, "desktop");
    }

    #[test]
    fn parse_skips_comments_and_markers() {
        let block =
            ";;!@AuraArcInstall@!UTF-8!\n; комментарий\nTitle=\"X\"\n;;!@AuraArcInstallEnd@!\n";
        let c = SfxConfig::parse(block);
        assert_eq!(c.title, "X");
        // отсутствующие строки → нейтральные значения (как у заглушки),
        // а не «умные» дефолты модели
        assert_eq!(c.overwrite, 0);
        assert!(!c.silent);
        assert!(c.shortcuts.is_empty());
    }

    #[test]
    fn empty_title_gets_stub_default() {
        let c = SfxConfig {
            title: String::new(),
            ..Default::default()
        };
        // пустой Title не сериализуется → парсер подставляет дефолт заглушки
        let rt = SfxConfig::parse(&c.serialize());
        assert_eq!(rt.title, "AuraArc");
    }

    #[test]
    fn shortcut_icon_roundtrip() {
        // раунд 57: 5-е поле Shortcut (иконка) сериализуется и парсится;
        // пустая иконка — старый формат из 4 полей
        let c = SfxConfig {
            icon: "aGVsbG8=".into(),
            shortcuts: vec![ShortcutSpec {
                loc: "desktop".into(),
                name: "Приложение".into(),
                target: "%TARGET%\\app.exe".into(),
                args: "--run".into(),
                icon: "%TARGET%\\app.exe,0".into(),
            }],
            ..Default::default()
        };
        let rt = SfxConfig::parse(&c.serialize());
        assert_eq!(rt.icon, c.icon);
        assert_eq!(rt.shortcuts.len(), 1);
        assert_eq!(rt.shortcuts[0].icon, "%TARGET%\\app.exe,0");
        // 4 поля (без иконки) — обратная совместимость. Обратные слэши в
        // конфиге удвоены (escape/unescape), иначе unescape их съедает.
        let old = "Shortcut=\"desktop,имя,C:\\\\x\\\\y.exe,\"\r\n".to_string();
        let p = SfxConfig::parse(&old);
        assert_eq!(p.shortcuts.len(), 1);
        assert_eq!(p.shortcuts[0].icon, "");
        assert_eq!(p.shortcuts[0].target, "C:\\x\\y.exe");
    }

    #[test]
    fn ico_parse_and_group() {
        // раунд 57: разбор каталога ICO + сборка GRPICONDIR
        let ico = sample_ico();
        let entries = parse_ico(&ico).expect("валидный ico");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].width, 16);
        assert_eq!(entries[0].height, 16);
        assert_eq!(entries[0].bit_count, 32);
        assert_eq!(entries[0].planes, 1);
        assert_eq!(entries[1].data.len(), 200);
        // group: заголовок + записи по 14 байт, ID с 1
        let g = build_group_icon(&entries, 1);
        assert_eq!(g.len(), 6 + 2 * 14);
        assert_eq!(u16::from_le_bytes([g[4], g[5]]), 2);
        let id1 = u16::from_le_bytes([g[6 + 12], g[6 + 13]]);
        assert_eq!(id1, 1);
        // первая картинка — данные записи 1
        assert_eq!(ico_first_image(&ico), Some(entries[0].data.clone()));
    }

    #[test]
    fn ico_rejects_garbage() {
        assert!(parse_ico(&[]).is_none());
        assert!(parse_ico(&[0, 0]).is_none());
        // type=2 (курсор) — не иконка
        let mut bad = sample_ico();
        bad[3] = 2;
        assert!(parse_ico(&bad).is_none());
        // запись уходит за границы файла
        let mut bad = sample_ico();
        bad[6 + 11] = 0x01; // старший байт dwBytes записи 1 → 16 МиБ
        assert!(parse_ico(&bad).is_none());
        // count = 0
        let mut bad = sample_ico();
        bad[4] = 0; // младший байт count
        assert!(parse_ico(&bad).is_none());
    }

    #[test]
    fn unescape_known_sequences() {
        assert_eq!(unescape("a\\\\b"), "a\\b");
        assert_eq!(unescape("x\\\"y"), "x\"y");
        assert_eq!(unescape("l\\,m"), "l,m");
        assert_eq!(unescape("n\\nt\\t"), "n\nt\t");
        assert_eq!(unescape("trailing\\"), "trailing");
    }
}

// ---------------------------------------------------------------------------
// Трейлер
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct Trailer {
    pub dll_offset: u64,
    pub dll_len: u64,
    pub arc_offset: u64,
    pub arc_len: u64,
    pub cfg_offset: u64,
    pub cfg_len: u64,
    pub flags: u32,
    pub crc32: u32,
    /// Раунд 68: длина секции подписи (0 = V1 без подписи, >0 = V2 с подписью).
    pub sig_len: u64,
}

impl Trailer {
    /// Аудит 2026-12-13 (Н): все сегменты трейлера обязаны лежать внутри
    /// файла (до самого трейлера) без переполнения — крафтовые
    /// offset/len не должны уводить чтение за пределы установщика.
    pub fn ranges_within(&self, file_len: u64) -> bool {
        let trailer_size = if self.sig_len > 0 { TRAILER_SIZE_V2 } else { TRAILER_SIZE };
        let limit = file_len.saturating_sub(trailer_size as u64);
        let seg = |off: u64, len: u64| -> bool {
            len == 0
                || off
                    .checked_add(len)
                    .map(|end| end <= limit)
                    .unwrap_or(false)
        };
        seg(self.dll_offset, self.dll_len)
            && seg(self.arc_offset, self.arc_len)
            && seg(self.cfg_offset, self.cfg_len)
            && (self.sig_len == 0 || seg(self.cfg_offset + self.cfg_len, self.sig_len))
    }

    /// Версия трейлера: 1 = V1 (64 байта), 2 = V2 (72 байта, с sig_len).
    pub fn version(&self) -> u8 {
        if self.sig_len > 0 { 2 } else { 1 }
    }

    /// Размер трейлера в байтах (64 для V1, 72 для V2).
    pub fn size(&self) -> usize {
        if self.sig_len > 0 { TRAILER_SIZE_V2 } else { TRAILER_SIZE }
    }

    /// Магик для данной версии.
    fn magic(&self) -> &[u8; 8] {
        if self.sig_len > 0 { &SFX_MAGIC_V2 } else { &SFX_MAGIC }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let v2 = self.sig_len > 0;
        let sz = if v2 { TRAILER_SIZE_V2 } else { TRAILER_SIZE };
        let mut b = vec![0u8; sz];
        b[0..8].copy_from_slice(self.magic());
        b[8..16].copy_from_slice(&self.dll_offset.to_le_bytes());
        b[16..24].copy_from_slice(&self.dll_len.to_le_bytes());
        b[24..32].copy_from_slice(&self.arc_offset.to_le_bytes());
        b[32..40].copy_from_slice(&self.arc_len.to_le_bytes());
        b[40..48].copy_from_slice(&self.cfg_offset.to_le_bytes());
        b[48..56].copy_from_slice(&self.cfg_len.to_le_bytes());
        b[56..60].copy_from_slice(&self.flags.to_le_bytes());
        b[60..64].copy_from_slice(&self.crc32.to_le_bytes());
        if v2 {
            b[64..72].copy_from_slice(&self.sig_len.to_le_bytes());
        }
        b
    }

    /// Разобрать хвост файла: пробует V2 (72 байта), затем V1 (64 байта).
    pub fn parse(tail: &[u8]) -> Option<Trailer> {
        // Сначала пробуем V2 (72 байта).
        if tail.len() >= TRAILER_SIZE_V2 {
            let b = &tail[tail.len() - TRAILER_SIZE_V2..];
            if b[0..8] == SFX_MAGIC_V2 {
                let rd64 = |o: usize| -> Option<u64> {
                    let arr: [u8; 8] = b[o..o + 8].try_into().ok()?;
                    Some(u64::from_le_bytes(arr))
                };
                let rd32 = |o: usize| -> Option<u32> {
                    let arr: [u8; 4] = b[o..o + 4].try_into().ok()?;
                    Some(u32::from_le_bytes(arr))
                };
                return Some(Trailer {
                    dll_offset: rd64(8)?,
                    dll_len: rd64(16)?,
                    arc_offset: rd64(24)?,
                    arc_len: rd64(32)?,
                    cfg_offset: rd64(40)?,
                    cfg_len: rd64(48)?,
                    flags: rd32(56)?,
                    crc32: rd32(60)?,
                    sig_len: rd64(64)?,
                });
            }
        }
        // Фолбэк на V1.
        if tail.len() < TRAILER_SIZE {
            return None;
        }
        let b = &tail[tail.len() - TRAILER_SIZE..];
        if b[0..8] != SFX_MAGIC {
            return None;
        }
        let rd64 = |o: usize| -> Option<u64> {
            let arr: [u8; 8] = b[o..o + 8].try_into().ok()?;
            Some(u64::from_le_bytes(arr))
        };
        let rd32 = |o: usize| -> Option<u32> {
            let arr: [u8; 4] = b[o..o + 4].try_into().ok()?;
            Some(u32::from_le_bytes(arr))
        };
        Some(Trailer {
            dll_offset: rd64(8)?,
            dll_len: rd64(16)?,
            arc_offset: rd64(24)?,
            arc_len: rd64(32)?,
            cfg_offset: rd64(40)?,
            cfg_len: rd64(48)?,
            flags: rd32(56)?,
            crc32: rd32(60)?,
            sig_len: 0,
        })
    }
}

/// Статус проверки подписи SFX-установщика.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SfxSignatureStatus {
    /// Подпись валидна, возвращается DER сертификата подписанта.
    Valid(Vec<u8>),
    /// Подпись есть, но невалидна (данные изменены).
    Invalid(String),
    /// Алгоритм не поддерживается (например, ГОСТ без токена).
    Unsupported(String),
    /// Ошибка проверки (повреждённый файл, нет секции подписи и т.д.).
    Error(String),
    /// Установщик не подписан (V1 трейлер или флаг отсутствует).
    None,
}

/// Проверить подпись SFX-установщика.
/// Возвращает статус: Valid(cert_der) / Invalid / Unsupported / Error / None.
/// Работает для V2 установщиков (магик AArcSFX2) с флагом FLAG_HAS_SIGNATURE.
pub fn verify_sfx_signature(path: &std::path::Path) -> SfxSignatureStatus {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => return SfxSignatureStatus::Error(format!("не удалось открыть файл: {e}")),
    };
    let file_len = match f.metadata().and_then(|m| Ok(m.len())) {
        Ok(len) => len,
        Err(e) => return SfxSignatureStatus::Error(format!("не удалось получить размер: {e}")),
    };
    // Читаем хвост файла для парсинга трейлера.
    let mut tail_buf = vec![0u8; TRAILER_SIZE_V2];
    if let Err(e) = f.seek(SeekFrom::End(-(TRAILER_SIZE_V2 as i64))) {
        return SfxSignatureStatus::Error(format!("seek к трейлеру: {e}"));
    }
    if let Err(e) = f.read_exact(&mut tail_buf) {
        return SfxSignatureStatus::Error(format!("чтение трейлера: {e}"));
    }
    let trailer = match Trailer::parse(&tail_buf) {
        Some(t) => t,
        None => return SfxSignatureStatus::Error("невалидный трейлер".into()),
    };
    // Проверяем флаг подписи и версию.
    if trailer.sig_len == 0 || trailer.version() != 2 {
        return SfxSignatureStatus::None;
    }
    if trailer.flags & FLAG_HAS_SIGNATURE == 0 {
        return SfxSignatureStatus::None;
    }
    // Проверяем CRC32 всего файла (stub+dll+archive+config+sig_section).
    // CRC32 в трейлере считается по всем данным ДО трейлера.
    let trailer_size = trailer.size() as u64;
    let data_len = file_len.saturating_sub(trailer_size);
    if !trailer.ranges_within(file_len) {
        return SfxSignatureStatus::Error("сегменты выходят за границы файла".into());
    }
    // Перечитываем и проверяем CRC32.
    let mut crc_state = crc32_begin();
    let mut buf = vec![0u8; 1024 * 1024];
    if let Err(e) = f.seek(SeekFrom::Start(0)) {
        return SfxSignatureStatus::Error(format!("seek к началу: {e}"));
    }
    let mut remaining = data_len;
    while remaining > 0 {
        let want = buf.len().min(remaining as usize);
        let n = match f.read(&mut buf[..want]) {
            Ok(n) => n,
            Err(e) => return SfxSignatureStatus::Error(format!("чтение для CRC: {e}")),
        };
        if n == 0 {
            return SfxSignatureStatus::Error("неожиданный конец файла при CRC".into());
        }
        crc32_feed(&mut crc_state, &buf[..n]);
        remaining -= n as u64;
    }
    let calc_crc = crc32_finish(crc_state);
    if calc_crc != trailer.crc32 {
        return SfxSignatureStatus::Error(format!("CRC32 mismatch: expected {:08x}, got {:08x}", trailer.crc32, calc_crc));
    }
    // Теперь читаем секцию подписи.
    let sig_offset = trailer.cfg_offset + trailer.cfg_len;
    if let Err(e) = f.seek(SeekFrom::Start(sig_offset)) {
        return SfxSignatureStatus::Error(format!("seek к секции подписи: {e}"));
    }
    let mut sig_magic = [0u8; 4];
    if let Err(e) = f.read_exact(&mut sig_magic) {
        return SfxSignatureStatus::Error(format!("чтение sig magic: {e}"));
    }
    if sig_magic != SIG_SECTION_MAGIC {
        return SfxSignatureStatus::Error(format!("неверный magic секции подписи: {:?}", sig_magic));
    }
    let mut sig_len_bytes = [0u8; 4];
    if let Err(e) = f.read_exact(&mut sig_len_bytes) {
        return SfxSignatureStatus::Error(format!("чтение sig len: {e}"));
    }
    let sig_payload_len = u32::from_le_bytes(sig_len_bytes) as usize;
    if sig_payload_len > 1024 * 1024 {
        return SfxSignatureStatus::Error("слишком большая секция подписи".into());
    }
    let mut cms_data = vec![0u8; sig_payload_len];
    if let Err(e) = f.read_exact(&mut cms_data) {
        return SfxSignatureStatus::Error(format!("чтение CMS payload: {e}"));
    }
    // Данные для верификации: всё от начала файла до секции подписи.
    let signed_data_len = sig_offset;
    let mut signed_data = vec![0u8; signed_data_len as usize];
    if let Err(e) = f.seek(SeekFrom::Start(0)) {
        return SfxSignatureStatus::Error(format!("seek к началу для верификации: {e}"));
    }
    if let Err(e) = f.read_exact(&mut signed_data) {
        return SfxSignatureStatus::Error(format!("чтение подписанных данных: {e}"));
    }
    // Верифицируем CMS.
    match crate::signer::verify_detached_cms(&cms_data, &signed_data) {
        Ok(cert_der) => SfxSignatureStatus::Valid(cert_der),
        Err(e) => {
            let err_str = e.to_string();
            if err_str.contains("ГОСТ") || err_str.contains("GOST") || err_str.contains("unsupported") {
                SfxSignatureStatus::Unsupported(err_str)
            } else {
                SfxSignatureStatus::Invalid(err_str)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Раунд 57: разбор .ico (ICO-каталог) и сборка RT_GROUP_ICON.
//
// ICO-файл = каталог ICONDIR + одна или несколько картинок RT_ICON
// (BMP с BITMAPINFOHEADER или PNG). Для UpdateResourceW каждую картинку
// добавляем как RT_ICON (данные как есть), а каталог пересобираем в
// GRPICONDIR (та же структура, но вместо offset — ID ресурса).
// ---------------------------------------------------------------------------

/// Одна картинка внутри .ico (кандидат в RT_ICON).
#[derive(Clone, Debug, PartialEq)]
pub struct IcoEntry {
    /// Ширина в пикселях (256 кодируется в каталоге как 0).
    pub width: u32,
    /// Высота в пикселях.
    pub height: u32,
    /// Число цветов палитры (0 для 32bpp).
    pub colors: u16,
    pub planes: u16,
    pub bit_count: u16,
    /// Байты картинки как есть (BMP с заголовком или PNG) —
    /// пишутся в RT_ICON без изменений.
    pub data: Vec<u8>,
}

/// Разобрать ICO-каталог: reserved=0, type=1, count; записи по 16 байт
/// (width, height, colors, reserved, planes, bitcount, bytes, offset).
/// Возвращает None при любой невалидности (пустой файл, неверный тип,
/// выход записи за границы файла) — вызывающий собирает установщик
/// без иконки и пишет предупреждение.
pub fn parse_ico(ico: &[u8]) -> Option<Vec<IcoEntry>> {
    if ico.len() < 6 {
        return None;
    }
    let rd16 = |o: usize| u16::from_le_bytes([ico[o], ico[o + 1]]);
    let rd32 = |o: usize| u32::from_le_bytes([ico[o], ico[o + 1], ico[o + 2], ico[o + 3]]);
    if rd16(0) != 0 || rd16(2) != 1 {
        // reserved != 0 или type != 1 (это не иконка, например CUR)
        return None;
    }
    let count = rd16(4) as usize;
    if count == 0 || 6 + count * 16 > ico.len() {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let e = 6 + i * 16;
        let width = if ico[e] == 0 { 256 } else { ico[e] as u32 };
        let height = if ico[e + 1] == 0 {
            256
        } else {
            ico[e + 1] as u32
        };
        let colors = ico[e + 2] as u16;
        let planes = rd16(e + 4);
        let bit_count = rd16(e + 6);
        let bytes = rd32(e + 8) as usize;
        let offset = rd32(e + 12) as usize;
        // картинка обязана целиком лежать внутри файла
        if bytes == 0 || offset.checked_add(bytes)? > ico.len() {
            return None;
        }
        out.push(IcoEntry {
            width,
            height,
            colors,
            planes,
            bit_count,
            data: ico[offset..offset + bytes].to_vec(),
        });
    }
    Some(out)
}

/// Собрать GRPICONDIR (RT_GROUP_ICON): тот же каталог ICONDIR, но вместо
/// offset — ID ресурса RT_ICON (нумерация с first_id).
pub fn build_group_icon(entries: &[IcoEntry], first_id: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(6 + entries.len() * 14);
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (icon)
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    for (i, e) in entries.iter().enumerate() {
        out.push((e.width % 256) as u8); // 256 → 0, как требует каталог
        out.push((e.height % 256) as u8);
        out.push((e.colors.min(255)) as u8);
        out.push(0); // reserved
        out.extend_from_slice(&e.planes.to_le_bytes());
        out.extend_from_slice(&e.bit_count.to_le_bytes());
        out.extend_from_slice(&(e.data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(first_id + i as u16).to_le_bytes());
    }
    out
}

/// Первая картинка из .ico (данные RT_ICON как есть: BMP с заголовком
/// или PNG) — для HICON в окнах установщика через CreateIconFromResourceEx.
pub fn ico_first_image(ico: &[u8]) -> Option<Vec<u8>> {
    parse_ico(ico).and_then(|v| v.into_iter().next().map(|e| e.data))
}

// ---------------------------------------------------------------------------
// CRC32 (IEEE, poly 0xEDB88320)
// ---------------------------------------------------------------------------

pub fn crc32(data: &[u8]) -> u32 {
    let mut state = 0xFFFF_FFFFu32;
    crc32_feed(&mut state, data);
    !state
}

/// Потоковый CRC32 (SFX-02: секции читаются блоками, без копии файла в RAM).
pub fn crc32_begin() -> u32 {
    0xFFFF_FFFF
}

pub fn crc32_feed(state: &mut u32, data: &[u8]) {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *e = c;
        }
        t
    });
    for &b in data {
        *state = table[(((*state) ^ b as u32) & 0xFF) as usize] ^ ((*state) >> 8);
    }
}

pub fn crc32_finish(state: u32) -> u32 {
    !state
}

// ---------------------------------------------------------------------------
// Сборка установщика
// ---------------------------------------------------------------------------

/// Собрать установщик: заглушка + [7z.dll] + архив + конфиг + трейлер.
/// Раунд 68: если передан `signer` — подписывает установщик (detached CMS
/// overlay между конфигом и трейлером). Алгоритм берётся из `signer.algorithm()`.
/// ВАЖНО: подпись работает только для in-memory сборки (где архив полностью в памяти).
/// Для streaming-сборки используйте `build_installer_to_writer` с `signer=None`.
pub fn build_installer(
    stub: &[u8],
    archive: &[u8],
    cfg: &SfxConfig,
    embed_dll: Option<&[u8]>,
    signer: Option<&dyn Signer>,
) -> Result<Vec<u8>, String> {
    let cfg_text = cfg.serialize().into_bytes();
    let dll = embed_dll.unwrap_or(&[]);
    
    // Собираем всё в буфер для подписи: stub + dll + archive + config
    let mut to_sign = Vec::with_capacity(stub.len() + dll.len() + archive.len() + cfg_text.len());
    to_sign.extend_from_slice(stub);
    to_sign.extend_from_slice(dll);
    to_sign.extend_from_slice(archive);
    to_sign.extend_from_slice(&cfg_text);
    
    // Считаем CRC32 по данным (без секции подписи и трейлера)
    let mut crc_state = crc32_begin();
    crc32_feed(&mut crc_state, dll);
    crc32_feed(&mut crc_state, archive);
    crc32_feed(&mut crc_state, &cfg_text);
    
    // Подписываем если есть signer
    let mut sig_len: u64 = 0;
    let mut signature_section = Vec::new();
    if let Some(signer) = signer {
        let alg = signer.algorithm();
        let cms = crate::signer::sign_detached_cms(signer, alg, &to_sign)
            .map_err(|e| format!("подпись установщика: {e}"))?;
        // Формируем секцию подписи: magic(4) + len(4) + payload
        signature_section.extend_from_slice(&SIG_SECTION_MAGIC);
        signature_section.extend_from_slice(&(cms.len() as u32).to_le_bytes());
        signature_section.extend_from_slice(&cms);
        sig_len = signature_section.len() as u64;
        // CRC32 включает секцию подписи
        crc32_feed(&mut crc_state, &SIG_SECTION_MAGIC);
        crc32_feed(&mut crc_state, &(cms.len() as u32).to_le_bytes());
        crc32_feed(&mut crc_state, &cms);
    }
    
    let mut flags = if dll.is_empty() { 0 } else { FLAG_EMBED_DLL };
    if sig_len > 0 {
        flags |= FLAG_HAS_SIGNATURE;
    }
    
    let trailer = Trailer {
        dll_offset: if dll.is_empty() { 0 } else { stub.len() as u64 },
        dll_len: dll.len() as u64,
        arc_offset: (stub.len() + dll.len()) as u64,
        arc_len: archive.len() as u64,
        cfg_offset: (stub.len() + dll.len() + archive.len()) as u64,
        cfg_len: cfg_text.len() as u64,
        flags,
        crc32: crc32_finish(crc_state),
        sig_len,
    };
    
    // Собираем итоговый установщик
    let mut out = Vec::new();
    out.extend_from_slice(stub);
    out.extend_from_slice(dll);
    out.extend_from_slice(archive);
    out.extend_from_slice(&cfg_text);
    out.extend_from_slice(&signature_section);
    out.extend_from_slice(&trailer.to_bytes());
    
    Ok(out)
}

/// Раунд 58 (44): аудит K-9/A-4 — сборка установщика БЕЗ удержания всего
/// архива в памяти: архив идёт потоком из Read, CRC считается на лету.
/// Подпись в streaming-режиме не поддерживается (нужен Tee writer для одновременной
/// записи в out и сборки данных для подписи). Используйте `build_installer` для
/// подписанных установщиков. Параметр `signer` игнорируется.
/// Возвращает длину записанного установщика.
pub fn build_installer_to_writer<W: std::io::Write>(
    out: &mut W,
    stub: &[u8],
    archive: &mut dyn std::io::Read,
    archive_len: u64,
    cfg: &SfxConfig,
    embed_dll: Option<&[u8]>,
    _signer: Option<&dyn Signer>, // игнорируется в streaming-режиме
) -> Result<u64, String> {
    let cfg_text = cfg.serialize().into_bytes();
    let dll = embed_dll.unwrap_or(&[]);

    out.write_all(stub).map_err(|e| format!("стаб: {e}"))?;

    let dll_offset = if dll.is_empty() { 0 } else { stub.len() as u64 };
    out.write_all(dll).map_err(|e| format!("dll: {e}"))?;
    let arc_offset = (stub.len() + dll.len()) as u64;
    // CRC по dll+архиву+конфигу — на лету, без копии всего архива
    let mut crc_state = crc32_begin();
    crc32_feed(&mut crc_state, dll);
    let mut copied = 0u64;
    let mut buf = vec![0u8; 1024 * 1024];
    while copied < archive_len {
        let want = buf.len().min((archive_len - copied) as usize);
        let n = archive
            .read(&mut buf[..want])
            .map_err(|e| format!("архив: {e}"))?;
        if n == 0 {
            return Err(format!("архив короче заголовка: {copied} из {archive_len}"));
        }
        out.write_all(&buf[..n])
            .map_err(|e| format!("запись архива: {e}"))?;
        crc32_feed(&mut crc_state, &buf[..n]);
        copied += n as u64;
    }
    let cfg_offset = (stub.len() + dll.len()) as u64 + archive_len;
    out.write_all(&cfg_text)
        .map_err(|e| format!("конфиг: {e}"))?;
    crc32_feed(&mut crc_state, &cfg_text);

    // Streaming: подпись не поддерживается (sig_len = 0, V1 трейлер)
    let sig_len: u64 = 0;
    let flags = if dll.is_empty() { 0 } else { FLAG_EMBED_DLL };
    let trailer = Trailer {
        dll_offset,
        dll_len: dll.len() as u64,
        arc_offset,
        arc_len: archive_len,
        cfg_offset,
        cfg_len: cfg_text.len() as u64,
        flags,
        crc32: crc32_finish(crc_state),
        sig_len,
    };
    out.write_all(&trailer.to_bytes())
        .map_err(|e| format!("трейлер: {e}"))?;
    let trailer_size = if sig_len > 0 { TRAILER_SIZE_V2 } else { TRAILER_SIZE };
    Ok(cfg_offset + cfg_text.len() as u64 + sig_len + trailer_size as u64)
}

/// Раунд 59 (10.5): размещение payload в дистрибутиве установщика.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PayloadPlacement {
    /// Весь архив внутри exe (прежнее поведение — `build_installer_to_writer`).
    Embedded,
    /// В exe только первый срез архива, остальные срезы — соседними файлами.
    FirstVolumeExternalRest,
    /// Архива в exe нет: рядом с установщиком лежит файл (или набор срезов).
    External,
}

/// Опции разрезанной сборки (раунд 59, 10.5).
#[derive(Clone, Debug)]
pub struct SplitBuildOptions {
    /// Размер среза в байтах (минимум 4 КиБ, как у `volumes::split_aura`);
    /// игнорируется, если заданы `slice_sizes`.
    pub volume_size: u64,
    pub placement: PayloadPlacement,
    /// Точные длины срезов по порядку (сумма = длина архива) — для готового
    /// многотомного .aura с исходными границами томов; None — равномерно.
    pub slice_sizes: Option<Vec<u64>>,
    /// Имена внешних файлов срезов по порядку 1..N (только имена); None —
    /// генерируются `{stem}-{n}.bin`. При FirstVolumeExternalRest имя
    /// первого среза не используется (он в exe), но список — полный.
    pub part_names: Option<Vec<String>>,
}

/// Отчёт разрезанной сборки (раунд 59, 10.5).
#[derive(Clone, Debug)]
pub struct SplitBuildReport {
    /// Длина записанного главного файла (exe).
    pub main_len: u64,
    /// (имя файла, размер) созданных внешних файлов по порядку срезов.
    pub parts: Vec<(String, u64)>,
    /// Всего срезов payload.
    pub volumes: u64,
}

/// Имя файла среза `n` при сборке из файлов: `{stem}-{n}.bin`.
pub fn installer_volume_name(stem: &str, n: u32) -> String {
    format!("{stem}-{n}.bin")
}

/// Раунд 59 (10.5): собрать многотомный/внешний дистрибутив потоково.
///
/// Первый проход — BLAKE3 каждого среза (архив перематывается Seek'ом),
/// второй — запись: главный файл получает стаб (+dll, +первый срез при
/// FirstVolumeExternalRest) + конфиг с именами/хэшами срезов + трейлер с
/// флагами MULTI/EXTERNAL; остальные срезы отдаются в `write_part` (читает
/// ровно `len` байт из переданного ридера). `progress` получает растущий
/// счётчик обработанных байт архива в пространстве 0..2*archive_len
/// (два прохода); возврат Err из него — отмена сборки вызывающим.
#[allow(clippy::too_many_arguments)]
pub fn build_installer_split_to_writers<W, A, F>(
    main_out: &mut W,
    stub: &[u8],
    archive: &mut A,
    archive_len: u64,
    cfg: &SfxConfig,
    embed_dll: Option<&[u8]>,
    opts: &SplitBuildOptions,
    volume_stem: &str,
    write_part: &mut F,
    progress: &mut dyn FnMut(u64) -> Result<(), String>,
) -> Result<SplitBuildReport, String>
where
    W: std::io::Write,
    A: std::io::Read + std::io::Seek,
    F: FnMut(&str, &mut dyn std::io::Read, u64) -> Result<(), String>,
{
    use std::io::SeekFrom;
    if opts.placement == PayloadPlacement::Embedded {
        return Err("режим Embedded собирается через build_installer_to_writer".into());
    }
    if archive_len == 0 {
        return Err("пустой архив".into());
    }
    // Границы срезов: точные (готовый многотомник) или равномерные.
    let slices: Vec<u64> = if let Some(sizes) = &opts.slice_sizes {
        if sizes.is_empty() || sizes.iter().any(|s| *s == 0) {
            return Err("размеры срезов пусты или содержат ноль".into());
        }
        let sum: u64 = sizes.iter().fold(0u64, |a, s| a.saturating_add(*s));
        if sum != archive_len {
            return Err(format!(
                "сумма размеров срезов {sum} ≠ длине архива {archive_len}"
            ));
        }
        sizes.clone()
    } else {
        if opts.volume_size < 4 * 1024 {
            return Err("размер тома слишком мал (минимум 4 КиБ)".into());
        }
        let n = archive_len.div_ceil(opts.volume_size);
        (0..n)
            .map(|i| opts.volume_size.min(archive_len - i * opts.volume_size))
            .collect()
    };
    let n_vols = slices.len() as u64;
    if let Some(names) = &opts.part_names {
        if names.len() as u64 != n_vols {
            return Err(format!(
                "имён файлов срезов задано {}, а срезов {}",
                names.len(),
                n_vols
            ));
        }
    }
    let name_at = |i0: usize| -> String {
        if let Some(names) = &opts.part_names {
            if let Some(n) = names.get(i0) {
                return n.clone();
            }
        }
        installer_volume_name(volume_stem, (i0 + 1) as u32)
    };
    let dll = embed_dll.unwrap_or(&[]);
    let mut buf = vec![0u8; 1024 * 1024];

    // Проход 1: хэши срезов.
    archive
        .seek(SeekFrom::Start(0))
        .map_err(|e| format!("архив: {e}"))?;
    let mut hashes: Vec<String> = Vec::with_capacity(n_vols as usize);
    let mut done1 = 0u64;
    for &slice_len in &slices {
        let mut hasher = blake3::Hasher::new();
        let mut left = slice_len;
        while left > 0 {
            let want = buf.len().min(left as usize);
            let n = archive
                .read(&mut buf[..want])
                .map_err(|e| format!("архив: {e}"))?;
            if n == 0 {
                return Err(format!("архив короче ожидаемого: {done1} из {archive_len}"));
            }
            hasher.update(&buf[..n]);
            left -= n as u64;
        }
        hashes.push(hasher.finalize().to_hex().to_string());
        done1 += slice_len;
        progress(done1)?;
    }

    let external = opts.placement == PayloadPlacement::External;
    let multi = n_vols > 1;
    // Не-внешний payload: первый срез всегда в главном файле (при одном
    // томе это весь архив — вырождается в обычную однофайловую сборку).
    let embedded_first = !external;
    let mut flags = if dll.is_empty() { 0 } else { FLAG_EMBED_DLL };
    if external {
        flags |= FLAG_PAYLOAD_EXTERNAL;
    }
    if multi {
        flags |= FLAG_PAYLOAD_MULTI;
    }
    let mut cfg2 = cfg.clone();
    cfg2.payload_file.clear();
    cfg2.volume_files.clear();
    cfg2.volume_size = 0;
    cfg2.payload_total = 0;
    cfg2.volume_hashes.clear();
    cfg2.volume_lens.clear();
    if multi {
        cfg2.volume_size = slices[0];
        cfg2.payload_total = archive_len;
        cfg2.volume_hashes = hashes.clone();
        cfg2.volume_lens = slices.clone();
        let start0 = if external { 0 } else { 1 };
        cfg2.volume_files = (start0..slices.len()).map(|i| name_at(i)).collect();
    } else if external {
        cfg2.payload_file = if let Some(names) = &opts.part_names {
            names[0].clone()
        } else {
            format!("{volume_stem}.aura")
        };
        cfg2.payload_total = archive_len;
        cfg2.volume_hashes = hashes.clone();
    }

    // Проход 2: главный файл + внешние срезы.
    archive
        .seek(SeekFrom::Start(0))
        .map_err(|e| format!("архив: {e}"))?;
    main_out.write_all(stub).map_err(|e| format!("стаб: {e}"))?;
    main_out.write_all(dll).map_err(|e| format!("dll: {e}"))?;
    let mut crc_state = crc32_begin();
    crc32_feed(&mut crc_state, dll);
    let arc_offset = (stub.len() + dll.len()) as u64;
    let first_len = slices[0];
    let mut parts: Vec<(String, u64)> = Vec::new();
    let drain_check = |limited: &mut dyn std::io::Read| -> Result<(), String> {
        let mut sink = [0u8; 8192];
        let mut extra = 0u64;
        loop {
            let n = limited.read(&mut sink).map_err(|e| format!("архив: {e}"))?;
            if n == 0 {
                break;
            }
            extra += n as u64;
        }
        if extra > 0 {
            return Err("write_part не прочитал срез целиком".into());
        }
        Ok(())
    };
    if embedded_first {
        let mut left = first_len;
        while left > 0 {
            let want = buf.len().min(left as usize);
            let n = archive
                .read(&mut buf[..want])
                .map_err(|e| format!("архив: {e}"))?;
            if n == 0 {
                return Err("архив короче ожидаемого (первый срез)".into());
            }
            main_out
                .write_all(&buf[..n])
                .map_err(|e| format!("запись установщика: {e}"))?;
            crc32_feed(&mut crc_state, &buf[..n]);
            left -= n as u64;
        }
        progress(archive_len + first_len)?;
    } else {
        // Внешний payload: первый срез (или единственный файл) — callback'ом.
        let name = if multi {
            name_at(0)
        } else {
            cfg2.payload_file.clone()
        };
        let mut limited = std::io::Read::take(&mut *archive, first_len);
        write_part(&name, &mut limited, first_len)?;
        drain_check(&mut limited)?;
        parts.push((name, first_len));
        progress(archive_len + first_len)?;
    }

    let cfg_text = cfg2.serialize().into_bytes();
    let cfg_offset = arc_offset + if embedded_first { first_len } else { 0 };
    main_out
        .write_all(&cfg_text)
        .map_err(|e| format!("конфиг: {e}"))?;
    crc32_feed(&mut crc_state, &cfg_text);
    let trailer = Trailer {
        dll_offset: if dll.is_empty() { 0 } else { stub.len() as u64 },
        dll_len: dll.len() as u64,
        arc_offset,
        arc_len: if embedded_first { first_len } else { 0 },
        cfg_offset,
        cfg_len: cfg_text.len() as u64,
        flags,
        crc32: crc32_finish(crc_state),
        sig_len: 0,
    };
    main_out
        .write_all(&trailer.to_bytes())
        .map_err(|e| format!("трейлер: {e}"))?;
    let main_len = cfg_offset + cfg_text.len() as u64 + TRAILER_SIZE as u64;

    // Срезы 2..N — внешними файлами.
    let mut done = first_len;
    for (idx, &slice_len) in slices.iter().enumerate().skip(1) {
        let name = name_at(idx);
        let mut limited = std::io::Read::take(&mut *archive, slice_len);
        write_part(&name, &mut limited, slice_len)?;
        drain_check(&mut limited)?;
        parts.push((name, slice_len));
        done += slice_len;
        progress(archive_len + done)?;
    }
    Ok(SplitBuildReport {
        main_len,
        parts,
        volumes: n_vols,
    })
}

// ---------------------------------------------------------------------------
// Раунд 59 (10.5): сборка payload из срезов на стороне установщика.
// ---------------------------------------------------------------------------

enum PayloadSegment {
    Embedded {
        offset: u64,
        len: u64,
        hash: Option<String>,
        label: String,
    },
    File {
        name: String,
        path: std::path::PathBuf,
        expected_len: Option<u64>,
        hash: Option<String>,
    },
}

/// Ожидаемая длина среза `index` (0-based) при полной длине и размере среза.
fn slice_expected_len(total: u64, volume_size: u64, index: usize) -> Option<u64> {
    if volume_size == 0 {
        return None;
    }
    let start = volume_size.checked_mul(index as u64)?;
    if start >= total {
        return Some(0);
    }
    Some(volume_size.min(total - start))
}

/// Аудит 2026-12-13 (В-10): имя внешнего тома из конфига обязано быть
/// обычным именем файла без разделителей/`.`/`..`/двоеточия — иначе
/// `dir.join(name)` уводил чтение за пределы каталога установщика.
fn safe_volume_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    let bad = || format!("Небезопасное имя файла тома в конфиге установщика: {name:?}");
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains(':')
    {
        return Err(bad());
    }
    match std::path::Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
    {
        Some(file_name) if file_name == name => Ok(name.to_string()),
        _ => Err(bad()),
    }
}

fn payload_segments(
    exe: &std::path::Path,
    trailer: &Trailer,
    cfg: &SfxConfig,
) -> Result<Vec<PayloadSegment>, String> {
    let dir = exe
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let hash_at = |i: usize| cfg.volume_hashes.get(i).cloned().filter(|h| !h.is_empty());
    let external = trailer.flags & FLAG_PAYLOAD_EXTERNAL != 0;
    let multi = trailer.flags & FLAG_PAYLOAD_MULTI != 0;
    let mut segs = Vec::new();
    if external && !multi {
        if cfg.payload_file.trim().is_empty() {
            return Err(
                "Это не установщик AuraArc: внешний payload без имени файла (PayloadFile)".into(),
            );
        }
        let name = safe_volume_name(&cfg.payload_file)?;
        segs.push(PayloadSegment::File {
            path: dir.join(&name),
            expected_len: (cfg.payload_total > 0).then_some(cfg.payload_total),
            hash: hash_at(0),
            name,
        });
        return Ok(segs);
    }
    if external && multi {
        if cfg.volume_size == 0 || cfg.payload_total == 0 {
            return Err("Повреждённая конфигурация многотомного payload \
                        (нет VolumeSize/PayloadTotal)"
                .into());
        }
        for (i, raw_name) in cfg.volume_files.iter().enumerate() {
            let name = safe_volume_name(raw_name)?;
            segs.push(PayloadSegment::File {
                path: dir.join(&name),
                expected_len: cfg
                    .volume_lens
                    .get(i)
                    .copied()
                    .or_else(|| slice_expected_len(cfg.payload_total, cfg.volume_size, i)),
                hash: hash_at(i),
                name: name.clone(),
            });
        }
        if segs.is_empty() {
            return Err("Это не установщик AuraArc: нет списка файлов томов".into());
        }
        return Ok(segs);
    }
    let label = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "установщик".into());
    segs.push(PayloadSegment::Embedded {
        offset: trailer.arc_offset,
        len: trailer.arc_len,
        hash: if multi { hash_at(0) } else { None },
        label,
    });
    if multi {
        if cfg.volume_size == 0 || cfg.payload_total == 0 {
            return Err("Повреждённая конфигурация многотомного payload \
                        (нет VolumeSize/PayloadTotal)"
                .into());
        }
        for (j, raw_name) in cfg.volume_files.iter().enumerate() {
            let name = safe_volume_name(raw_name)?;
            let i = j + 1;
            segs.push(PayloadSegment::File {
                path: dir.join(&name),
                expected_len: cfg
                    .volume_lens
                    .get(i)
                    .copied()
                    .or_else(|| slice_expected_len(cfg.payload_total, cfg.volume_size, i)),
                hash: hash_at(i),
                name: name.clone(),
            });
        }
    }
    Ok(segs)
}

/// Раунд 59 (10.5): собрать единый .aura из срезов payload в `out`.
/// Проверяет существование, размер и BLAKE3 каждого внешнего среза —
/// ошибка называет конкретный файл. Возвращает длину собранного архива.
pub fn assemble_sfx_payload(
    exe: &std::path::Path,
    trailer: &Trailer,
    cfg: &SfxConfig,
    out: &mut dyn std::io::Write,
) -> Result<u64, String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let segs = payload_segments(exe, trailer, cfg)?;
    let mut buf = vec![0u8; 1024 * 1024];
    let mut total_written = 0u64;
    let verify_hash =
        |label: &str, hasher: &blake3::Hasher, expected: &Option<String>| -> Result<(), String> {
            if let Some(exp) = expected {
                let got = hasher.finalize().to_hex().to_string();
                if !got.eq_ignore_ascii_case(exp) {
                    return Err(format!(
                        "{label}: контрольная сумма тома не совпала (файл повреждён)"
                    ));
                }
            }
            Ok(())
        };
    for seg in &segs {
        match seg {
            PayloadSegment::Embedded {
                offset,
                len,
                hash,
                label,
            } => {
                let mut f =
                    std::fs::File::open(exe).map_err(|e| format!("{}: {e}", exe.display()))?;
                f.seek(SeekFrom::Start(*offset))
                    .map_err(|e| format!("{}: {e}", exe.display()))?;
                let mut hasher = blake3::Hasher::new();
                let mut left = *len;
                while left > 0 {
                    let want = buf.len().min(left as usize);
                    let n = f
                        .read(&mut buf[..want])
                        .map_err(|e| format!("{label}: {e}"))?;
                    if n == 0 {
                        return Err(format!(
                            "{label}: встроенная часть payload короче ожидаемой ({len} байт)"
                        ));
                    }
                    out.write_all(&buf[..n])
                        .map_err(|e| format!("запись временного архива: {e}"))?;
                    hasher.update(&buf[..n]);
                    left -= n as u64;
                    total_written += n as u64;
                }
                verify_hash(label, &hasher, hash)?;
            }
            PayloadSegment::File {
                name,
                path,
                expected_len,
                hash,
            } => {
                let mut f = match std::fs::File::open(path) {
                    Ok(f) => f,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        return Err(format!(
                            "Не найден файл тома payload: {name} \
                             (вставьте диск с томами или положите файл рядом с установщиком)"
                        ));
                    }
                    Err(e) => return Err(format!("{name}: {e}")),
                };
                if let Some(exp) = expected_len {
                    let actual = f.metadata().map_err(|e| format!("{name}: {e}"))?.len();
                    if actual != *exp {
                        return Err(format!(
                            "{name}: размер {actual} ≠ ожидаемого {exp} \
                             (том неполный или от другого пакета)"
                        ));
                    }
                }
                let mut hasher = blake3::Hasher::new();
                let mut written = 0u64;
                loop {
                    let n = f.read(&mut buf).map_err(|e| format!("{name}: {e}"))?;
                    if n == 0 {
                        break;
                    }
                    out.write_all(&buf[..n])
                        .map_err(|e| format!("запись временного архива: {e}"))?;
                    hasher.update(&buf[..n]);
                    written += n as u64;
                }
                if let Some(exp) = expected_len {
                    if written != *exp {
                        return Err(format!(
                            "{name}: прочитано {written} из ожидаемых {exp} байт"
                        ));
                    }
                }
                verify_hash(name, &hasher, hash)?;
                total_written += written;
            }
        }
    }
    Ok(total_written)
}

/// Раунд 59 (10.5): первые байты payload (детектор формата/шифрования в
/// стабах) — из первого среза, где бы он ни лежал.
pub fn read_sfx_payload_head(
    exe: &std::path::Path,
    trailer: &Trailer,
    cfg: &SfxConfig,
    max: u64,
) -> Result<Vec<u8>, String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let segs = payload_segments(exe, trailer, cfg)?;
    let first = segs
        .first()
        .ok_or_else(|| "Это не установщик AuraArc: payload пуст".to_string())?;
    let want = max as usize;
    let mut buf = vec![0u8; want];
    match first {
        PayloadSegment::Embedded { offset, len, .. } => {
            let take = (*len).min(max) as usize;
            if take == 0 {
                return Ok(Vec::new());
            }
            let mut f = std::fs::File::open(exe).map_err(|e| format!("{}: {e}", exe.display()))?;
            f.seek(SeekFrom::Start(*offset))
                .map_err(|e| format!("{}: {e}", exe.display()))?;
            f.read_exact(&mut buf[..take])
                .map_err(|e| format!("{}: {e}", exe.display()))?;
            buf.truncate(take);
            Ok(buf)
        }
        PayloadSegment::File { name, path, .. } => {
            let mut f = std::fs::File::open(path).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    format!(
                        "Не найден файл тома payload: {name} \
                         (вставьте диск с томами или положите файл рядом с установщиком)"
                    )
                } else {
                    format!("{name}: {e}")
                }
            })?;
            let n = f.read(&mut buf).map_err(|e| format!("{name}: {e}"))?;
            buf.truncate(n);
            Ok(buf)
        }
    }
}

/// Раунд 59 (10.4a): валидация готового .aura как источника SFX —
/// набор томов непрерывен, индекс открывается (с паролем, если задан).
/// Возвращает тома по порядку; перекомпрессия не выполняется.
pub fn validate_aura_source(
    path: &std::path::Path,
    password: Option<&str>,
) -> Result<Vec<std::path::PathBuf>, String> {
    let vols = crate::volumes::aura_source_volumes(path)?;
    let secret = password
        .filter(|p| !p.is_empty())
        .map(|p| crate::aura::AuraSecret::Password(p.to_string()));
    crate::aura::open_index_secret(path, secret.as_ref())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(vols)
}

/// Прочитать конфиг из файла установщика (для отображения в GUI).
pub fn read_installer_config(installer_bytes: &[u8]) -> Option<String> {
    let trailer = Trailer::parse(installer_bytes)?;
    if !trailer.ranges_within(installer_bytes.len() as u64) {
        return None;
    }
    // 32-битные смещения могут не влезть в usize (32-битная платформа) …
    let cfg_off = usize::try_from(trailer.cfg_offset).ok()?;
    let cfg_len = usize::try_from(trailer.cfg_len).ok()?;
    // … а cfg_off + cfg_len — переполниться
    let cfg_end = cfg_off.checked_add(cfg_len)?;
    if cfg_end > installer_bytes.len() {
        return None;
    }
    String::from_utf8(installer_bytes[cfg_off..cfg_end].to_vec()).ok()
}

/// Раунд 58 (51): редактирование готового установщика — заменить конфиг
/// (тексты/ярлыки/RunProgram/модуль/тема…) БЕЗ перепаковки payload:
/// область [cfg_offset .. файл-64] перезаписывается новым конфигом,
/// трейлер перестраивается (новые cfg_len/crc32). Payload и dll не
/// затрагиваются, смещения валидны. Атомарная запись tmp→rename.
pub fn write_installer_config(path: &std::path::Path, cfg: &SfxConfig) -> Result<(), String> {
    let mut bytes = std::fs::read(path).map_err(|e| format!("чтение установщика: {e}"))?;
    if bytes.len() < TRAILER_SIZE {
        return Err("Файл слишком мал для установщика AuraArc".into());
    }
    let trailer = Trailer::parse(&bytes).ok_or("Это не установщик AuraArc (трейлер не найден)")?;
    if !trailer.ranges_within(bytes.len() as u64) {
        return Err("Повреждённый трейлер установщика (диапазоны за пределами файла)".into());
    }
    let cfg_off = usize::try_from(trailer.cfg_offset).map_err(|_| "cfg_offset вне usize")?;
    if cfg_off > bytes.len().saturating_sub(TRAILER_SIZE) {
        return Err("Повреждённый трейлер установщика".into());
    }
    let cfg_text = cfg.serialize().into_bytes();
    // Раунд 59 (10.5): флаги размещения payload (MULTI/EXTERNAL) при правке
    // конфига сохраняются — иначе стаб перестанет собирать payload из срезов.
    let flags = (trailer.flags & !FLAG_EMBED_DLL)
        | if trailer.dll_len > 0 {
            FLAG_EMBED_DLL
        } else {
            0
        };
    // CRC по dll+архиву+конфигу — dll и архив не менялись, пересчитываем
    // лениво: вместо перечитывания считаем crc только конфига поверх
    // СОХРАНЁННОГО состояния нельзя — crc32 не инкрементально отменяема.
    // Поэтому: crc_state = crc32(dll) ⊕ crc32(arc) ⊕ crc32(new_cfg) нельзя
    // вывести — пересчитываем по областям файла (dll+arc читаются с диска
    // поточно через уже прочитанный bytes — он в памяти).
    let mut crc_state = crc32_begin();
    let dll_len = usize::try_from(trailer.dll_len).map_err(|_| "dll_len вне usize")?;
    let arc_off = usize::try_from(trailer.arc_offset).map_err(|_| "arc_offset вне usize")?;
    let arc_len = usize::try_from(trailer.arc_len).map_err(|_| "arc_len вне usize")?;
    if dll_len > 0 {
        let dll_off = usize::try_from(trailer.dll_offset).map_err(|_| "dll_offset вне usize")?;
        let dll_end = dll_off
            .checked_add(dll_len)
            .ok_or("Повреждённый трейлер установщика")?;
        if dll_end > bytes.len() {
            return Err("Повреждённый трейлер установщика".into());
        }
        crc32_feed(&mut crc_state, &bytes[dll_off..dll_end]);
    }
    let arc_end = arc_off
        .checked_add(arc_len)
        .ok_or("Повреждённый трейлер установщика")?;
    if arc_end > bytes.len() {
        return Err("Повреждённый трейлер установщика".into());
    }
    crc32_feed(&mut crc_state, &bytes[arc_off..arc_end]);
    crc32_feed(&mut crc_state, &cfg_text);
    let new_trailer = Trailer {
        dll_offset: trailer.dll_offset,
        dll_len: trailer.dll_len,
        arc_offset: trailer.arc_offset,
        arc_len: trailer.arc_len,
        cfg_offset: trailer.cfg_offset,
        cfg_len: cfg_text.len() as u64,
        flags,
        crc32: crc32_finish(crc_state),
        sig_len: trailer.sig_len,
    };
    bytes.truncate(cfg_off);
    bytes.extend_from_slice(&cfg_text);
    bytes.extend_from_slice(&new_trailer.to_bytes());
    // Атомарная замена через MoveFileExW (Windows) / rename (Unix):
    // уникальный tmp рядом → запись → fsync → атомарная замена.
    // Оригинал не трогаем до успешной замены: сбой питания/процесса
    // оставляет либо старый, либо новый установщик, но не отсутствие файла.
    let tmp = crate::disk::unique_tmp_sibling(path, "aura-edit.tmp");
    let write_tmp = (|| -> Result<(), String> {
        use std::io::Write as _;
        let mut f = std::fs::File::create(&tmp).map_err(|e| format!("запись tmp: {e}"))?;
        f.write_all(&bytes)
            .map_err(|e| format!("запись tmp: {e}"))?;
        f.sync_all().map_err(|e| format!("fsync tmp: {e}"))?;
        Ok(())
    })();
    if let Err(e) = write_tmp {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    crate::disk::atomic_replace_from_temp(&tmp, path)
        .map_err(|e| format!("замена установщика: {e}"))?;
    Ok(())
}

/// Раунд 58 (51): конфиг готового установщика в модель SfxConfig.
pub fn read_installer_sfx_config(path: &std::path::Path) -> Result<SfxConfig, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("чтение установщика: {e}"))?;
    let text = read_installer_config(&bytes).ok_or("Это не установщик AuraArc")?;
    Ok(SfxConfig::parse(&text))
}

/// Аудит 2026-12-13 (CWE-377): временный каталог в общем temp обязан быть
/// непредсказуемым (случайный суффикс) — раньше имя строилось только из
/// миллисекунд/PID+счётчика и каталог можно было заранее подложить
/// symlink-ом. `create_dir` (не `create_dir_all`) откажет при коллизии.
fn unique_temp_dir(tag: &str) -> Result<std::path::PathBuf, String> {
    let mut rng = [0u8; 8];
    getrandom::getrandom(&mut rng).map_err(|e| format!("getrandom (temp): {e}"))?;
    let suffix: String = rng.iter().map(|b| format!("{b:02x}")).collect();
    let dir = std::env::temp_dir().join(format!("aura_sfx_{tag}_{suffix}"));
    std::fs::create_dir(&dir).map_err(|e| format!("временный каталог: {e}"))?;
    Ok(dir)
}

/// Раунд 58 (53): список записей payload готового установщика
/// (имя, размер) — для панели правки содержимого в GUI.
pub fn installer_payload_entries(
    path: &std::path::Path,
    password: Option<&str>,
) -> Result<Vec<(String, u64)>, String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).map_err(|e| format!("чтение установщика: {e}"))?;
    let file_len = f.metadata().map_err(|e| e.to_string())?.len();
    if file_len < TRAILER_SIZE as u64 {
        return Err("Файл слишком мал для установщика AuraArc".into());
    }
    f.seek(SeekFrom::End(-(TRAILER_SIZE as i64)))
        .map_err(|e| e.to_string())?;
    let mut tail = [0u8; TRAILER_SIZE];
    f.read_exact(&mut tail).map_err(|e| e.to_string())?;
    let trailer = Trailer::parse(&tail).ok_or("Это не установщик AuraArc")?;
    if !trailer.ranges_within(file_len) {
        return Err("Повреждённый трейлер установщика (диапазоны за пределами файла)".into());
    }
    let work = unique_temp_dir("list")?;
    let tmp = work.join("payload.aura");
    let res = (|| {
        {
            let mut out = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
            copy_range(&mut f, trailer.arc_offset, trailer.arc_len, &mut out)
                .map_err(|e| e.to_string())?;
        }
        let (index, _, _) = crate::aura::open_index_secret(
            &tmp,
            password
                .map(|p| crate::aura::AuraSecret::Password(p.to_string()))
                .as_ref(),
        )
        .map_err(|e| format!("payload: {e}"))?;
        Ok(index
            .files
            .iter()
            .map(|f| (f.name.clone(), f.size))
            .collect())
    })();
    let _ = std::fs::remove_dir_all(&work);
    res
}

/// Раунд 58 (53): правка СОДЕРЖИМОГО готового установщика — какие записи
/// payload удалить, чем заменить, что добавить.
#[derive(Default, Debug, Clone)]
pub struct PayloadEdit {
    /// Имена записей payload для удаления (tombstone; «sub/dir/»).
    pub remove: Vec<String>,
    /// Замена: имя записи payload → путь к новому файлу на диске.
    pub replace: Vec<(String, std::path::PathBuf)>,
    /// Новые файлы (кладутся по basename в корень payload).
    pub add: Vec<std::path::PathBuf>,
}

/// Скопировать байты [start..start+len) из файла в writer (поточно).
fn copy_range(
    f: &mut std::fs::File,
    start: u64,
    len: u64,
    out: &mut dyn std::io::Write,
) -> std::io::Result<u64> {
    use std::io::{Read, Seek, SeekFrom};
    f.seek(SeekFrom::Start(start))?;
    let mut copied = 0u64;
    let mut buf = vec![0u8; 1024 * 1024];
    while copied < len {
        let want = buf.len().min((len - copied) as usize);
        let n = f.read(&mut buf[..want])?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "payload короче трейлера",
            ));
        }
        out.write_all(&buf[..n])?;
        copied += n as u64;
    }
    Ok(copied)
}

/// Раунд 58 (53): редактирование файлов ВНУТРИ готового SFX:
/// удалить (tombstone), заменить, добавить — payload перепаковывается
/// только для новых данных (append), старые чанки не трогаются;
/// установщик пересобирается (стаб/dll/конфиг сохраняются).
pub fn edit_installer_payload(
    path: &std::path::Path,
    cfg: &SfxConfig,
    level: u32,
    password: Option<&str>,
    edit: &PayloadEdit,
) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).map_err(|e| format!("чтение установщика: {e}"))?;
    let file_len = f.metadata().map_err(|e| e.to_string())?.len();
    if file_len < TRAILER_SIZE as u64 {
        return Err("Файл слишком мал для установщика AuraArc".into());
    }
    f.seek(SeekFrom::End(-(TRAILER_SIZE as i64)))
        .map_err(|e| e.to_string())?;
    let mut tail = [0u8; TRAILER_SIZE];
    f.read_exact(&mut tail).map_err(|e| e.to_string())?;
    let trailer = Trailer::parse(&tail).ok_or("Это не установщик AuraArc")?;
    if !trailer.ranges_within(file_len) {
        return Err("Повреждённый трейлер установщика (диапазоны за пределами файла)".into());
    }
    let arc_off = trailer.arc_offset;
    let arc_len = trailer.arc_len;
    let dll_len = trailer.dll_len;

    // Аудит 2026-12-13 (CWE-377): случайный суффикс (см. unique_temp_dir).
    let work = unique_temp_dir("payload_edit")?;
    let work_cleanup = work.clone();
    // Временный .exe рядом с установщиком: уникальное имя (не фиксированное
    // `*.aura-edit.exe`), чтобы параллельные правки не делили один файл.
    let tmp_exe = crate::disk::unique_tmp_sibling(path, "aura-edit.exe");
    let tmp_exe_cleanup = tmp_exe.clone();
    let result = (move || -> Result<(), String> {
        // 1) payload → временный .aura (поток, без копии в RAM)
        let tmp_aura = work.join("payload.aura");
        {
            let mut out = std::fs::File::create(&tmp_aura).map_err(|e| e.to_string())?;
            copy_range(&mut f, arc_off, arc_len, &mut out).map_err(|e| e.to_string())?;
            out.sync_all().map_err(|e| e.to_string())?;
        }

        // 2) tombstone: удаляемые и заменяемые записи
        let mut names: Vec<String> = edit.remove.clone();
        names.extend(edit.replace.iter().map(|(name, _)| name.clone()));
        names.sort();
        names.dedup();
        if !names.is_empty() {
            crate::aura::append_aura_m_with_removals(
                &tmp_aura,
                &[],
                level,
                password,
                crate::aura::CompressMethod::Hybr,
                &names,
            )
            .map_err(|e| format!("удаление записей: {e}"))?;
        }

        // 3) staging: замены кладутся по исходным именам записей
        // (включая вложенность «sub/dir/файл»), добавления — по basename
        let staged = !edit.replace.is_empty();
        if staged {
            let staging = work.join("staging");
            for (name, src) in &edit.replace {
                let rel = name.trim_end_matches('/');
                let dest = staging.join(rel.replace('/', "\\"));
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                std::fs::copy(src, &dest).map_err(|e| format!("замена {}: {}", rel, e))?;
            }
            // добавляем ПОТОМКИ staging (не сам каталог — иначе записи
            // получили бы префикс «staging/»): имена = относительные пути
            let mut roots: Vec<std::path::PathBuf> = Vec::new();
            for child in std::fs::read_dir(&staging).map_err(|e| e.to_string())? {
                let child = child.map_err(|e| e.to_string())?.path();
                roots.push(child);
            }
            if roots.is_empty() {
                return Err("Замена: пустой staging".into());
            }
            crate::aura::append_aura_m(
                &tmp_aura,
                &roots,
                level,
                password,
                crate::aura::CompressMethod::Hybr,
            )
            .map_err(|e| format!("замена записей: {e}"))?;
        }
        if !edit.add.is_empty() {
            // добавления идут напрямую (collect_entries даст basename)
            crate::aura::append_aura_m(
                &tmp_aura,
                &edit.add,
                level,
                password,
                crate::aura::CompressMethod::Hybr,
            )
            .map_err(|e| format!("добавление записей: {e}"))?;
        }

        // 4) пересборка установщика: старый стаб + [dll] + новый payload
        let stub_len = if dll_len > 0 {
            trailer.dll_offset
        } else {
            arc_off
        };
        let mut stub = Vec::new();
        if stub_len > 0 {
            stub.try_reserve_exact(stub_len as usize).ok();
            copy_range(&mut f, 0, stub_len, &mut stub).map_err(|e| e.to_string())?;
        }
        let mut dll = Vec::new();
        if dll_len > 0 {
            dll.try_reserve_exact(dll_len as usize).ok();
            copy_range(&mut f, trailer.dll_offset, dll_len, &mut dll).map_err(|e| e.to_string())?;
        }
        {
            let mut out = std::fs::File::create(&tmp_exe).map_err(|e| e.to_string())?;
            let mut payload = std::fs::File::open(&tmp_aura).map_err(|e| e.to_string())?;
            let payload_len = payload.metadata().map_err(|e| e.to_string())?.len();
            build_installer_to_writer(&mut out, &stub, &mut payload, payload_len, cfg, {
                if dll.is_empty() {
                    None
                } else {
                    Some(dll.as_slice())
                }
            }, None)?;
            out.sync_all().map_err(|e| e.to_string())?;
        }
        // 5) атомарная замена установщика.
        // Важно: исходный файл f ещё открыт — на Windows MoveFileEx(REPLACE_EXISTING)
        // для открытого назначения возвращает ERROR_ACCESS_DENIED, поэтому
        // закрываем дескриптор до замены (stub/dll уже в памяти, payload — в tmp_aura).
        drop(f);
        crate::disk::atomic_replace_from_temp(&tmp_exe, path)
            .map_err(|e| format!("замена установщика: {e}"))?;
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&work_cleanup);
    if result.is_err() {
        // Неудавшаяся пересборка не должна оставлять собранный наполовину
        // временный установщик рядом с оригиналом (оригинал не тронут).
        let _ = std::fs::remove_file(&tmp_exe_cleanup);
    }
    result
}

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn license_key_check() {
        // раунд 56: нормализация ввода (пробелы/дефисы/регистр).
        // Аудит 2026-12-13 (В-8): хэши v2 солёные — два вызова дают разные
        // строки, но оба обязаны проходить проверку; легаси-BLAKE3 тоже.
        let hash = license_key_hash("ABCD-1234-efgh");
        assert!(hash.starts_with("v2$"));
        assert_ne!(hash, license_key_hash("abcd 1234 EFGH"));
        assert!(license_key_ok(&[hash.clone()], "abcd_1234_efgh"));
        let legacy = blake3::hash(b"ABCD1234EFGH").to_hex().to_string();
        assert!(license_key_ok(&[legacy], "abcd-1234-efgh"));
        assert!(license_key_ok(
            std::slice::from_ref(&hash),
            "ABCD-1234-EFGH"
        ));
        assert!(license_key_ok(std::slice::from_ref(&hash), "abcd1234efgh"));
        assert!(!license_key_ok(&[hash], "wrong-key"));
        assert!(!license_key_ok(&[license_key_hash("k1")], ""));
        // пустой список ключей — проверка не требуется
        assert!(license_key_ok(&[], "anything"));
        // хэши читаются из конфига без потерь
        let mut c = SfxConfig::default();
        c.password_hint = "Введите пароль:".into();
        c.license_keys = vec![license_key_hash("секретный-ключ")];
        let back = SfxConfig::parse(&c.serialize());
        assert_eq!(back.password_hint, c.password_hint);
        assert_eq!(back.license_keys, c.license_keys);
    }

    #[test]
    fn registry_roundtrip() {
        let mut c = SfxConfig::default();
        c.registry = vec![
            RegistrySpec {
                hive: "HKLM".into(),
                key: "Software\\MyApp".into(),
                name: "Version".into(),
                value_type: "REG_DWORD".into(),
                value: "1".into(),
            },
            RegistrySpec {
                hive: "HKCU".into(),
                key: "Environment".into(),
                name: "Path".into(),
                value_type: "REG_EXPAND_SZ".into(),
                value: "%PATH%;C:\\MyApp".into(),
            },
            RegistrySpec {
                hive: "HKCR".into(),
                key: ".myapp".into(),
                name: String::new(),
                value_type: "REG_SZ".into(),
                value: "MyApp.Document".into(),
            },
            RegistrySpec {
                hive: "HKU".into(),
                key: ".DEFAULT\\Environment".into(),
                name: "TEMP".into(),
                value_type: "REG_MULTI_SZ".into(),
                value: "C:\\Temp;D:\\Temp".into(),
            },
        ];
        let back = SfxConfig::parse(&c.serialize());
        assert_eq!(back.registry.len(), c.registry.len());
        for (i, (orig, rt)) in c.registry.iter().zip(back.registry.iter()).enumerate() {
            assert_eq!(orig.hive, rt.hive, "registry[{i}].hive");
            assert_eq!(orig.key, rt.key, "registry[{i}].key");
            assert_eq!(orig.name, rt.name, "registry[{i}].name");
            assert_eq!(orig.value_type, rt.value_type, "registry[{i}].value_type");
            assert_eq!(orig.value, rt.value, "registry[{i}].value");
        }
    }

    #[test]
    fn registry_default_empty() {
        let c = SfxConfig::default();
        assert!(c.registry.is_empty());
    }
}
