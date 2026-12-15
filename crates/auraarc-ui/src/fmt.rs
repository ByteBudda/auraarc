//! Форматирование и классификация файлов (общие для страниц).

use auraarc_core::archives::Format;

use crate::i18n::{lang_code, tr, trf};

// ---------------------------------------------------------------------------
// Единый список форматов и шкала уровня сжатия (аудит UI, раунд 49).
// Раньше список форматов задавался в трёх копиях (create.rs, settings.rs,
// fmtchooser.rs), а шкала уровня рассинхронизировалась (слайдер 0–22 против
// чипов 0–9). Единственный источник правды — константы ниже.
// ---------------------------------------------------------------------------

/// Список форматов страницы «Создать»/«Настройки»/fmtchooser:
/// (подпись чипа, расширение, формат).
pub const FORMAT_LIST: [(&str, &str, Format); 8] = [
    (".aura", "aura", Format::Aura),
    ("7z", "7z", Format::SevenZip),
    ("Zip", "zip", Format::Zip),
    ("Tar", "tar", Format::Tar),
    ("Tar.gz", "tar.gz", Format::TarGz),
    ("Tar.bz2", "tar.bz2", Format::TarBz2),
    ("Tar.xz", "tar.xz", Format::TarXz),
    ("Tar.zst", "tar.zst", Format::TarZstd),
];

/// Верхняя граница шкалы уровня сжатия для формата: .aura — 0..=22
/// (чанковый Zstd), остальные — 0..=9 (шкала 7z/zip).
pub fn max_level_for(fmt: Format) -> u32 {
    if fmt == Format::Aura {
        22
    } else {
        9
    }
}

/// Форматы, поддерживающие пароль: 7z — AES-256, zip — ZipCrypto/AES-256,
/// .aura — XChaCha20-Poly1305. tar-семейство не шифрует.
pub fn supports_password(fmt: Format) -> bool {
    matches!(fmt, Format::SevenZip | Format::Zip | Format::Aura)
}

/// Подпись метода шифрования для подсказки рядом с полем пароля.
pub fn password_hint(fmt: Format) -> &'static str {
    match fmt {
        Format::Aura => ".aura — XChaCha20-Poly1305",
        Format::SevenZip => "7z — AES-256",
        Format::Zip => "zip — ZipCrypto/AES-256",
        _ => tr("pw_hint_tar_no_encrypt"),
    }
}

/// Форматирование размера («12,4 КБ», «4,2 МБ»).
/// Десятичный разделитель — по языку интерфейса: запятая в ru/uk/de/es/pt/it/
/// nl/pl/tr/id/vi, точка в остальных (en/ar/hi/ja/ko/zh).
pub fn fmt_size(v: u64) -> String {
    let v = v as f64;
    let comma_decimal = matches!(
        lang_code(),
        "ru" | "uk" | "de" | "es" | "pt" | "it" | "nl" | "pl" | "tr" | "id" | "vi"
    );
    let one_decimal = |x: f64| {
        let s = format!("{:.1}", x);
        if comma_decimal {
            s.replace('.', ",")
        } else {
            s
        }
    };
    if v >= 1024.0 * 1024.0 * 1024.0 {
        trf("size_gb", &[&one_decimal(v / (1024.0 * 1024.0 * 1024.0))])
    } else if v >= 1024.0 * 1024.0 {
        trf("size_mb", &[&one_decimal(v / (1024.0 * 1024.0))])
    } else if v >= 1024.0 {
        trf("size_kb", &[&one_decimal(v / 1024.0)])
    } else {
        trf("size_b", &[&format!("{v}")])
    }
}

/// Дата и время из UNIX-метки (дд.мм.гггг чч:мм).
pub fn fmt_date(unix: u64) -> String {
    let days = unix / 86400;
    let secs = unix % 86400;
    let (h, m) = (secs / 3600, (secs % 3600) / 60);
    let z = days as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mth = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mth <= 2 { y + 1 } else { y };
    format!("{:02}.{:02}.{:04} {:02}:{:02}", d, mth, y, h, m)
}

