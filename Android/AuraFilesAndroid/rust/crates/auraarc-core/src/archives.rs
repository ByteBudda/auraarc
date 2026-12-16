//! Высокоуровневые операции с архивами через aura-arc (чистый Rust,
//! без внешних DLL). Все функции синхронные и блокирующие — вызывайте
//! из фонового потока.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use aura_arc::extractor::{EntrySelection, SafeDir};
use aura_arc::format::{default_format_detector, FormatDetector};
use aura_arc::{ArchiveConfig, ExtractConfig};

use crate::LockRecover as _;
use crate::Result;

// ---------------------------------------------------------------------------
// Типы для UI
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    SevenZip,
    Zip,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZstd,
    /// Собственный формат AuraArc: чанковый Zstd + BLAKE3 + индекс в футере.
    Aura,
}

impl Format {
    /// Расширение файла архива (может быть составным: «tar.gz»).
    pub fn ext(self) -> &'static str {
        match self {
            Format::SevenZip => "7z",
            Format::Zip => "zip",
            Format::Tar => "tar",
            Format::TarGz => "tar.gz",
            Format::TarBz2 => "tar.bz2",
            Format::TarXz => "tar.xz",
            Format::TarZstd => "tar.zst",
            Format::Aura => "aura",
        }
    }

    /// Название метода сжатия для строки статуса.
    pub fn method_name(self) -> &'static str {
        match self {
            Format::SevenZip => "LZMA/LZMA2",
            Format::Zip => "Deflate",
            Format::Tar => "без сжатия (контейнер)",
            Format::TarGz => "Gzip",
            Format::TarBz2 => "Bzip2",
            Format::TarXz => "XZ",
            Format::TarZstd => "Zstd",
            Format::Aura => "HYBR (Split-LZ, BCJ2)",
        }
    }

    /// Формат по имени, сохранённому в настройках («7z», «zip», «tar.gz»…),
    /// или по имени формата aura-arc («Zip», «TarGz», «SevenZ»…).
    pub fn from_label(label: &str) -> Self {
        // aura-arc даёт имена с заглавной буквы («Zip», «TarGz»), а настройки
        // хранят расширения в нижнем регистре — сравниваем без учёта регистра
        match label.to_lowercase().as_str() {
            "zip" | "jar" | "war" | "ear" | "pk3" | "pk4" | "cbz" | "zipx" => Format::Zip,
            "tar" => Format::Tar,
            "targz" | "tar.gz" => Format::TarGz,
            "tarbz2" | "tar.bz2" => Format::TarBz2,
            "tarxz" | "tar.xz" => Format::TarXz,
            "tarzstd" | "tar.zst" | "tar.zstd" => Format::TarZstd,
            "aura" | "Aura" => Format::Aura,
            _ => Format::SevenZip,
        }
    }
}

/// Информация о подписи архива (для .aura).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignatureStatus {
    /// Архив не подписан (нет секции kind=5).
    None,
    /// Подпись есть и валидна; содержит DER сертификата подписанта.
    Valid(Vec<u8>),
    /// Подпись есть, но не сходится (подмена футера/подписи).
    Invalid(String),
    /// Подпись есть, но алгоритм не поддерживается программно (ГОСТ —
    /// требуется верификация через токен C_Verify).
    Unsupported(String),
    /// Ошибка чтения/проверки (файл не .aura, повреждён, нет секрета для зашифрованного).
    Error(String),
}

/// Метаданные архива (уровень архива, не записи).
#[derive(Debug, Clone)]
pub struct ArchiveMeta {
    /// Формат архива.
    pub format: Format,
    /// Требует пароль/ключ для чтения списка.
    pub needs_secret: bool,
    /// Зашифрован (флаг трейлера FLAG_ENCRYPTED).
    pub encrypted: bool,
    /// Индекс восстановлен по резервному трейлеру (backscan).
    pub recovered_trailer: bool,
    /// Версия футера (v5 plaintext / v6 encrypted).
    pub footer_version: u32,
    /// Статус подписи .aura (только для формата Aura).
    pub signature: SignatureStatus,
}

/// Запись архива для таблицы «Обзор».
#[derive(Debug, Clone)]
pub struct ArchiveEntry {
    pub index: u32,
    /// Полный путь внутри архива, разделители всегда `/`.
    pub path: String,
    /// Имя последнего компонента (без «/» на конце).
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub packed: u64,
    /// Windows FILETIME (100-нс от 1601-01-01) даты изменения.
    pub mtime_ft: Option<u64>,
}

pub use crate::aura::CompressMethod;

#[derive(Clone)]
pub struct CompressOptions {
    pub format: Format,
    /// 0 — без сжатия; 1–22 — сила (для .aura: уровень zstd, 20–22 = ultra;
    /// для 7z/zip — их уровень 1–9).
    pub level: u32,
    /// Пароль (7z — AES-256, zip — AES-256, .aura — XChaCha20); None — без шифрования.
    pub password: Option<String>,
    /// Раунд 58 (47): авторизация .aura (ML-KEM-ключ из настроек GUI).
    /// Some(AuraAuth::MlKem) перекрывает password; None/Password — прежнее
    /// поведение.
    pub auth: Option<AuraAuth>,
    /// Этап 6: дедупликация FastCDC (только .aura; остальные форматы игнорируют).
    pub dedup: bool,
    /// Метод сжатия (только .aura; остальные форматы игнорируют):
    /// Авто = best-of zstd+LZMA2 на чанк.
    pub method: CompressMethod,
    /// Этап 09: многотомник — разрез по размеру тома (только .aura).
    /// None — однотомный архив. Итог: `base-1.aura`, `base-2.aura`, …
    pub volume_size: Option<u64>,
}

/// Детектор формата: сначала расширение (движок aura-arc), затем сигнатура
/// файла. Сигнатурный запас нужен переименованным архивам — ZIP под `.pk3`
/// (ресурсы Quake 3), `.dat`, без расширения и т. п.: узнаваемого расширения
/// у них может не быть, но содержимое выдаёт формат однозначно.
struct HybridDetector {
    by_ext: Box<dyn FormatDetector>,
}

impl FormatDetector for HybridDetector {
    fn detect(&self, path: &Path) -> Option<&aura_arc::format::Format> {
        if let Some(f) = self.by_ext.detect(path) {
            return Some(f);
        }
        let name = magic_format_name(path)?;
        aura_arc::format::find_format_by_name(name)
    }
}

/// Формат по сигнатуре первых байтов файла (None — не узнали / не читается).
/// Читается только заголовок (512 Б — хватает и на `ustar` у tar, смещение 257).
/// Это запасной путь для неизвестных расширений: известный формат по
/// расширению сюда не попадает, расхождений «расширение врёт» он не лечит.
fn magic_format_name(path: &Path) -> Option<&'static str> {
    use std::io::Read as _;
    let f = std::fs::File::open(path).ok()?;
    let mut head = Vec::with_capacity(512);
    f.take(512).read_to_end(&mut head).ok()?;
    let starts = |sig: &[u8]| head.len() >= sig.len() && &head[..sig.len()] == sig;
    if starts(&[0x50, 0x4B, 0x03, 0x04]) // PK\x03\x04 — zip: локальный заголовок
        || starts(&[0x50, 0x4B, 0x05, 0x06]) // PK\x05\x06 — пустой zip (только EOCD)
        || starts(&[0x50, 0x4B, 0x07, 0x08])
    {
        // PK\x07\x08 — spanned zip
        return Some("Zip");
    }
    if starts(&[0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C]) {
        return Some("SevenZ");
    }
    if starts(b"Rar!\x1A\x07") {
        return Some("Rar");
    }
    if starts(b"MSCF") {
        return Some("Cab");
    }
    if starts(&[0x1F, 0x8B]) {
        // Голый gzip от tar.gz по сигнатуре не отличить; путь запасной
        // (неизвестное расширение), ошибка листинга на обычном .gz видна сразу.
        return Some("TarGz");
    }
    if starts(b"BZh") {
        return Some("TarBz2");
    }
    if starts(&[0xFD, 0x37, 0x7A, 0x58, 0x5A, 0x00]) {
        return Some("TarXz");
    }
    if starts(&[0x28, 0xB5, 0x2F, 0xFD]) {
        return Some("TarZstd");
    }
    if head.len() >= 262 && &head[257..262] == b"ustar" {
        return Some("Tar");
    }
    None
}

fn detector() -> Box<dyn FormatDetector> {
    Box::new(HybridDetector {
        by_ext: default_format_detector(),
    })
}

fn err_str(e: aura_arc::Error) -> String {
    e.to_string()
}

/// Нужен ли пароль (зашифрованные 7z/zip).
pub fn password_required(path: &Path) -> bool {
    if is_aura(path) {
        // этап 3: зашифрованный .aura требует пароль (флаг трейлера)
        return aura_encrypted(path);
    }
    // через гибридный детектор: зашифрованный переименованный zip
    // (`.pk3`, `.dat`…) по расширению движок не узнаёт
    aura_arc::password_required_with(path, detector().as_ref()).unwrap_or(false)
}

/// Зашифрован ли .aura-архив (этап 3). Аудит 2026-12-13 (В-1): по
/// криптомагике заголовка, а не по неаутентифицированному флагу трейлера
/// (снятие флага больше не уводит UI в «без пароля»).
pub fn aura_encrypted(path: &Path) -> bool {
    crate::aura::read_crypto_mode(path).is_some()
}

/// Архив, который движок умеет открывать: по расширению (список aura-arc —
/// 7z, zip/jar/pk3…, tar (+gz/bz2/xz/zstd), rar, cab, cpio, ar/a/lib, lha/lzh),
/// а при неизвестном расширении — по сигнатуре файла (переименованные zip
/// и прочие архивы под произвольными именами).
pub fn is_openable_archive(path: &Path) -> bool {
    path.is_file() && (is_aura(path) || detector().detect(path).is_some())
}

