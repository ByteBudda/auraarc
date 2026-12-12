//! Общая часть выборочного извлечения ([`ToteExtractor::perform_selected`])
//! для zip и tar: действие по записи, проверка опасных имён и каталог,
//! в который разрешено писать.

use std::path::Path;

use crate::extractor::safe_fs::SafeDir;
use crate::extractor::{EntryAction, EntrySelection, normalize_entry_name, safe_relative};
use crate::{Error, Result};

/// Действие по записи архива: опасные имена отвергаются ДО чтения данных
/// (даже если они не выбраны — вызывающая ветка ведёт себя так же), а
/// остальные берутся из выбора.
pub(super) fn decide(name: &str, selection: &EntrySelection) -> EntryAction {
    if is_unsafe_name(name) {
        return EntryAction::Unsafe;
    }
    if selection.contains(name) {
        EntryAction::Extract
    } else {
        EntryAction::Skip
    }
}

/// Имена, которые ветки извлечения отвергают или схлопывают (traversal,
/// абсолютный путь, буква диска). Такие записи нельзя извлекать выборочно:
/// результат не совпадёт с архивом.
///
/// Проверка намеренно совпадает с [`safe_relative`], чтобы выборочное
/// извлечение не отвергало запись, которую полное извлечение примет.
/// Зарезервированные имена Windows (CON, NUL, «имя.») здесь не проверяются:
/// их фильтрует вызывающий слой (staging → SafeDir).
pub(super) fn is_unsafe_name(name: &str) -> bool {
    let normalized = normalize_entry_name(name);
    let has_drive = has_drive_prefix(&normalized);
    let has_parent = normalized.split('/').any(|part| part == "..");
    has_drive || has_parent || safe_relative(&normalized).is_none()
}

fn has_drive_prefix(normalized: &str) -> bool {
    let bytes = normalized.as_bytes();
    bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic()
}

/// Ошибка «запись с опасным именем»; ветки извлечения такие записи молча
/// пропускают, выборочное извлечение — нет.
pub(super) fn unsafe_entry(name: &str) -> Error {
    Error::Extractor(format!("{name}: unsafe entry name"))
}

/// Ошибка «запись с таким именем есть в архиве дважды»: обе записи пишутся
/// в один файл, поэтому выборочно их не разнести.
pub(super) fn duplicate_entry(name: &str) -> Error {
    Error::Extractor(format!("{name}: duplicate entry name in archive"))
}

/// Каталог назначения выборочного извлечения (проверки symlink/reparse —
/// внутри [`SafeDir::open`]).
pub(super) fn open_root(base: &Path) -> Result<SafeDir> {
    SafeDir::open(base).map_err(Error::IO)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_names_are_rejected() {
        for name in [
            "../evil.txt",
            "a/../../evil.txt",
            "C:/evil.txt",
            "c:evil.txt",
            "docs/../evil.txt",
            "/",
        ] {
            assert!(is_unsafe_name(name), "{name} должно быть отвергнуто");
        }
        for name in [
            "a.txt",
            "docs/",
            "docs/a.txt",
            "./a.txt",
            "Документы/отчёт.pdf",
        ] {
            assert!(!is_unsafe_name(name), "{name} должно быть безопасным");
        }
    }

    #[test]
    fn decision_prefers_unsafe_over_selection() {
        let mut selection = EntrySelection::new();
        selection.insert("../evil.txt");
        assert_eq!(decide("../evil.txt", &selection), EntryAction::Unsafe);
        assert_eq!(decide("a.txt", &selection), EntryAction::Skip);
        selection.insert("a.txt");
        assert_eq!(decide("a.txt", &selection), EntryAction::Extract);
        assert_eq!(decide("./a.txt", &selection), EntryAction::Extract);
    }
}