pub fn level_name(level: u32) -> &'static str {
    match level {
        0 => tr("level_none"),
        1..=3 => tr("level_fast"),
        4..=6 => tr("level_normal"),
        7..=9 => tr("level_high"),
        10..=13 => tr("level_very_high"),
        14..=18 => tr("level_extreme"),
        _ => tr("level_maximum_ultra"),
    }
}

pub fn ext_str(path: &str) -> Option<&str> {
    let name = path
        .rsplit([char::from(47), char::from(92)])
        .next()
        .unwrap_or(path);
    let dot = name.rfind('.')?;
    // dotfiles (.env, .gitignore) — не расширение
    if dot == 0 {
        return None;
    }
    Some(&name[dot + 1..])
}

pub fn ext_of(path: &str) -> Option<String> {
    ext_str(path).map(str::to_lowercase)
}

pub fn is_doc(path: &str) -> bool {
    const EXT: [&str; 11] = [
        "txt", "doc", "docx", "pdf", "xls", "xlsx", "ppt", "pptx", "md", "rtf", "odt",
    ];
    ext_str(path)
        .map(|e| EXT.iter().any(|x| x.eq_ignore_ascii_case(e)))
        .unwrap_or(false)
}

pub fn is_media(path: &str) -> bool {
    const EXT: [&str; 12] = [
        "mp3", "wav", "flac", "ogg", "mp4", "mkv", "avi", "mov", "jpg", "jpeg", "png", "gif",
    ];
    ext_str(path)
        .map(|e| EXT.iter().any(|x| x.eq_ignore_ascii_case(e)))
        .unwrap_or(false)
}

pub fn is_archive(path: &str) -> bool {
    const EXT: [&str; 23] = [
        "aura", "zip", "jar", "war", "ear", "pk3", "pk4", "cbz", "zipx", "7z", "rar", "tar", "tgz",
        "tbz2", "txz", "tzst", "gz", "xz", "bz2", "zst", "cab", "cpio", "lzh",
    ];
    ext_str(path)
        .map(|e| EXT.iter().any(|x| x.eq_ignore_ascii_case(e)))
        .unwrap_or(false)
}

/// Архивы, которые приложение открывает двойным кликом / перетаскиванием,
/// определяются движком (aura-arc): core::archives::is_openable_archive.
/// Здесь — только быстрые проверки классов для таблиц/плиток.

/// Семейство пиктограмм для файловых строк и списка источников.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileIconKind {
    Archive,
    Code,
    Document,
    Spreadsheet,
    Image,
    Audio,
    Video,
    Application,
    Generic,
}

/// Выбирает пиктограмму по типу файла, не помещая расширение текстом внутрь значка.
pub fn file_icon_kind(path: &str) -> FileIconKind {
    let Some(ext) = ext_str(path) else {
        return FileIconKind::Generic;
    };
    let ext = ext.to_ascii_lowercase();
    match ext.as_str() {
        "aura" | "zip" | "jar" | "war" | "ear" | "pk3" | "pk4" | "cbz" | "zipx" | "7z" | "rar"
        | "tar" | "tgz" | "tbz2" | "txz" | "tzst" | "gz" | "xz" | "bz2" | "zst" | "zstd"
        | "cab" | "cpio" | "lzh" | "lha" | "ar" | "lz" | "lzma" | "br" | "deb" | "rpm" => {
            FileIconKind::Archive
        }
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "ico" | "bmp" | "avif" | "tif"
        | "tiff" | "heic" | "psd" | "raw" => FileIconKind::Image,
        "mp3" | "wav" | "flac" | "ogg" | "opus" | "aac" | "m4a" | "wma" | "mid" | "midi" => {
            FileIconKind::Audio
        }
        "mp4" | "mkv" | "avi" | "mov" | "webm" | "m4v" | "wmv" | "mpg" | "mpeg" | "3gp" => {
            FileIconKind::Video
        }
        "xls" | "xlsx" | "csv" | "ods" | "tsv" => FileIconKind::Spreadsheet,
        "txt" | "md" | "markdown" | "doc" | "docx" | "pdf" | "ppt" | "pptx" | "rtf" | "odt"
        | "epub" | "tex" => FileIconKind::Document,
        "exe" | "dll" | "msi" | "app" | "apk" => FileIconKind::Application,
        "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "rs" | "c" | "h" | "cc" | "cpp" | "hpp"
        | "hh" | "go" | "py" | "pyw" | "java" | "kt" | "kts" | "cs" | "php" | "rb" | "swift"
        | "sh" | "bash" | "zsh" | "fish" | "ps1" | "bat" | "cmd" | "lua" | "pl" | "sql"
        | "graphql" | "gql" | "proto" | "html" | "htm" | "css" | "scss" | "sass" | "less"
        | "vue" | "svelte" | "xml" | "json" | "jsonc" | "ndjson" | "yml" | "yaml" | "toml"
        | "ini" | "cfg" | "conf" | "env" | "gradle" | "lock" => FileIconKind::Code,
        _ => FileIconKind::Generic,
    }
}