/// Метод сжатия по расширению файла архива (для строки статуса).
/// None — у формата нет единственного метода (rar/cab/cpio/ar/lha) или он неизвестен.
pub fn method_for_ext(ext: &str) -> Option<&'static str> {
    match ext {
        "aura" => Some(Format::Aura.method_name()),
        "7z" => Some(Format::SevenZip.method_name()),
        "zip" | "jar" | "war" | "ear" | "pk3" | "pk4" | "cbz" | "zipx" => {
            Some(Format::Zip.method_name())
        }
        "tar" => Some(Format::Tar.method_name()),
        // одиночные gz/bz2/xz/zst движок не открывает, поэтому «архив.gz»
        // может быть только tar-контейнером
        "gz" | "tgz" | "tar.gz" => Some(Format::TarGz.method_name()),
        "bz2" | "tbz2" | "tar.bz2" => Some(Format::TarBz2.method_name()),
        "xz" | "txz" | "tar.xz" => Some(Format::TarXz.method_name()),
        "zst" | "tzst" | "tar.zst" | "tar.zstd" => Some(Format::TarZstd.method_name()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Список записей
// ---------------------------------------------------------------------------

/// Логика фильтра «запись лежит в текущей папке / в корне архива».
///
/// Папки в архивах хранятся с хвостовым «/» («docs/»): без обрезки корневой
/// фильтр `!contains('/')` исключал бы все папки (обзор «пуст» при живых
/// счётчиках), а вход в папку сравнивал бы префикс с двойным слэшем.
pub fn entry_in_folder(path: &str, cur_folder: &str) -> bool {
    let name_part = path.trim_end_matches('/');
    if cur_folder.is_empty() {
        !name_part.contains('/')
    } else {
        // Эквивалент проверки префикса «{cur_folder}/» без аллокации на
        // каждую запись (вызывается из горячего пути «Обзор»): cur_folder
        // никогда не оканчивается на «/» (вызывающие обрезают).
        match name_part
            .strip_prefix(cur_folder)
            .and_then(|rest| rest.strip_prefix('/'))
        {
            Some(tail) => !tail.contains('/'),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::LockRecover as _;

    use super::{
        compress, detect_format, entry_in_folder, extract, extract_selected, is_openable_archive,
        list_entries, list_entries_with_password, password_required, safe_rel, smart_root_dir,
        synthesize_dirs, ArchiveEntry, CompressMethod, CompressOptions, Format,
    };
    use std::sync::{Mutex, MutexGuard, OnceLock};

    fn entry(path: &str, is_dir: bool) -> ArchiveEntry {
        ArchiveEntry {
            index: 0,
            path: path.into(),
            name: path.rsplit('/').next().unwrap_or(path).into(),
            is_dir,
            size: 1,
            packed: 0,
            mtime_ft: None,
        }
    }

    #[test]
    fn safe_rel_rejects_colon_and_reserved_names() {
        use std::path::Path;
        // Двоеточие: буква диска и NTFS ADS отклоняются, а не вырезаются
        // молча (иначе «a:b» и «ab» схлопывались в один путь).
        assert_eq!(safe_rel(Path::new("base"), "C:/evil.txt"), None);
        assert_eq!(safe_rel(Path::new("base"), "a:b.txt"), None);
        assert_eq!(safe_rel(Path::new("base"), "dir/file:stream"), None);
        // Зарезервированные устройства Windows, включая обрезанные
        // пробелом/точкой варианты.
        assert_eq!(safe_rel(Path::new("base"), "CON.txt"), None);
        assert_eq!(safe_rel(Path::new("base"), "CON .txt"), None);
        assert_eq!(safe_rel(Path::new("base"), "NUL.tar.gz"), None);
        assert_eq!(safe_rel(Path::new("base"), "COM1 .log"), None);
        assert_eq!(safe_rel(Path::new("base"), "LPT9"), None);
        // Обычные пути проходят без изменений.
        assert!(safe_rel(Path::new("base"), "dir/sub/file.txt").is_some());
        assert!(safe_rel(Path::new("base"), "COM10.txt").is_some());
        assert!(safe_rel(Path::new("base"), "console.txt").is_some());
        // Zip-slip по-прежнему нейтрализуется подъёмом, но не выше base.
        let p = safe_rel(Path::new("base"), "../escape.txt").unwrap();
        assert_eq!(p, Path::new("base/escape.txt"));
    }

    #[test]
    fn smart_root_single_folder() {
        let es = vec![entry("myapp/", true), entry("myapp/a.txt", false)];
        assert_eq!(smart_root_dir(&es).as_deref(), Some("myapp"));
    }

    #[test]
    fn smart_root_none_on_files_or_multi() {
        // файл в корне — обёртка нужна
        let es = vec![
            entry("myapp/", true),
            entry("myapp/a.txt", false),
            entry("b.txt", false),
        ];
        assert_eq!(smart_root_dir(&es), None);
        // несколько корневых записей
        let es = vec![entry("myapp/", true), entry("other/", true)];
        assert_eq!(smart_root_dir(&es), None);
        // пустая папка в корне
        let es = vec![entry("empty/", true)];
        assert_eq!(smart_root_dir(&es), None);
    }

    #[test]
    fn rar_dirs_without_slash_not_duplicated() {
        // RAR хранит каталоги без завершающего слеша: экстрактор отдаёт имя
        // «folder», и to_entry видит 0-байтный файл. synthesize_dirs рядом
        // синтезировала настоящую папку — в листинге дубль «folder» файлом.
        let mut folder = entry("folder", false);
        folder.size = 0;
        let mut sub = entry("folder/sub", false);
        sub.size = 0;
        let mut empty = entry("empty.txt", false);
        empty.size = 0;
        let mut es = vec![
            folder,
            sub,
            entry("folder/sub/file.txt", false),
            entry("folder/a.txt", false),
            empty,
        ];
        synthesize_dirs(&mut es);
        // Настоящий пустой файл в корне не должен стать каталогом.
        let file = es.iter().find(|e| e.path == "empty.txt").unwrap();
        assert!(!file.is_dir);
        // Каталоги — ровно по одному на путь, и все как папки.
        for dir in ["folder", "folder/sub"] {
            let found: Vec<_> = es
                .iter()
                .filter(|e| e.path.trim_end_matches('/') == dir)
                .collect();
            assert_eq!(found.len(), 1, "дубль/пропажа каталога {dir}: {es:?}");
            assert!(found[0].is_dir, "{dir} не помечен каталогом: {es:?}");
        }
        assert_eq!(es.iter().filter(|e| e.is_dir).count(), 2);
    }

    /// prepare_targets меняет cwd процесса — глобальное состояние;
    /// cwd-зависимые тесты не должны идти параллельно друг другу.
    fn cwd_lock() -> MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(())).lock_recover()
    }

    #[test]
    fn root_shows_files_and_folders() {
        assert!(entry_in_folder("readme.txt", ""));
        assert!(entry_in_folder("docs/", "")); // папка видна в корне
        assert!(!entry_in_folder("docs/file.txt", ""));
        assert!(!entry_in_folder("docs/sub/", ""));
    }

    #[test]
    fn inside_folder_shows_direct_children_only() {
        assert!(entry_in_folder("docs/file.txt", "docs"));
        assert!(entry_in_folder("docs/sub/", "docs")); // вложенная папка видна
        assert!(!entry_in_folder("docs/sub/x.txt", "docs"));
        assert!(!entry_in_folder("other/x.txt", "docs"));
        // сама папка внутри себя не показывается
        assert!(!entry_in_folder("docs/", "docs"));
    }

    #[test]
    fn cyrillic_and_deep_paths() {
        assert!(entry_in_folder("Документы/Отчёт 2026.pdf", "Документы"));
        assert!(!entry_in_folder("Документы/Проект/файл.txt", "Документы"));
        assert!(entry_in_folder("a/b/c/d.txt", "a/b/c"));
    }

    #[test]
    fn openable_formats_follow_engine() {
        let d = tempfile::tempdir().unwrap();
        let mk = |name: &str| {
            let p = d.path().join(name);
            std::fs::write(&p, b"").unwrap();
            p
        };
        // всё, что умеет aura-arc — открывается
        for name in [
            "a.7z",
            "a.zip",
            "a.jar",
            "a.pk3",
            "a.pk4",
            "a.cbz",
            "a.zipx",
            "a.tar",
            "a.tgz",
            "a.tar.gz",
            "a.tar.bz2",
            "a.tbz2",
            "a.tar.xz",
            "a.txz",
            "a.tar.zst",
            "a.tzst",
            "a.rar",
            "a.cab",
            "a.cpio",
            "a.ar",
            "a.a",
            "a.lib",
            "a.lha",
            "a.lzh",
        ] {
            assert!(is_openable_archive(&mk(name)), "должен открываться: {name}");
        }
        // одиночный gz/bz2/xz/zst (не tar-контейнер) движок не читает,
        // как и произвольные файлы
        for name in ["a.gz", "a.bz2", "a.xz", "a.zst", "a.txt", "a.iso", "a.exe"] {
            assert!(
                !is_openable_archive(&mk(name)),
                "не должен открываться: {name}"
            );
        }
    }

    /// Переименованный ZIP: содержимое выдаёт формат при незнакомом
    /// расширении (`.dat`, без расширения) и известном игровом (`.pk3`).
    #[test]
    fn renamed_zip_detected_by_magic() {
        let _cwd = cwd_lock();
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("pak0");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("map.bsp"), b"fake bsp content").unwrap();
        let real = d.path().join("pak0.pk3src.zip");
        compress(
            std::slice::from_ref(&src),
            &real,
            &CompressOptions {
                format: Format::Zip,
                ..test_opts()
            },
        )
        .unwrap();
        let bytes = std::fs::read(&real).unwrap();
        for name in ["pak0.pk3", "payload.dat", "archive"] {
            let renamed = d.path().join(name);
            std::fs::write(&renamed, &bytes).unwrap();
            assert!(
                is_openable_archive(&renamed),
                "переименованный zip должен открываться: {name}"
            );
            assert_eq!(
                detect_format(&renamed),
                Some(Format::Zip),
                "{name}: формат по сигнатуре"
            );
            let entries = list_entries(&renamed).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(
                entries.iter().any(|e| e.path.ends_with("map.bsp")),
                "{name}: запись не найдена"
            );
            let dst = d.path().join(format!("out-{name}"));
            std::fs::create_dir_all(&dst).unwrap();
            extract(&renamed, &dst).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(
                std::fs::read(dst.join("pak0").join("map.bsp")).unwrap(),
                b"fake bsp content",
                "{name}: содержимое"
            );
        }
        // обычный текстовый файл под любым именем архивом не становится
        let txt = d.path().join("notes.dat");
        std::fs::write(&txt, b"just some text, not an archive").unwrap();
        assert!(!is_openable_archive(&txt));
        assert_eq!(detect_format(&txt), None);
    }

    /// Зашифрованный zip под чужим именем: пароль запрашивается по сигнатуре.
    #[test]
    fn renamed_encrypted_zip_password_by_magic() {
        let _cwd = cwd_lock();
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("data");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("secret.txt"), b"s3cret").unwrap();
        let real = d.path().join("data.zip");
        compress(
            std::slice::from_ref(&src),
            &real,
            &CompressOptions {
                format: Format::Zip,
                password: Some("pw123".to_string()),
                ..test_opts()
            },
        )
        .unwrap();
        let renamed = d.path().join("data.pk3");
        std::fs::copy(&real, &renamed).unwrap();
        assert!(password_required(&renamed), "pk3: нужен пароль");
        let entries = list_entries_with_password(&renamed, Some("pw123")).unwrap();
        assert!(entries.iter().any(|e| e.path.ends_with("secret.txt")));
    }

    #[test]
    fn format_ext_mapping() {
        assert_eq!(Format::SevenZip.ext(), "7z");
        assert_eq!(Format::Zip.ext(), "zip");
        assert_eq!(Format::Tar.ext(), "tar");
        assert_eq!(Format::TarGz.ext(), "tar.gz");
        assert_eq!(Format::TarBz2.ext(), "tar.bz2");
        assert_eq!(Format::TarXz.ext(), "tar.xz");
        assert_eq!(Format::TarZstd.ext(), "tar.zst");
        for (label, fmt) in [
            ("7z", Format::SevenZip),
            ("zip", Format::Zip),
            ("tar", Format::Tar),
            ("tar.gz", Format::TarGz),
            ("tar.bz2", Format::TarBz2),
            ("tar.xz", Format::TarXz),
            ("tar.zst", Format::TarZstd),
            ("aura", Format::Aura),
        ] {
            assert_eq!(Format::from_label(label), fmt);
        }
        assert_eq!(Format::Aura.ext(), "aura");
    }

    /// Выборочное извлечение: из архива из 3 файлов достаём один.
    #[test]
    fn extract_selected_single_file() {
        let _cwd = cwd_lock();
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("микс");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("а.txt"), b"A").unwrap();
        std::fs::write(src.join("б.txt"), b"B").unwrap();
        let out = d.path().join("выбор.7z");
        let entries = list_entries(&out).unwrap_or_default(); // пусто до создания
        assert!(entries.is_empty());
        compress(std::slice::from_ref(&src), &out, &test_opts()).unwrap();
        let all = list_entries(&out).unwrap();
        let files: Vec<u32> = all.iter().filter(|e| !e.is_dir).map(|e| e.index).collect();
        assert_eq!(files.len(), 2);
        let dest = d.path().join("выход");
        std::fs::create_dir_all(&dest).unwrap();
        // извлекаем только запись «микс/б.txt»
        let idx_b = all
            .iter()
            .find(|e| !e.is_dir && e.path.ends_with("б.txt"))
            .map(|e| e.index)
            .unwrap();
        extract_selected(&out, &dest, &[idx_b]).unwrap();
        let got: Vec<_> = walk_files(&dest);
        assert_eq!(got.len(), 1, "должен извлечься только б.txt: {got:?}");
        assert!(got[0].ends_with("б.txt"));
        let _ = files;
    }

    /// Выборочное извлечение не-.aura: zip — из 3 файлов только выбранный,
    /// tar — выбранный каталог целиком. Проверяется и то, что невыбранные
    /// записи не попадают на диск.
    #[test]
    fn extract_selected_non_aura_zip_and_tar() {
        let _cwd = cwd_lock();
        for (ext, fmt) in [("zip", Format::Zip), ("tar", Format::Tar)] {
            let d = tempfile::tempdir().unwrap();
            let src = d.path().join("Данные");
            std::fs::create_dir_all(src.join("под")).unwrap();
            std::fs::write(src.join("а.txt"), b"A").unwrap();
            std::fs::write(src.join("б.txt"), b"B").unwrap();
            std::fs::write(src.join("под").join("в.txt"), b"C").unwrap();
            let out = d.path().join(format!("архив.{ext}"));
            compress(
                std::slice::from_ref(&src),
                &out,
                &CompressOptions {
                    format: fmt,
                    level: 5,
                    password: None,
                    auth: None,
                    dedup: false,
                    method: CompressMethod::Auto,
                    volume_size: None,
                },
            )
            .unwrap_or_else(|e| panic!("{ext}: {e}"));
            let all = list_entries(&out).unwrap();

            // один файл из нескольких
            let file = all
                .iter()
                .find(|e| !e.is_dir && e.path.ends_with("б.txt"))
                .map(|e| e.index)
                .unwrap();
            let dest = d.path().join(format!("файл-{ext}"));
            std::fs::create_dir_all(&dest).unwrap();
            extract_selected(&out, &dest, &[file]).unwrap_or_else(|e| panic!("{ext}: {e}"));
            let got = walk_files(&dest);
            assert_eq!(got.len(), 1, "{ext}: только б.txt: {got:?}");
            assert!(got[0].ends_with("б.txt"));

            // каталог вместе с выбранным содержимым — как это делает UI
            // (индексы каталога и вложенных записей)
            let dir = all
                .iter()
                .find(|e| e.is_dir && e.path.ends_with("Данные/"))
                .map(|e| e.index)
                .expect("запись каталога в списке");
            let mut subtree: Vec<u32> = all
                .iter()
                .filter(|e| e.path.starts_with("Данные/"))
                .map(|e| e.index)
                .collect();
            subtree.sort_unstable();
            let dest = d.path().join(format!("каталог-{ext}"));
            std::fs::create_dir_all(&dest).unwrap();
            extract_selected(&out, &dest, &subtree).unwrap_or_else(|e| panic!("{ext}: {e}"));
            let got = walk_files(&dest);
            assert_eq!(got.len(), 3, "{ext}: весь каталог: {got:?}");
            assert_eq!(
                std::fs::read(dest.join("Данные").join("под").join("в.txt")).unwrap(),
                b"C"
            );

            // выбран ТОЛЬКО каталог: как и у .aura, создаётся сам каталог,
            // файлы не копируются (выбор содержимого — отдельные индексы)
            let dest = d.path().join(format!("только-каталог-{ext}"));
            std::fs::create_dir_all(&dest).unwrap();
            extract_selected(&out, &dest, &[dir]).unwrap_or_else(|e| panic!("{ext}: {e}"));
            assert!(walk_files(&dest).is_empty(), "{ext}: без выбранных файлов");
            assert!(dest.join("Данные").is_dir(), "{ext}: каталог создан");

            // несуществующий индекс — без паники
            let dest = d.path().join(format!("пусто-{ext}"));
            std::fs::create_dir_all(&dest).unwrap();
            extract_selected(&out, &dest, &[u32::MAX]).unwrap_or_else(|e| panic!("{ext}: {e}"));
            assert!(walk_files(&dest).is_empty(), "{ext}: ничего не выбрано");
        }
    }

    /// Формат без выборочного извлечения откатывается на полную распаковку
    /// во временный каталог — результат тот же, что и раньше.
    #[test]
    fn extract_selected_non_aura_falls_back_for_unsupported_formats() {
        let _cwd = cwd_lock();
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("пакет");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("один.txt"), b"1").unwrap();
        std::fs::write(src.join("два.txt"), b"2").unwrap();
        let out = d.path().join("откат.7z");
        compress(std::slice::from_ref(&src), &out, &test_opts()).unwrap();
        let all = list_entries(&out).unwrap();
        let idx = all
            .iter()
            .find(|e| !e.is_dir && e.path.ends_with("два.txt"))
            .map(|e| e.index)
            .unwrap();
        let dest = d.path().join("выход");
        std::fs::create_dir_all(&dest).unwrap();
        extract_selected(&out, &dest, &[idx]).unwrap();
        let got = walk_files(&dest);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].ends_with("два.txt"));
    }
    fn walk_files(dir: &std::path::Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            if let Ok(rd) = std::fs::read_dir(&d) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.is_dir() {
                        stack.push(p);
                    } else {
                        out.push(p.to_string_lossy().to_string());
                    }
                }
            }
        }
        out
    }

    fn test_opts() -> CompressOptions {
        CompressOptions {
            format: Format::SevenZip,
            level: 5,
            password: None,
            auth: None,
            dedup: false,
            method: CompressMethod::Auto,
            volume_size: None,
        }
    }

    #[cfg(unix)]
    fn make_test_dir_link(link: &std::path::Path, target: &std::path::Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    fn make_test_dir_link(link: &std::path::Path, target: &std::path::Path) -> bool {
        let output = std::process::Command::new("cmd.exe")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .output()
            .unwrap_or_else(|error| panic!("unable to run mklink /J for test: {error}"));
        assert!(
            output.status.success(),
            "unable to create test junction: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        true
    }

    #[cfg(unix)]
    fn make_test_file_link(link: &std::path::Path, target: &std::path::Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }

    #[cfg(windows)]
    fn make_test_file_link(link: &std::path::Path, target: &std::path::Path) -> bool {
        match std::os::windows::fs::symlink_file(target, link) {
            Ok(()) => true,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => false,
            Err(error) => panic!("unable to create test symlink: {error}"),
        }
    }

    #[test]
    fn external_zip_full_selected_dedup_and_flat_reject_preexisting_links() {
        let _cwd = cwd_lock();
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("source");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("payload.txt"), b"archive payload").unwrap();
        let archive = temp.path().join("linked.zip");
        let opts = CompressOptions {
            format: Format::Zip,
            ..test_opts()
        };
        compress(&[src], &archive, &opts).unwrap();
        let entries = list_entries(&archive).unwrap();
        let file_index = entries
            .iter()
            .find(|entry| !entry.is_dir && entry.path.ends_with("payload.txt"))
            .unwrap()
            .index;

        let outside = temp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let sentinel = outside.join("sentinel.txt");
        std::fs::write(&sentinel, b"do not change").unwrap();

        let full = temp.path().join("out-full");
        std::fs::create_dir(&full).unwrap();
        if !make_test_dir_link(&full.join("source"), &outside) {
            eprintln!("skipping external link integration: symlink privilege unavailable");
            return;
        }
        assert!(extract(&archive, &full).is_err());
        assert!(!outside.join("payload.txt").exists());
        assert_eq!(std::fs::read(&sentinel).unwrap(), b"do not change");

        let selected = temp.path().join("out-selected");
        std::fs::create_dir(&selected).unwrap();
        assert!(make_test_dir_link(&selected.join("source"), &outside));
        assert!(extract_selected(&archive, &selected, &[file_index]).is_err());
        assert!(!outside.join("payload.txt").exists());

        let dedup = temp.path().join("out-dedup");
        std::fs::create_dir(&dedup).unwrap();
        assert!(make_test_dir_link(&dedup.join("source"), &outside));
        assert!(super::extract_selected_dedup(&archive, &dedup, &[file_index]).is_err());
        assert!(!outside.join("payload.txt").exists());

        let flat = temp.path().join("out-flat");
        std::fs::create_dir(&flat).unwrap();
        if make_test_file_link(&flat.join("payload.txt"), &sentinel) {
            assert!(
                super::extract_selected_flat_ex(&archive, &flat, &[file_index], None, true,)
                    .is_err()
            );
            assert_eq!(std::fs::read(&sentinel).unwrap(), b"do not change");
        } else {
            eprintln!("skipping final-file symlink case: symlink privilege unavailable");
        }
    }

    /// Полный цикл: создать → прочитать список → извлечь → сверить содержимое.
    #[test]
    fn compress_list_extract_roundtrip() {
        let _cwd = cwd_lock();
        for ext in ["tar.gz", "7z", "zip", "tar.xz", "tar.bz2", "tar.zst", "tar"] {
            let d = tempfile::tempdir().unwrap();
            let src = d.path().join("Данные");
            std::fs::create_dir(&src).unwrap();
            std::fs::write(src.join("привет.txt"), "Содержимое ✓".as_bytes()).unwrap();
            let out = d.path().join(format!("архив.{ext}"));
            // формат должен соответствовать расширению (раньше был хардкод TarGz)
            let fmt = match ext {
                "tar.gz" => Format::TarGz,
                "7z" => Format::SevenZip,
                "zip" => Format::Zip,
                "tar.xz" => Format::TarXz,
                "tar.bz2" => Format::TarBz2,
                "tar.zst" => Format::TarZstd,
                _ => Format::Tar,
            };
            compress(
                std::slice::from_ref(&src),
                &out,
                &CompressOptions {
                    format: fmt,
                    level: 5,
                    password: None,
                    auth: None,
                    dedup: false,
                    method: CompressMethod::Auto,
                    volume_size: None,
                },
            )
            .unwrap_or_else(|e| panic!("{ext}: {e}"));
            assert!(out.exists(), "{ext}: архив не создан");

            let entries = list_entries(&out).unwrap_or_else(|e| panic!("{ext}: {e}"));
            let names: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
            assert!(
                names.iter().any(|n| n.contains("привет.txt")),
                "{ext}: запись не найдена: {names:?}"
            );

            let dst = d.path().join("out");
            std::fs::create_dir(&dst).unwrap();
            extract(&out, &dst).unwrap_or_else(|e| panic!("{ext}: {e}"));
            let restored = dst.join("Данные").join("привет.txt");
            let content =
                std::fs::read_to_string(&restored).unwrap_or_else(|e| panic!("{ext}: {e}"));
            assert_eq!(content, "Содержимое ✓", "{ext}: содержимое повреждено");
        }
    }
}

