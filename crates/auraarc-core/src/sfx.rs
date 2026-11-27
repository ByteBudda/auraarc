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
pub const TRAILER_SIZE: usize = 64;
pub const FLAG_EMBED_DLL: u32 = 0x1;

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
}

/// Модель конфигурации установщика AuraArc.
#[derive(Clone, Debug, PartialEq)]
pub struct SfxConfig {
    pub title: String,
    pub begin_prompt: String,        // "" — без вопроса
    pub extract_title: String,       // заголовок окна прогресса
    pub install_path: String,        // с переменными окружения; "*" в конце — спросить пользователя
    pub run_programs: Vec<String>,   // относительно каталога установки; %TARGET% — путь установки
    pub run_wait: bool,              // ждать завершения RunProgram
    pub shortcuts: Vec<ShortcutSpec>,
    pub finish_message: String,      // "" — без сообщения
    pub auto_start: bool,            // запустить RunProgram после закрытия
    pub silent: bool,                // без диалогов
    pub overwrite: u32,              // 0 — спрашивать, 1 — перезаписывать, 2 — пропускать
    pub delete_temp: bool,
    pub elevation: bool,             // запуск с правами администратора
    pub progress: bool,              // показывать окно прогресса
    pub module: String,              // SFX-модуль: "glass" | "classic"
    /// Раунд 55: тема установщика (светлая/тёмная) — фиксируется в конфиге
    /// при сборке (по settings.dark_theme); старые конфиги — как модуль.
    pub light: bool,
    pub image: String,               // фоновая картинка карточки: base64 BMP ("" — нет)
    pub readme: String,              // README-текст ("" — нет)
    pub license: String,             // текст лицензии ("" — нет)
    /// Раунд 56: пароль payload (подсказка/подпись диалога; "" — без пароля,
    /// "1" — пароль есть, стандартный текст вопроса)
    pub password_hint: String,
    /// Раунд 56: лицензионные ключи — BLAKE3-хэши нормализованного ввода
    /// (hex, lowercase); пусто — ключ не требуется
    pub license_keys: Vec<String>,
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
            readme: String::new(),
            license: String::new(),
            password_hint: String::new(),
            license_keys: Vec::new(),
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
            let key = if i == 0 { "RunProgram".to_string() } else { format!("RunProgram{}", i + 1) };
            add_line(&mut s, &key, rp);
        }
        if self.run_wait {
            s.push_str("RunProgramWait=\"1\"\r\n");
        }
        for sc in &self.shortcuts {
            // каждое поле экранируется отдельно: запятые внутри поля
            // превращаются в \, и не ломают разбор loc,name,target,args
            let v = format!(
                "{},{},{},{}",
                escape(&sc.loc),
                escape(&sc.name),
                escape(&sc.target),
                escape(&sc.args)
            );
            s.push_str(&format!("Shortcut=\"{v}\"\r\n"));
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
            s.push_str("Progress=\"1\"
");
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
        let mut s = Self {
            title: String::new(),
            begin_prompt: String::new(),
            extract_title: String::new(),
            install_path: String::new(),
            run_programs: Vec::new(),
            run_wait: false,
            shortcuts: Vec::new(),
            finish_message: String::new(),
            auto_start: false,
            silent: false,
            overwrite: 0,
            delete_temp: false,
            elevation: false,
            progress: false,
            module: String::new(),
            image: String::new(),
            readme: String::new(),
            license: String::new(),
            password_hint: String::new(),
            license_keys: Vec::new(),
            // раунд 55: если ключа Light нет — тема по модулю (старые конфиги)
            light: true,
        };
        let mut light_seen = false;
        for raw in block.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with(';') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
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
                "RunProgram" | "RunProgram2" | "RunProgram3" | "RunProgram4" | "RunProgram5"
                | "RunProgram6" | "RunProgram7" | "RunProgram8" | "RunProgram9" => {
                    if !value.is_empty() {
                        s.run_programs.push(value);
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
                            args: fields.get(3).map(|p| unescape(p.trim())).unwrap_or_default(),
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
                "Readme" => s.readme = value,
                "License" => s.license = value,
                "PasswordHint" => s.password_hint = value,
                "LicenseKey" => {
                    if !value.is_empty() {
                        s.license_keys.push(value.to_lowercase());
                    }
                }
                _ => {}
            }
        }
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

/// BLAKE3-хэш нормализованного ключа (hex, lowercase) — так ключи
/// записываются в конфиг установщика: сам ключ из exe не выковырять.
pub fn license_key_hash(input: &str) -> String {
    blake3::hash(key_normalize(input).as_bytes()).to_hex().to_string()
}

/// Проверка ключа по списку хэшей из конфига. Пустой список = любой ввод.
pub fn license_key_ok(keys: &[String], input: &str) -> bool {
    if keys.is_empty() {
        return true;
    }
    let norm = key_normalize(input);
    if norm.is_empty() {
        return false;
    }
    let h = blake3::hash(norm.as_bytes()).to_hex().to_string();
    keys.iter().any(|k| k.eq_ignore_ascii_case(&h))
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
        }
    }

    #[test]
    fn roundtrip_default() {
        let c = SfxConfig::default();
        assert_eq!(SfxConfig::parse(&c.serialize()), c);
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
            readme: String::new(),
            license: String::new(),
            password_hint: String::new(),
            license_keys: Vec::new(),
        };
        assert_eq!(SfxConfig::parse(&c.serialize()), c);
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
        let block = ";;!@AuraArcInstall@!UTF-8!\n; комментарий\nTitle=\"X\"\n;;!@AuraArcInstallEnd@!\n";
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
}