/// Цвет плитки-иконки по расширению (как в референсе: JS — жёлтая, JSON — красная…).
pub fn badge_color(path: &str, is_dir: bool) -> u32 {
    if is_dir {
        return 0x4FA3FF;
    }
    let Some(ext) = ext_str(path) else {
        return 0x7E8DB0;
    };
    // расширения сравниваем без учёта регистра (строчные паттерны)
    let ext = ext.to_ascii_lowercase();
    match ext.as_str() {
        "js" | "mjs" | "cjs" => 0xF7DF1E,
        "ts" | "tsx" | "jsx" => 0x4FA3FF,
        "json" => 0xF97263,
        "md" | "txt" | "doc" | "docx" | "rtf" | "odt" | "pdf" | "xls" | "xlsx" | "ppt" | "pptx" => {
            0x5B9DFF
        }
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "ico" | "bmp" => 0xA78BFA,
        "mp3" | "wav" | "flac" | "ogg" | "mp4" | "mkv" | "avi" | "mov" | "webm" => 0xF472B6,
        "aura" | "zip" | "jar" | "7z" | "rar" | "tar" | "tgz" | "gz" | "xz" | "bz2" | "zst"
        | "cab" | "cpio" | "lzh" => 0xFB923C,
        "exe" | "dll" | "msi" | "bat" | "cmd" | "ps1" => 0x3ADFA0,
        "rs" | "c" | "h" | "cpp" | "hpp" | "go" | "py" | "java" | "kt" | "cs" | "php" | "rb" => {
            0xE06C75
        }
        "html" | "htm" | "css" | "scss" | "vue" => 0x38C8F8,
        "xml" | "yml" | "yaml" | "toml" | "ini" | "cfg" | "conf" => 0x94A3B8,
        _ => 0x8291B5,
    }
}

#[cfg(test)]
mod tests {
    use super::{file_icon_kind, FileIconKind};

    #[test]
    fn categorizes_common_file_icons_case_insensitively() {
        assert_eq!(file_icon_kind(r"C:\media\Poster.PNG"), FileIconKind::Image);
        assert_eq!(file_icon_kind("notes.md"), FileIconKind::Document);
        assert_eq!(file_icon_kind("table.xlsx"), FileIconKind::Spreadsheet);
        assert_eq!(file_icon_kind("music.flac"), FileIconKind::Audio);
        assert_eq!(file_icon_kind("movie.mkv"), FileIconKind::Video);
        assert_eq!(file_icon_kind("main.rs"), FileIconKind::Code);
        assert_eq!(file_icon_kind("AuraArc.exe"), FileIconKind::Application);
    }

    #[test]
    fn recognizes_archive_extensions_and_defaults_cleanly() {
        assert_eq!(file_icon_kind("backup.tar.zst"), FileIconKind::Archive);
        assert_eq!(file_icon_kind("project.aura"), FileIconKind::Archive);
        assert_eq!(file_icon_kind(".gitignore"), FileIconKind::Generic);
        assert_eq!(file_icon_kind("README"), FileIconKind::Generic);
    }
}