pub fn list_entries(path: &Path) -> Result<Vec<ArchiveEntry>> {
    list_entries_with_password(path, None)
}

/// «Без тар-бомб»: анализ списка записей для умного извлечения.
/// Если в корне архива ровно одна запись и это папка — вернуть её имя
/// (содержимое такой папки следует распаковывать напрямую в каталог
/// назначения, без матрёшки «Папка/Папка/файл»). Если записей несколько
/// или в корне есть файлы — None: нужна обёртка с именем архива.
pub fn smart_root_dir(entries: &[ArchiveEntry]) -> Option<String> {
    // каталоги в корне хранятся как «имя/» — срезаем слэш для анализа
    let mut roots = entries
        .iter()
        .filter(|e| e.path.trim_end_matches('/').find('/').is_none());
    let first = roots.next()?;
    if roots.next().is_some() || !first.is_dir {
        return None;
    }
    let root = first.path.trim_end_matches('/').to_string();
    // и папка не должна быть пустой (иначе распаковывать нечего)
    let prefix = format!("{root}/");
    let non_empty = entries
        .iter()
        .any(|e| e.path.starts_with(&prefix) && e.path != first.path);
    if non_empty {
        Some(root)
    } else {
        None
    }
}

/// Определить формат архива по расширению/содержимому.
pub fn detect_format(path: &Path) -> Option<Format> {
    let det = detector();
    let f = det.detect(path)?;
    Some(Format::from_label(&f.name))
}