impl Trailer {
    pub fn to_bytes(&self) -> [u8; TRAILER_SIZE] {
        let mut b = [0u8; TRAILER_SIZE];
        b[0..8].copy_from_slice(&SFX_MAGIC);
        b[8..16].copy_from_slice(&self.dll_offset.to_le_bytes());
        b[16..24].copy_from_slice(&self.dll_len.to_le_bytes());
        b[24..32].copy_from_slice(&self.arc_offset.to_le_bytes());
        b[32..40].copy_from_slice(&self.arc_len.to_le_bytes());
        b[40..48].copy_from_slice(&self.cfg_offset.to_le_bytes());
        b[48..56].copy_from_slice(&self.cfg_len.to_le_bytes());
        b[56..60].copy_from_slice(&self.flags.to_le_bytes());
        b[60..64].copy_from_slice(&self.crc32.to_le_bytes());
        b
    }

    /// Разобрать последние 64 байта файла установщика.
    pub fn parse(tail: &[u8]) -> Option<Trailer> {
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
        })
    }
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
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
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
pub fn build_installer(
    stub: &[u8],
    archive: &[u8],
    cfg: &SfxConfig,
    embed_dll: Option<&[u8]>,
) -> Vec<u8> {
    let cfg_text = cfg.serialize().into_bytes();
    let dll = embed_dll.unwrap_or(&[]);

    let mut out = Vec::with_capacity(stub.len() + dll.len() + archive.len() + cfg_text.len() + TRAILER_SIZE);
    out.extend_from_slice(stub);

    let dll_offset = if dll.is_empty() { 0 } else { out.len() as u64 };
    out.extend_from_slice(dll);
    let arc_offset = out.len() as u64;
    out.extend_from_slice(archive);
    let cfg_offset = out.len() as u64;
    out.extend_from_slice(&cfg_text);

    let mut crc_data = Vec::with_capacity(dll.len() + archive.len() + cfg_text.len());
    crc_data.extend_from_slice(dll);
    crc_data.extend_from_slice(archive);
    crc_data.extend_from_slice(&cfg_text);

    let flags = if dll.is_empty() { 0 } else { FLAG_EMBED_DLL };
    let trailer = Trailer {
        dll_offset,
        dll_len: dll.len() as u64,
        arc_offset,
        arc_len: archive.len() as u64,
        cfg_offset,
        cfg_len: cfg_text.len() as u64,
        flags,
        crc32: crc32(&crc_data),
    };
    out.extend_from_slice(&trailer.to_bytes());
    out
}

/// Прочитать конфиг из файла установщика (для отображения в GUI).
pub fn read_installer_config(installer_bytes: &[u8]) -> Option<String> {
    let trailer = Trailer::parse(installer_bytes)?;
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

#[cfg(test)]
mod key_tests {
    use super::*;

    #[test]
    fn license_key_check() {
        // раунд 56: нормализация ввода (пробелы/дефисы/регистр) + BLAKE3
        let hash = license_key_hash("ABCD-1234-efgh");
        assert_eq!(hash, license_key_hash("abcd 1234 EFGH"));
        assert_eq!(hash, license_key_hash("abcd_1234_efgh"));
        assert!(license_key_ok(&[hash.clone()], "ABCD-1234-EFGH"));
        assert!(license_key_ok(&[hash.clone()], "abcd1234efgh"));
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
}