/// Общий объём архива для прогресса: (байты без сжатия, число файлов).
/// None — список прочитать не удалось (прогресс будет без процентов).
pub fn list_totals(path: &Path, password: Option<&str>) -> Option<(u64, u64)> {
    let entries = list_entries_with_password(path, password).ok()?;
    let bytes = entries.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
    let files = entries.iter().filter(|e| !e.is_dir).count() as u64;
    Some((bytes, files))
}

/// Список записей с паролем (для зашифрованных архивов).
/// Это наш формат .aura (по трейлеру в конце файла).
pub fn is_aura(path: &Path) -> bool {
    // после обрыва append трейлера в хвосте может не быть — тогда архив
    // опознаётся обратным сканом (open_index), а не только по последним 96 Б
    crate::aura::read_trailer_file(path).is_some()
        // Раунд 58 (69): обрыв append мог затереть трейлер, но заголовок
        // шифрования (AURACR0x, 64 Б в начале) остался. Без этой ветки
        // зашифрованный .aura опознавался как «не aura» — правка шла мимо
        // append, и резервный трейлер/ключ не использовались.
        || crate::aura::read_crypto_mode(path).is_some()
        || crate::aura::open_index(path).is_ok()
}

pub fn list_entries_with_password(
    path: &Path,
    password: Option<&str>,
) -> Result<Vec<ArchiveEntry>> {
    list_entries_with_secret(
        path,
        password
            .map(|p| crate::aura::AuraSecret::Password(p.to_string()))
            .as_ref(),
    )
}

/// Аудит 2026-12-13 (В-3): вариант листинга с флагом восстановления по
/// резервному трейлеру (backscan) — UI предупреждает пользователя.
pub fn list_entries_flagged(
    path: &Path,
    password: Option<&str>,
) -> Result<(Vec<ArchiveEntry>, bool)> {
    let secret = password.map(|p| crate::aura::AuraSecret::Password(p.to_string()));
    list_entries_with_secret_flagged(path, secret.as_ref())
}

fn list_entries_with_secret_flagged(
    path: &Path,
    secret: Option<&crate::aura::AuraSecret>,
) -> Result<(Vec<ArchiveEntry>, bool)> {
    if is_aura(path) {
        let (index, _, _) = crate::aura::open_index_secret(path, secret)?;
        let recovered = index.recovered_trailer;
        // раунд 52 (кли): колонка «Сжатие» в Обзоре была всегда 0% — packed
        // не заполнялся. Solid-чанки общие между файлами: атрибуция сжатого
        // объёма пропорционально доле исходных байтов файла в чанке.
        let chunk_comp: Vec<u64> = index.chunks.iter().map(|c| c.comp_len).collect();
        let chunk_orig: Vec<u64> = index
            .chunks
            .iter()
            .map(|c| (c.orig_len as u64).max(1))
            .collect();
        let mut entries: Vec<ArchiveEntry> = index
            .files
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let packed = if f.is_dir {
                    0
                } else {
                    f.refs
                        .iter()
                        .map(|r| {
                            let c = r.chunk as usize;
                            chunk_comp
                                .get(c)
                                .map(|&comp| comp * u64::from(r.len) / chunk_orig[c])
                                .unwrap_or(0)
                        })
                        .sum()
                };
                ArchiveEntry {
                    index: i as u32,
                    path: f.name.clone(),
                    name: f
                        .name
                        .trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .unwrap_or(&f.name)
                        .to_string(),
                    is_dir: f.is_dir,
                    size: f.size,
                    packed,
                    mtime_ft: f.mtime_ft,
                }
            })
            .collect();
        synthesize_dirs(&mut entries);
        return Ok((entries, recovered));
    }
    let pw = secret.and_then(|s| match s {
        crate::aura::AuraSecret::Password(p) => Some(p.as_str()),
        _ => None,
    });
    let res = aura_arc::entries_with_password(path, detector().as_ref(), pw).map_err(err_str)?;
    let mut entries: Vec<ArchiveEntry> = res
        .entries
        .iter()
        .enumerate()
        .map(|(i, e)| to_entry(i as u32, e))
        .collect();
    synthesize_dirs(&mut entries);
    Ok((entries, false))
}

/// Раунд 58 (64): список записей с явным секретом. Зашифрованный .aura
/// запечатан (MAC футера) — без секрета список не читается.
pub fn list_entries_with_secret(
    path: &Path,
    secret: Option<&crate::aura::AuraSecret>,
) -> Result<Vec<ArchiveEntry>> {
    Ok(list_entries_with_secret_flagged(path, secret)?.0)
}

/// Раунд 67: получить метаданные архива (формат, шифрование, подпись).
/// Для .aura — читает индекс и проверяет подпись футера через
/// `verify_aura_signature`. Для других форматов — только базовая инфа.
pub fn get_archive_meta(
    path: &Path,
    secret: Option<&crate::aura::AuraSecret>,
) -> Result<ArchiveMeta> {
    let format = detect_format(path).unwrap_or(Format::SevenZip);
    let needs_secret = matches!(format, Format::Aura)
        && (password_required(path) || aura_is_kem(path));
    let mut meta = ArchiveMeta {
        format,
        needs_secret,
        encrypted: false,
        recovered_trailer: false,
        footer_version: 0,
        signature: SignatureStatus::None,
    };

    if format == Format::Aura {
        // Для .aura читаем полный индекс (нужен секрет для зашифрованных).
        match crate::aura::open_index_secret(path, secret) {
            Ok((index, _, _)) => {
                meta.encrypted = (index.flags & crate::aura::FLAG_ENCRYPTED) != 0;
                meta.recovered_trailer = index.recovered_trailer;
                meta.footer_version = index.footer_version;
                // Подпись через существующий verify_aura_signature.
                match crate::aura::verify_aura_signature(path, secret) {
                    Ok(None) => {
                        meta.signature = SignatureStatus::None;
                    }
                    Ok(Some(cert_der)) => {
                        meta.signature = SignatureStatus::Valid(cert_der);
                    }
                    Err(e) => {
                        let es = e.to_string();
                        if es.contains("ГОСТ") || es.contains("GOST") {
                            meta.signature = SignatureStatus::Unsupported(es);
                        } else {
                            meta.signature = SignatureStatus::Invalid(es);
                        }
                    }
                }
            }
            Err(e) => {
                meta.signature = SignatureStatus::Error(format!("open_index: {e}"));
            }
        }
    }
    Ok(meta)
}

/// Некоторые форматы (7z) не хранят записи каталогов — синтезируем их
/// из путей файлов, иначе вложенные папки невидимы и в них нельзя зайти.
fn synthesize_dirs(entries: &mut Vec<ArchiveEntry>) {
    // Существующие каталоги — по пути без завершающего слеша: экстракторы
    // расходятся в его наличии (7z дорисовывает, rar — нет).
    let existing: HashSet<String> = entries
        .iter()
        .filter(|e| e.is_dir)
        .map(|e| e.path.trim_end_matches('/').to_string())
        .collect();
    // «Файлы-каталоги»: нулевые записи без слеша, чьё имя — префикс других
    // путей (каталоги rar). Превращаем их в каталоги вместо дублей рядом.
    let mut fake_dirs: HashMap<String, usize> = HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        if !e.is_dir && e.size == 0 {
            fake_dirs.insert(e.path.trim_end_matches('/').to_string(), i);
        }
    }
    // ARCH-01: HashSet вместо Vec — O(1) вместо O(N²) на глубоких деревьях
    let mut dirs: HashSet<String> = HashSet::new();
    let mut dirs_sorted: Vec<String> = Vec::new();
    for e in entries.iter().filter(|e| !e.is_dir) {
        let parts: Vec<&str> = e.path.split('/').collect();
        // только промежуточные сегменты (не сам файл)
        let mut acc = String::new();
        for part in parts.iter().take(parts.len().saturating_sub(1)) {
            if part.is_empty() {
                break;
            }
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(part);
            let dir_path = format!("{acc}/");
            if !existing.contains(acc.as_str()) && dirs.insert(dir_path.clone()) {
                dirs_sorted.push(dir_path);
            }
        }
    }
    dirs_sorted.sort();
    let mut next_index = entries.len() as u32;
    for p in dirs_sorted {
        if let Some(&idx) = fake_dirs.get(p.trim_end_matches('/')) {
            entries[idx].is_dir = true;
            entries[idx].path = p;
            continue;
        }
        let name = p
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_string();
        entries.push(ArchiveEntry {
            index: next_index,
            is_dir: true,
            name,
            path: p,
            size: 0,
            packed: 0,
            mtime_ft: None,
        });
        next_index += 1;
    }
}

fn to_entry(index: u32, e: &aura_arc::extractor::Entry) -> ArchiveEntry {
    // нормализация: обратные слеши → прямые; без «./» и двойных «//» —
    // иначе такие записи выпадают из фильтра папок (считаются не в корне)
    let mut path = e.name.replace('\\', "/");
    while let Some(rest) = path.strip_prefix("./") {
        path = rest.to_string();
    }
    while path.contains("//") {
        path = path.replace("//", "/");
    }
    let path = path.trim_start_matches('/').to_string();
    let is_dir = path.ends_with('/');
    let name = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_string();
    ArchiveEntry {
        index,
        is_dir,
        name,
        path,
        size: e.original_size.unwrap_or(0),
        packed: e.compressed_size.unwrap_or(0),
        mtime_ft: e.date.map(naive_to_filetime),
    }
}

// ---------------------------------------------------------------------------
// Извлечение
// ---------------------------------------------------------------------------

/// Извлечь весь архив в каталог. `password` — для зашифрованных архивов.
pub fn extract(path: &Path, dir: &Path) -> Result<()> {
    extract_with_password(path, dir, None)
}

/// Раунд 58 (39): способ доступа к зашифрованному .aura — пароль или
/// ML-KEM-ключ (GUI держит ключ из файла настроек).
#[derive(Clone)]
pub enum AuraAuth {
    Password(String),
    MlKem(crate::kem::MlKemSecretKey),
    /// Раунд 58 (57), аудит K-8: шифрование под ЧУЖОЙ публичный ключ
    /// (создатель архив открыть не сможет — только получатель).
    MlKemPk(crate::kem::MlKemPublicKey),
}

/// Разбор авторизации: (пароль для не-aura/легаси, секрет для .aura).
fn auth_parts(auth: Option<&AuraAuth>) -> (Option<String>, Option<crate::aura::AuraSecret>) {
    match auth {
        None => (None, None),
        Some(AuraAuth::Password(p)) => (
            Some(p.clone()),
            Some(crate::aura::AuraSecret::Password(p.clone())),
        ),
        Some(AuraAuth::MlKem(sk)) => (None, Some(crate::aura::AuraSecret::MlKem(sk.clone()))),
        Some(AuraAuth::MlKemPk(pk)) => (None, Some(crate::aura::AuraSecret::MlKemPk(pk.clone()))),
    }
}

/// Зашифрован ли .aura через ML-KEM-конверт (GUI: ключ из настроек, не пароль).
pub fn aura_is_kem(path: &Path) -> bool {
    // Раунд 58 (64): футер запечатан — режим защиты читаем из
    // 64-байтного заголовка шифрования, без открытия индекса
    crate::aura::read_crypto_mode(path)
        .map(|m| matches!(m, crate::aura::CryptoMode::MlKem768))
        .unwrap_or(false)
}

/// Извлечь с паролем.
pub fn extract_with_password(path: &Path, dir: &Path, password: Option<&str>) -> Result<()> {
    extract_with_auth(
        path,
        dir,
        password.map(|p| AuraAuth::Password(p.to_string())).as_ref(),
    )
}

/// Извлечь с ML-KEM-ключом (только .aura).
pub fn extract_with_secret(path: &Path, dir: &Path, sk: &crate::kem::MlKemSecretKey) -> Result<()> {
    extract_with_auth(path, dir, Some(&AuraAuth::MlKem(sk.clone())))
}

fn extract_with_auth(path: &Path, dir: &Path, auth: Option<&AuraAuth>) -> Result<()> {
    if is_aura(path) {
        let (_, secret) = auth_parts(auth);
        let (index, _, _) = crate::aura::open_index_secret(path, secret.as_ref())?;
        return crate::aura::extract_aura_secret(path, dir, &index, secret.as_ref());
    }
    let password = auth_parts(auth).0;
    // гибридный детектор: дефолт aura-arc смотрит только расширение и
    // переименованный архив (.pk3/.dat) не откроет
    let builder = ExtractConfig::builder()
        .dest(dir)
        .overwrite(true)
        .format_detector(detector());
    let cfg = if let Some(p) = password {
        builder.password(Some(p)).build()
    } else {
        builder.build()
    };
    aura_arc::extract(path, &cfg).map_err(err_str)
}

/// Извлечь только выбранные записи (индексы — позиции в списке list_entries).
/// aura-arc не умеет частичное извлечение, поэтому архив целиком распаковывается
/// во временный каталог, а выбранные записи переносятся в указанный.
pub fn extract_selected(path: &Path, dir: &Path, indices: &[u32]) -> Result<()> {
    extract_selected_with_password(path, dir, indices, None)
}

/// Извлечь выбранные записи с паролем.
/// Аудит 2026-12-13 (Н-3): проба пароля для форматов, где листинг его НЕ
/// проверяет (zip — центральный каталог открыт; 7z без шифрованного
/// заголовка). Расшифровывает первую файловую запись во временный
/// каталог: неверный пароль падает на decrypt/HMAC, верный — Ok.
/// Для .aura проба не нужна (листинг защищён footer-MAC).
pub fn verify_password_probe(path: &Path, password: &str) -> Result<()> {
    if is_aura(path) {
        list_entries_with_password(path, Some(password))?;
        return Ok(());
    }
    let entries = list_entries_with_password(path, Some(password))?;
    let Some(first) = entries.iter().find(|e| !e.is_dir) else {
        // пустой архив/только каталоги: проверять нечего
        return Ok(());
    };
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    extract_selected_with_auth(
        path,
        temp.path(),
        &[first.index],
        Some(&AuraAuth::Password(password.to_string())),
    )
}

pub fn extract_selected_with_password(
    path: &Path,
    dir: &Path,
    indices: &[u32],
    password: Option<&str>,
) -> Result<()> {
    extract_selected_with_auth(
        path,
        dir,
        indices,
        password.map(|p| AuraAuth::Password(p.to_string())).as_ref(),
    )
}

/// Извлечь выбранные записи с ML-KEM-ключом (только .aura).
pub fn extract_selected_with_secret(
    path: &Path,
    dir: &Path,
    indices: &[u32],
    sk: &crate::kem::MlKemSecretKey,
) -> Result<()> {
    extract_selected_with_auth(path, dir, indices, Some(&AuraAuth::MlKem(sk.clone())))
}

pub fn extract_selected_with_auth_ref(
    path: &Path,
    dir: &Path,
    indices: &[u32],
    auth: Option<&AuraAuth>,
) -> Result<()> {
    extract_selected_with_auth(path, dir, indices, auth)
}

fn extract_selected_with_auth(
    path: &Path,
    dir: &Path,
    indices: &[u32],
    auth: Option<&AuraAuth>,
) -> Result<()> {
    let (pw, secret) = auth_parts(auth);
    let pw_ref = pw.as_deref();
    if is_aura(path) {
        let (index, _, _) = crate::aura::open_index_secret(path, secret.as_ref())?;
        return crate::aura::extract_selected_aura_secret(
            path,
            dir,
            &index,
            indices,
            secret.as_ref(),
        );
    }
    let all = list_entries_with_password(path, pw_ref)?;
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    extract_only_selected(path, temp.path(), pw_ref, &all, indices)?;
    let root = SafeDir::open(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut errors = Vec::new();
    let mut jobs: Vec<CopyJob> = Vec::new();
    for &i in indices {
        let Some(e) = all.get(i as usize) else {
            continue;
        };
        let Some(relative) = safe_rel(Path::new(""), &e.path) else {
            errors.push(format!("Небезопасное имя записи: {}", e.path));
            continue;
        };
        let src = temp.path().join(&relative);
        if !src.exists() {
            errors.push(format!("«{}» не найдена", e.path));
            continue;
        }
        if e.is_dir {
            if let Err(err) = root.create_dir_all(&relative) {
                errors.push(format!("{}: {err}", e.path));
            }
        } else {
            jobs.push(CopyJob::File {
                src: src.clone(),
                rel: relative.clone(),
                display: e.path.clone(),
            });
        }
    }
    errors.extend(run_copy_jobs(&root, jobs, true));
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Распаковать во временный каталог ТОЛЬКО выбранные записи не-.aura архива.
///
/// zip и tar (все сжатия) пишут лишь выбранные записи: для zip невыбранные
/// вообще не читаются, для tar поток читается целиком, но на диск не пишется.
/// Остальные форматы выборочно извлекать не умеют — [`aura_arc::extract_selected`]
/// возвращает Unsupported ещё до записи, и мы откатываемся на полную
/// распаковку (прежнее поведение).
///
/// Имена для выбора собираются из того же списка `entries`, по которому потом
/// копируются файлы, поэтому выбор каталога разворачивается во всех его
/// потомков (имена записей каталогов, синтезированные для 7z, тоже).
/// Ошибка backend-а после начала записи не глотается: временный каталог
/// всё равно одноразовый, но недописанные записи в него не попадут —
/// выборочное извлечение отвергает дубликаты и опасные имена целиком.
fn extract_only_selected(
    path: &Path,
    dest: &Path,
    password: Option<&str>,
    entries: &[ArchiveEntry],
    indices: &[u32],
) -> Result<()> {
    let mut wanted: Vec<&str> = Vec::with_capacity(indices.len());
    for &i in indices {
        let Some(e) = entries.get(i as usize) else {
            continue;
        };
        if safe_rel(Path::new(""), &e.path).is_none() {
            // такую запись полная распаковка тоже пропускает, а выборочная
            // вернула бы ошибку — пусть копирование само её отчитает
            continue;
        }
        wanted.push(e.path.as_str());
    }
    if wanted.is_empty() {
        return Ok(());
    }
    let selection =
        EntrySelection::from_entries(&entry_index(entries), &wanted).map_err(err_str)?;
    let config = |dest: &Path| {
        let builder = ExtractConfig::builder()
            .dest(dest.to_path_buf())
            .overwrite(true)
            .format_detector(detector());
        if let Some(p) = password {
            builder.password(Some(p.to_string())).build()
        } else {
            builder.build()
        }
    };
    match aura_arc::extract_selected(path, &config(dest), &selection) {
        Ok(()) => Ok(()),
        // формат не умеет выборочно (rar/cab/cpio/ar/lha/7z): прежний путь —
        // весь архив во временный каталог
        Err(aura_arc::Error::UnsupportedFormat(_)) => {
            aura_arc::extract(path, &config(dest)).map_err(err_str)
        }
        Err(e) => Err(err_str(e)),
    }
}

/// Записи списка в виде, который понимает aura-arc (только имя важно для
/// выбора: списка записей того же архива достаточно).
fn entry_index(entries: &[ArchiveEntry]) -> Vec<aura_arc::extractor::Entry> {
    entries
        .iter()
        .map(|e| {
            aura_arc::extractor::Entry::builder()
                .name(e.path.clone())
                .build()
        })
        .collect()
}

/// Извлечь выбранные записи, НЕ трогая существующие файлы: при совпадении
/// новый файл получает «имя (2).ext» рядом (структура каталогов сохраняется).
pub fn extract_selected_dedup(path: &Path, dir: &Path, indices: &[u32]) -> Result<()> {
    extract_selected_dedup_with_password(path, dir, indices, None)
}

/// То же с паролем.
pub fn extract_selected_dedup_with_password(
    path: &Path,
    dir: &Path,
    indices: &[u32],
    password: Option<&str>,
) -> Result<()> {
    let all = list_entries_with_password(path, password)?;
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    if is_aura(path) {
        // .aura: извлекаем только выбранные записи (нужные чанки),
        // а не весь архив ради нескольких файлов
        let (index, _, _) = crate::aura::open_index_secret(
            path,
            password
                .map(|p| crate::aura::AuraSecret::Password(p.to_string()))
                .as_ref(),
        )?;
        crate::aura::extract_selected_aura(path, temp.path(), &index, indices, password)?;
    } else {
        extract_with_password(path, temp.path(), password)?;
    }
    let root = SafeDir::open(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut errors = Vec::new();
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    for &i in indices {
        let Some(e) = all.get(i as usize) else {
            continue;
        };
        let Some(relative) = safe_rel(Path::new(""), &e.path) else {
            errors.push(format!("Небезопасное имя записи: {}", e.path));
            continue;
        };
        let src = temp.path().join(&relative);
        if !src.exists() {
            errors.push(format!("«{}» не найдена", e.path));
            continue;
        }
        if e.is_dir {
            if let Err(error) = root.create_dir_all(&relative) {
                errors.push(format!("{}: {error}", e.path));
            }
            continue;
        }
        let parent = relative.parent().unwrap_or_else(|| Path::new(""));
        if let Err(error) = root.create_dir_all(parent) {
            errors.push(format!("{}: {error}", e.path));
            continue;
        }
        let name = relative
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "файл".to_string());
        // Уникальное имя внутри родительского каталога назначения. Проверка
        // выполняется относительно SafeDir и не следует final symlink.
        let mut candidate = name.clone();
        let mut n = 1u32;
        let selected = loop {
            let candidate_rel = parent.join(&candidate);
            let lower = candidate_rel.to_string_lossy().to_lowercase();
            if !used.contains(&lower) {
                match root.entry_exists(&candidate_rel) {
                    Ok(false) => {
                        used.insert(lower);
                        break true;
                    }
                    Ok(true) => {}
                    Err(error) => {
                        errors.push(format!("{}: {error}", e.path));
                        break false;
                    }
                }
            }
            n += 1;
            candidate = match name.rfind('.') {
                Some(pos) if pos > 0 && name.len() - pos <= 6 => {
                    format!("{} ({n})", &name[..pos]) + &name[pos..]
                }
                _ => format!("{name} ({n})"),
            };
        };
        if !selected {
            continue;
        }
        if let Err(error) = copy_file_into_safe(&src, &root, &parent.join(&candidate)) {
            errors.push(format!("{}: {error}", e.path));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Извлечь выбранные записи БЕЗ сохранения структуры каталогов:
/// файлы — в корень `dir` (при совпадении имён — «имя (2).ext»),
/// пустые каталоги — в корень.
pub fn extract_selected_flat(
    path: &Path,
    dir: &Path,
    indices: &[u32],
    password: Option<&str>,
) -> Result<()> {
    extract_selected_flat_ex(path, dir, indices, password, false)
}

/// То же, но с выбором режима конфликта: `overwrite` — заменить существующие
/// файлы; иначе существующие не трогаются и имя получает суффикс «(2)».
pub fn extract_selected_flat_ex(
    path: &Path,
    dir: &Path,
    indices: &[u32],
    password: Option<&str>,
    overwrite: bool,
) -> Result<()> {
    extract_selected_flat_auth(
        path,
        dir,
        indices,
        password.map(|p| AuraAuth::Password(p.to_string())).as_ref(),
        overwrite,
    )
}

/// Плоское извлечение с ML-KEM-ключом (только .aura).
pub fn extract_selected_flat_with_secret(
    path: &Path,
    dir: &Path,
    indices: &[u32],
    sk: &crate::kem::MlKemSecretKey,
    overwrite: bool,
) -> Result<()> {
    extract_selected_flat_auth(
        path,
        dir,
        indices,
        Some(&AuraAuth::MlKem(sk.clone())),
        overwrite,
    )
}

fn extract_selected_flat_auth(
    path: &Path,
    dir: &Path,
    indices: &[u32],
    auth: Option<&AuraAuth>,
    overwrite: bool,
) -> Result<()> {
    let (pw, secret) = auth_parts(auth);
    let pw_ref = pw.as_deref();
    // KEM-ветка: листинг только с секретом — парольный путь на запечатанном
    // архиве падает до извлечения с ключом ниже (аудит браузера).
    let all = match &secret {
        Some(s) => list_entries_with_secret(path, Some(s))?,
        None => list_entries_with_password(path, pw_ref)?,
    };
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    if is_aura(path) {
        // .aura: извлекаем ВСЕ выбранные записи ОДНИМ вызовом — иначе
        // каждый solid-чанк читается и проверяется по числу записей в нём
        let (index, _, _) = crate::aura::open_index_secret(path, secret.as_ref())?;
        crate::aura::extract_selected_aura_secret(
            path,
            temp.path(),
            &index,
            indices,
            secret.as_ref(),
        )?;
    } else {
        extract_with_auth(path, temp.path(), auth)?;
    }
    let root = SafeDir::open(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut errors = Vec::new();
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    // Копии в назначение исполняются в конце параллельным пулом (run_copy_jobs):
    // решения о именах/конфликтах ниже последовательны, исполнение — нет.
    let mut jobs: Vec<CopyJob> = Vec::new();
    for &i in indices {
        let Some(e) = all.get(i as usize) else {
            continue;
        };
        let Some(relative) = safe_rel(Path::new(""), e.path.trim_end_matches('/')) else {
            errors.push(format!("Небезопасное имя записи: {}", e.path));
            continue;
        };
        let Some(name_os) = relative.file_name() else {
            continue;
        };
        let name = name_os.to_string_lossy().into_owned();
        if name.is_empty() || name == ".." || name.contains(':') {
            continue;
        }
        let src = temp.path().join(&relative);
        if e.is_dir {
            // Папку переносим целиком в одноимённый каталог в корне назначения.
            let target = PathBuf::from(&name);
            if let Err(error) = root.create_dir_all(&target) {
                errors.push(format!("{}: {error}", e.path));
                continue;
            }
            let entries = match std::fs::read_dir(&src) {
                Ok(entries) => entries,
                Err(error) => {
                    errors.push(format!("{}: {error}", e.path));
                    continue;
                }
            };
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        errors.push(format!("{}: {error}", e.path));
                        continue;
                    }
                };
                let child_source = entry.path();
                let child_target = target.join(entry.file_name());
                let file_type = match entry.file_type() {
                    Ok(file_type) => file_type,
                    Err(error) => {
                        errors.push(format!("{}: {error}", child_source.display()));
                        continue;
                    }
                };
                if file_type.is_dir() {
                    jobs.push(CopyJob::Tree {
                        src: child_source.clone(),
                        rel: child_target,
                        display: child_source.display().to_string(),
                    });
                } else if file_type.is_file() {
                    match root.entry_exists(&child_target) {
                        Ok(true) if !overwrite => continue,
                        Ok(_) => {}
                        Err(error) => {
                            errors.push(format!("{}: {error}", child_source.display()));
                            continue;
                        }
                    }
                    jobs.push(CopyJob::File {
                        src: child_source.clone(),
                        rel: child_target,
                        display: child_source.display().to_string(),
                    });
                }
                // Symlinks and special files in the private staging tree are not copied.
            }
            continue;
        }
        if !src.exists() {
            errors.push(format!("«{}» не найдена", e.path));
            continue;
        }
        // Уникальное имя в корне каталога (при overwrite — пишем как есть).
        let mut candidate = name.clone();
        let mut n = 1u32;
        if !overwrite {
            let selected = loop {
                let lower = candidate.to_lowercase();
                if !used.contains(&lower) {
                    match root.entry_exists(Path::new(&candidate)) {
                        Ok(false) => {
                            used.insert(lower);
                            break true;
                        }
                        Ok(true) => {}
                        Err(error) => {
                            errors.push(format!("{}: {error}", e.path));
                            break false;
                        }
                    }
                }
                n += 1;
                candidate = match name.rfind('.') {
                    Some(pos) if pos > 0 && name.len() - pos <= 6 => {
                        format!("{} ({n}){}", &name[..pos], &name[pos..])
                    }
                    _ => format!("{name} ({n})"),
                };
            };
            if !selected {
                continue;
            }
        }
        jobs.push(CopyJob::File {
            src: src.clone(),
            rel: PathBuf::from(&candidate),
            display: e.path.clone(),
        });
    }
    errors.extend(run_copy_jobs(&root, jobs, overwrite));
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Проверка целостности: отдельного «test» в aura-arc нет, поэтому архив
/// полностью распаковывается во временный каталог (ошибка = битый архив).
pub fn test_archive(path: &Path) -> Result<()> {
    test_archive_with_password(path, None)
}

/// Проверка целостности с паролем.
pub fn test_archive_with_password(path: &Path, password: Option<&str>) -> Result<()> {
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    extract_with_password(path, temp.path(), password)
}

/// Проверка целостности с ML-KEM-ключом (только .aura).
pub fn test_with_secret(path: &Path, sk: &crate::kem::MlKemSecretKey) -> Result<()> {
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    extract_with_secret(path, temp.path(), sk)
}

// ---------------------------------------------------------------------------
// Создание
// ---------------------------------------------------------------------------

/// Создать архив. aura-arc строит имена записей из полного пути источника
/// (без буквы диска), поэтому перед упаковкой временно меняем текущий каталог:
/// если все источники в одном каталоге — на него, иначе — в stage-каталог
/// с копиями и дедупликацией имён.
pub fn compress(files: &[PathBuf], out: &Path, opts: &CompressOptions) -> Result<()> {
    if files.is_empty() {
        return Err("Нет файлов для упаковки".into());
    }
    // Аудит 2026-12-13 (Н-5): fail-closed для паролей. Раньше пароль для
    // tar/cab/… молча игнорировался (архив создавался открытым), а пустой
    // пароль создавал шифрование с известным пустым секретом.
    if let Some(p) = &opts.password {
        if p.is_empty() {
            return Err("Пустой пароль не поддерживается: укажите пароль или None".into());
        }
    }
    if let Some(AuraAuth::Password(p)) = &opts.auth {
        if p.is_empty() {
            return Err("Пустой пароль не поддерживается: укажите пароль или None".into());
        }
    }
    if opts.format != Format::Aura {
        let wants_secret = opts.password.is_some() || opts.auth.is_some();
        let supports = matches!(opts.format, Format::Zip | Format::SevenZip);
        if wants_secret && !supports {
            return Err(format!(
                "Формат {} не поддерживает парольное шифрование — \
                 архив без шифрования не создаётся",
                opts.format.ext()
            ));
        }
        if matches!(
            opts.auth,
            Some(AuraAuth::MlKem(_)) | Some(AuraAuth::MlKemPk(_))
        ) {
            return Err("ML-KEM-авторизация поддерживается только для формата .aura".into());
        }
    }
    // собственный формат — не через aura-arc
    if opts.format == Format::Aura {
        // Раунд 58 (43): аудит K-3 — .aura-путь сам cwd не меняет, но
        // относительные пути должны резолвиться в неизменном cwd: берём тот
        // же мьютекс, что и не-aura ветка, чтобы параллельный упаковщик в
        // stage-каталоге не сменил CWD под наши относительные пути.
        let _cwd_lock = cwd_process_lock();
        let _cwd = CwdGuard::save();
        // Раунд 58 (47): ML-KEM-авторизация (аудит GUI: архив с ML-KEM
        // нельзя было создать) — Some(MlKem) перекрывает пароль
        let secret = match &opts.auth {
            Some(AuraAuth::MlKem(sk)) => Some(crate::aura::AuraSecret::MlKem(sk.clone())),
            // Раунд 58 (57), аудит K-8: чужой публичный ключ
            Some(AuraAuth::MlKemPk(pk)) => Some(crate::aura::AuraSecret::MlKemPk(pk.clone())),
            Some(AuraAuth::Password(p)) => Some(crate::aura::AuraSecret::Password(p.clone())),
            None => opts
                .password
                .as_deref()
                .map(|pw| crate::aura::AuraSecret::Password(pw.to_string())),
        };
        if let Some(vs) = opts.volume_size {
            return crate::aura::compress_aura_volumes_secret(
                files,
                out,
                opts.level,
                secret.as_ref(),
                opts.method,
                opts.dedup,
                vs,
            )
            .map(|_| ());
        }
        return crate::aura::compress_aura_secret(
            files,
            out,
            opts.level,
            secret.as_ref(),
            opts.method,
            opts.dedup,
        );
    }
    // мьютекс держим до конца операции: guard возвращает cwd в Drop,
    // и параллельный поток мог бы вернуть «своё» cwd под наш stage
    let _cwd_lock = cwd_process_lock();
    let _cwd = CwdGuard::save();
    // Раунд 58 (42): prepare_targets меняет cwd (каталог источников или
    // stage-tempdir) — относительный путь назначения резолвился бы
    // относительно НОВОГО cwd и архив уходил бы в tempdir. Абсолютизируем
    // до смены cwd.
    let out_abs = if out.is_absolute() {
        out.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("current_dir: {e}"))?
            .join(out)
    };
    let stage = prepare_targets(files)?;
    let cfg = ArchiveConfig::builder()
        .dest(out_abs)
        .overwrite(true)
        .level(opts.level.min(9) as u8)
        .password(opts.password.clone())
        .build();
    let res = aura_arc::archive(&stage.targets, &cfg);
    drop(stage); // удалить stage-каталог, затем CwdGuard вернёт текущий каталог
    res.map(|_| ()).map_err(err_str)
}

/// Создать архив в памяти (для сборки SFX-установщика).
pub fn compress_to_bytes(files: &[PathBuf], opts: &CompressOptions) -> Result<Vec<u8>> {
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let tmp_arc = temp.path().join(format!("payload.{}", opts.format.ext()));
    compress(files, &tmp_arc, opts)?;
    std::fs::read(&tmp_arc).map_err(|e| format!("Не удалось прочитать промежуточный архив: {e}"))
}

struct CwdGuard(PathBuf);

/// Смена cwd — глобальное состояние процесса: параллельная упаковка двух
/// архивов в разных потоках меняла его друг под другом. Вход в смену cwd
/// сериализуем общим мьютексом.
fn cwd_process_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock_recover()
}

impl CwdGuard {
    fn save() -> Self {
        CwdGuard(std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
    }
}

impl Drop for CwdGuard {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.0);
    }
}

struct Stage {
    targets: Vec<PathBuf>,
    _temp: Option<tempfile::TempDir>,
}

fn prepare_targets(files: &[PathBuf]) -> Result<Stage> {
    // 1. Все источники в одном каталоге — копирование не требуется.
    // Раунд 58 (42): «a.txt» (относительный путь без каталога) даёт parent =
    // "" — пустая строка уводила set_current_dir в os error 123 и роняла
    // упаковку (контекстное меню: только _part-каталог). Пустой/отсутствующий
    // родитель — это текущий каталог процесса.
    let first_parent = files[0]
        .parent()
        .map(|p| p.to_path_buf())
        .filter(|p| !p.as_os_str().is_empty());
    let same_parent = files.iter().all(|p| {
        p.parent()
            .map(|x| x.as_os_str().is_empty() == first_parent.is_none())
            .unwrap_or(false)
    });
    if let Some(common) = &first_parent {
        if same_parent {
            std::env::set_current_dir(common)
                .map_err(|e| format!("Не удалось перейти в {}: {e}", common.display()))?;
            let targets = files
                .iter()
                .map(|p| {
                    p.file_name()
                        .map(PathBuf::from)
                        .unwrap_or_else(|| p.clone())
                })
                .collect();
            return Ok(Stage {
                targets,
                _temp: None,
            });
        }
    }

    // 2. Источники из разных каталогов: копируем в stage-каталог
    let temp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut used: HashSet<String> = HashSet::new();
    for src in files {
        let base = src
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "файл".to_string());
        let mut name = base.clone();
        let mut n = 1;
        while used.contains(&name) || temp.path().join(&name).exists() {
            let (stem, ext) = split_ext(&base);
            name = match &ext {
                Some(e) => format!("{stem} ({n}).{e}"),
                None => format!("{stem} ({n})"),
            };
            n += 1;
        }
        used.insert(name.clone());
        let dest = temp.path().join(&name);
        if src.is_dir() {
            copy_tree(src, &dest)?;
        } else {
            copy_staged_file(src, &dest, &base)?;
        }
    }
    std::env::set_current_dir(temp.path())
        .map_err(|e| format!("Не удалось перейти в stage-каталог: {e}"))?;
    Ok(Stage {
        targets: vec![PathBuf::from(".")],
        _temp: Some(temp),
    })
}

/// Copy a staged file into a `SafeDir`-checked destination. A temporary sibling
/// plus atomic replacement means an existing final symlink/hard link is never
/// opened and modified. Destination components are resolved relative to held
/// directory handles (Unix `openat` with `O_NOFOLLOW`; Windows `NtCreateFile`
/// with `FILE_OPEN_REPARSE_POINT`), rather than rechecked as ambient paths.
/// Задание финальной копии staging → назначение. Решения о именах и
/// конфликтах принимаются последовательно вызывающим кодом; здесь только
/// исполнение, которое безопасно распараллелить: цели заданий различны,
/// `SafeDir` потокобезопасен (Arc<File> + кэш под Mutex).
enum CopyJob {
    File {
        src: PathBuf,
        rel: PathBuf,
        display: String,
    },
    Tree {
        src: PathBuf,
        rel: PathBuf,
        display: String,
    },
}

/// Исполнить задания копирования (до 4 потоков; малые наборы — последовательно).
/// Прогресс частичной копии досылается здесь, на вызывающем потоке:
/// репортёр прогресса aura-arc потоколокален и в воркерах отсутствует.
/// Возвращает строки ошибок в исходных форматах вызывающих мест.
fn run_copy_jobs(root: &SafeDir, jobs: Vec<CopyJob>, overwrite: bool) -> Vec<String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    let errors: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let partials: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());
    let exec = |job: &CopyJob| match job {
        CopyJob::File { src, rel, display } => match copy_file_into_safe(src, root, rel) {
            Ok(copied) => partials
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push((display.clone(), copied)),
            Err(e) => errors
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(format!("{display}: {e}")),
        },
        CopyJob::Tree { src, rel, display } => {
            if let Err(e) = copy_tree_into_safe(src, root, rel, overwrite) {
                errors
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(format!("{display}: {e}"));
            }
        }
    };
    // Перекрывающиеся цели (одинаковый путь или предок/потомок) исполняем
    // последовательно: для дублей с перезаписью прежняя семантика —
    // «последний в списке побеждает», параллельная запись одной цели дала
    // бы гонку двух SafeFile по одному файлу.
    let target_key = |rel: &Path| -> String {
        let mut key = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        if cfg!(windows) {
            key = key.to_lowercase();
        }
        key
    };
    let has_conflict = {
        let mut keys: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut ancestors: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut conflict = false;
        for job in &jobs {
            let rel = match job {
                CopyJob::File { rel, .. } | CopyJob::Tree { rel, .. } => rel,
            };
            let key = target_key(rel);
            if key.is_empty() {
                continue;
            }
            let parts: Vec<&str> = key.split('/').collect();
            let job_ancestors: Vec<String> =
                (1..parts.len()).map(|i| parts[..i].join("/")).collect();
            if keys.contains(&key)
                || ancestors.contains(&key)
                || job_ancestors.iter().any(|a| keys.contains(a))
            {
                conflict = true;
                break;
            }
            ancestors.extend(job_ancestors);
            keys.insert(key);
        }
        conflict
    };
    let workers = std::thread::available_parallelism()
        .map(|n| n.get().min(4))
        .unwrap_or(1);
    if workers <= 1 || jobs.len() <= 8 || has_conflict {
        for job in &jobs {
            exec(job);
        }
    } else {
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..workers {
                let next = &next;
                let jobs = &jobs;
                let exec = &exec;
                s.spawn(move || loop {
                    let k = next.fetch_add(1, Ordering::Relaxed);
                    if k >= jobs.len() {
                        break;
                    }
                    exec(&jobs[k]);
                });
            }
        });
    }
    for (display, copied) in partials.into_inner().unwrap_or_else(|p| p.into_inner()) {
        aura_arc::progress::report_progress_partial(&display, "Подготовка", Some(copied), copied);
    }
    errors.into_inner().unwrap_or_else(|p| p.into_inner())
}

fn copy_file_into_safe(src: &Path, root: &SafeDir, relative: &Path) -> std::io::Result<u64> {
    let metadata = std::fs::symlink_metadata(src)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "staged source is not a regular file",
        ));
    }
    let mut input = std::fs::File::open(src)?;
    let source_metadata = input.metadata()?;
    let size = source_metadata.len();
    let modified = source_metadata.modified().ok();
    let display = relative.to_string_lossy().into_owned();
    aura_arc::progress::report_progress(&display, "Подготовка", Some(size), false);
    let mut output = root.create_file(relative)?;
    let copied = aura_arc::progress::copy_with_progress(
        &mut input,
        &mut output,
        &display,
        "Подготовка",
        Some(size),
    )?;
    if let Some(time) = modified {
        let _ = output.set_modified(time);
    }
    output.commit()?;
    // The extraction phase already counted this entry; report the safe-copy
    // tail as partial work so it stays responsive without double-counting it.
    aura_arc::progress::report_progress_partial(&display, "Подготовка", Some(size), copied);
    Ok(copied)
}

/// Recursively copy a staged directory without following any symlinks in the
/// staging tree; every destination operation remains relative to SafeDir.
fn copy_tree_into_safe(
    src: &Path,
    root: &SafeDir,
    relative: &Path,
    overwrite: bool,
) -> std::io::Result<()> {
    root.create_dir_all(relative)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let source = entry.path();
        let target = relative.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            copy_tree_into_safe(&source, root, &target, overwrite)?;
        } else if file_type.is_file() {
            if !overwrite && root.entry_exists(&target)? {
                continue;
            }
            copy_file_into_safe(&source, root, &target)?;
        }
    }
    Ok(())
}

/// Зарезервированное имя устройства Windows (CON, NUL, COM1…, LPT1…)
/// либо компонент, который Windows молча обрежет (точка/пробел в конце):
/// такие пути нельзя создавать — результат не совпадёт с записью архива.
fn unsafe_win_component(s: &str) -> bool {
    if s.ends_with('.') || s.ends_with(' ') {
        return true;
    }
    // Windows обрежет хвостовые точки/пробелы ещё до первой точки имени:
    // «COM1 .txt» и «CON .txt» — те же устройства, что COM1/CON.
    let stem = s
        .split('.')
        .next()
        .unwrap_or(s)
        .trim_end_matches(['.', ' '])
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit())
}

/// Безопасный путь в каталоге `base` для имени из индекса архива:
/// нейтрализует «..», абсолютные пути и буквы дисков (zip-slip).
/// None — запись не имеет допустимого пути (пропустить/ошибка).
pub fn safe_rel(base: &Path, rel: &str) -> Option<PathBuf> {
    let normalized = rel.replace('\\', "/");
    let mut comps = PathBuf::new();
    for part in normalized.split('/') {
        match part {
            "" | "." => {}
            // «..» поднимает на уровень вверх, но не выше base
            ".." => {
                comps.pop();
            }
            _ => {
                // Двоеточие в компоненте — буква диска («C:») или NTFS ADS
                // («file:stream»). Раньше `:` молча вырезалось: «a:b» и «ab»
                // схлопывались в один путь (коллизия записей). Теперь такая
                // запись целиком отклоняется, а не переименовывается молча.
                if part.contains(':') {
                    return None;
                }
                if part.is_empty() {
                    continue;
                }
                // пустое/зарезервированное имя — не создаём такую запись
                if unsafe_win_component(part) {
                    return None;
                }
                comps.push(part);
            }
        }
    }
    if comps.as_os_str().is_empty() {
        None
    } else {
        Some(base.join(comps))
    }
}

fn split_ext(name: &str) -> (String, Option<String>) {
    match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_string(), Some(name[i + 1..].to_string())),
        _ => (name.to_string(), None),
    }
}

fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    // Раунд 58 (43): аудит K-2 — junction/symlink НЕ разворачиваются
    // (p.is_dir() следует по ним: копирование вне дерева, бесконечная
    // рекурсия), глубина ограничена 64 уровнями.
    copy_tree_limited(src, dst, 0)
}

const COPY_TREE_MAX_DEPTH: u32 = 64;

fn copy_tree_limited(src: &Path, dst: &Path, depth: u32) -> Result<()> {
    if depth > COPY_TREE_MAX_DEPTH {
        return Err(format!(
            "{}: слишком глубокое дерево (≥{COPY_TREE_MAX_DEPTH})",
            src.display()
        ));
    }
    std::fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    for entry in std::fs::read_dir(src).map_err(|e| format!("{}: {e}", src.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        let p = entry.path();
        let d = dst.join(entry.file_name());
        if is_reparse_point(&p) {
            // точка повторной обработки копируется как файл-заглушка не
            // должна: пропускаем с предупреждением (раскладка сохраняется)
            eprintln!(
                "aura: пропускаю ссылку/точку повторной обработки: {}",
                p.display()
            );
            continue;
        }
        if p.is_dir() {
            copy_tree_limited(&p, &d, depth + 1)?;
        } else {
            copy_staged_file(&p, &d, &p.to_string_lossy())?;
        }
    }
    Ok(())
}

/// Раунд 58 (43): репарс-точка (junction/symlink/special link)?
fn is_reparse_point(p: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        std::fs::symlink_metadata(p)
            .map(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        std::fs::symlink_metadata(p)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
    }
}

fn copy_staged_file(src: &Path, dst: &Path, display: &str) -> Result<u64> {
    use std::io::Write;
    let metadata = std::fs::metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
    aura_arc::progress::report_progress(display, "Подготовка", Some(metadata.len()), false);
    let mut input = std::fs::File::open(src).map_err(|e| format!("{}: {e}", src.display()))?;
    let mut output = std::fs::File::create(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
    let copied = aura_arc::progress::copy_with_progress(
        &mut input,
        &mut output,
        display,
        "Подготовка",
        Some(metadata.len()),
    )
    .map_err(|e| format!("{}: {e}", src.display()))?;
    output
        .flush()
        .map_err(|e| format!("{}: {e}", dst.display()))?;
    drop(output);
    std::fs::set_permissions(dst, metadata.permissions())
        .map_err(|e| format!("{}: {e}", dst.display()))?;
    aura_arc::progress::report_progress_partial(
        display,
        "Подготовка",
        Some(metadata.len()),
        copied,
    );
    Ok(copied)
}

// ---------------------------------------------------------------------------
// Время (FILETIME ↔ UNIX, без зависимостей от windows)
// ---------------------------------------------------------------------------

const EPOCH_DIFF_100NS: u64 = 11_644_473_600 * 10_000_000;

fn naive_to_filetime(dt: chrono::NaiveDateTime) -> u64 {
    let unix = dt.and_utc().timestamp();
    if unix < 0 {
        0
    } else {
        (unix as u64) * 10_000_000 + EPOCH_DIFF_100NS
    }
}

pub fn filetime_to_unix(ft: u64) -> u64 {
    ft.saturating_sub(EPOCH_DIFF_100NS) / 10_000_000
}

/// Метка времени записи для отображения.
pub fn mtime_display(ft: Option<u64>) -> Option<u64> {
    ft.map(filetime_to_unix)
}
