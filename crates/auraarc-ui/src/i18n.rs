//! Раунд 59 (10.8, фаза 1): мультиязычность вместо хардкода текста.
//!
//! Минимальный каркас без внешних словарей: `Lang { Ru, En }`, глобальное
//! текущее значение процесса, автоопределение по окружению и таблица
//! `tr(key)` пар ru/en. Ключи — строковые литералы в местах вызова.
//! Полнота таблицы проверяется тестом (каждый ключ непуст на обоих языках).
//! Дальнейшие фазы (10.8): перевод остальных страниц приложения, затем
//! текстов ошибок/прогресса стабов.

use std::sync::atomic::{AtomicU8, Ordering};

/// Поддерживаемые языки интерфейса.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lang {
    /// Русский (исторический основной язык строк интерфейса).
    #[default]
    Ru,
    English,
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Установить текущий язык процесса.
pub fn set_lang(lang: Lang) {
    CURRENT.store(if lang == Lang::English { 1 } else { 0 }, Ordering::Relaxed);
}

/// Текущий язык процесса.
pub fn current_lang() -> Lang {
    if CURRENT.load(Ordering::Relaxed) == 1 {
        Lang::English
    } else {
        Lang::Ru
    }
}

/// Код текущего языка («ru» | «en») — для конфигов (SfxConfig.language).
pub fn lang_code() -> &'static str {
    match current_lang() {
        Lang::Ru => "ru",
        Lang::English => "en",
    }
}

/// Автоопределение по окружению: `AURAARC_LANG` (en/ru) имеет приоритет,
/// иначе `LANG`/`LC_ALL` с префиксом «en» → English, всё прочее → Ru.
pub fn detect_lang() -> Lang {
    if let Ok(v) = std::env::var("AURAARC_LANG") {
        match v.trim().to_ascii_lowercase().as_str() {
            "en" | "english" => return Lang::English,
            "ru" | "russian" => return Lang::Ru,
            _ => {}
        }
    }
    for var in ["LC_ALL", "LANG"] {
        if let Ok(v) = std::env::var(var) {
            if v.trim().to_ascii_lowercase().starts_with("en") {
                return Lang::English;
            }
        }
    }
    Lang::Ru
}

/// Язык по настройке пользователя: «ru»/«en» — явно, всё прочее — авто.
pub fn resolve_lang(setting: &str) -> Lang {
    match setting.trim().to_ascii_lowercase().as_str() {
        "en" => Lang::English,
        "ru" => Lang::Ru,
        _ => detect_lang(),
    }
}

/// Все ключи таблицы (для теста полноты).
pub const KEYS: &[&str] = &[
    // Кнопки карточек стаба.
    "btn_yes",
    "btn_no",
    "btn_cancel",
    "btn_cancelling",
    "btn_ok",
    "btn_accept",
    "btn_decline",
    "btn_done",
    "btn_continue",
    "btn_browse",
    // Конструктор SFX: источник и размещение payload.
    "sfx_source_files",
    "sfx_source_aura",
    "sfx_payload_placement",
    "sfx_place_embedded",
    "sfx_place_external",
    "sfx_pick_aura",
    "sfx_aura_none",
    "sfx_aura_hint",
    // Конструктор SFX: многотомность.
    "sfx_multivolume",
    "sfx_volume_size",
    "sfx_vol_cd",
    "sfx_vol_fat32",
    "sfx_vol_hint",
    // Конструктор SFX: шаблоны путей.
    "sfx_path_template",
    "sfx_path_template_placeholder",
    "sfx_path_template_save",
    // Настройки: ассоциации и язык.
    "assoc_select_all",
    "assoc_clear_all",
    "settings_language",
    "lang_auto",
    "lang_ru",
    "lang_en",
];

/// Перевод по ключу на текущем языке; неизвестный ключ возвращается как есть
/// (ключи — литералы, ошибка видна сразу).
pub fn tr(key: &'static str) -> &'static str {
    match current_lang() {
        Lang::Ru => tr_ru(key),
        Lang::English => tr_en(key),
    }
}

fn tr_ru(key: &'static str) -> &'static str {
    match key {
        "btn_yes" => "Да",
        "btn_no" => "Нет",
        "btn_cancel" => "Отмена",
        "btn_cancelling" => "Отмена…",
        "btn_ok" => "OK",
        "btn_accept" => "Принимаю",
        "btn_decline" => "Отклоняю",
        "btn_done" => "Готово",
        "btn_continue" => "Продолжить",
        "btn_browse" => "Обзор…",
        "sfx_source_files" => "Файлы и папки",
        "sfx_source_aura" => "Готовый .aura",
        "sfx_payload_placement" => "Размещение payload:",
        "sfx_place_embedded" => "Вшить в установщик",
        "sfx_place_external" => "Внешний payload рядом",
        "sfx_pick_aura" => "Выбрать .aura…",
        "sfx_aura_none" => "Файл .aura не выбран",
        "sfx_aura_hint" => {
            "Готовый архив вшивается без перепаковки. Для многотомного укажите любой том — остальные найдутся рядом."
        }
        "sfx_multivolume" => "Многотомный установщик",
        "sfx_volume_size" => "Размер тома, МиБ:",
        "sfx_vol_cd" => "CD · 700",
        "sfx_vol_fat32" => "FAT32 · 4000",
        "sfx_vol_hint" => {
            "Многотомник: первый том — в установщике, остальные лежат файлами рядом. При внешнем размещении рядом лежат все тома."
        }
        "sfx_path_template" => "Шаблон каталога:",
        "sfx_path_template_placeholder" => "Выбрать каталог…",
        "sfx_path_template_save" => "+ Шаблон из текущего пути",
        "assoc_select_all" => "Выбрать все",
        "assoc_clear_all" => "Снять все",
        "settings_language" => "Язык интерфейса",
        "lang_auto" => "Авто",
        "lang_ru" => "Русский",
        "lang_en" => "English",
        other => other,
    }
}

fn tr_en(key: &'static str) -> &'static str {
    match key {
        "btn_yes" => "Yes",
        "btn_no" => "No",
        "btn_cancel" => "Cancel",
        "btn_cancelling" => "Cancelling…",
        "btn_ok" => "OK",
        "btn_accept" => "I accept",
        "btn_decline" => "I decline",
        "btn_done" => "Done",
        "btn_continue" => "Continue",
        "btn_browse" => "Browse…",
        "sfx_source_files" => "Files and folders",
        "sfx_source_aura" => "Ready .aura",
        "sfx_payload_placement" => "Payload placement:",
        "sfx_place_embedded" => "Embed in installer",
        "sfx_place_external" => "External payload beside installer",
        "sfx_pick_aura" => "Pick .aura…",
        "sfx_aura_none" => "No .aura file selected",
        "sfx_aura_hint" => {
            "The ready archive is embedded without recompression. For a multi-volume set point at any volume — the rest are found beside it."
        }
        "sfx_multivolume" => "Multi-volume installer",
        "sfx_volume_size" => "Volume size, MiB:",
        "sfx_vol_cd" => "CD · 700",
        "sfx_vol_fat32" => "FAT32 · 4000",
        "sfx_vol_hint" => {
            "Multi-volume: the first volume is inside the installer, the rest lie beside it as files. With external placement all volumes lie beside it."
        }
        "sfx_path_template" => "Directory template:",
        "sfx_path_template_placeholder" => "Pick a directory…",
        "sfx_path_template_save" => "+ Template from current path",
        "assoc_select_all" => "Select all",
        "assoc_clear_all" => "Clear all",
        "settings_language" => "Interface language",
        "lang_auto" => "Auto",
        "lang_ru" => "Русский",
        "lang_en" => "English",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Каждый ключ таблицы обязан переводиться на оба языка непусто;
    /// глобальное состояние после теста восстанавливается.
    #[test]
    fn every_key_translated_both_languages() {
        let saved = current_lang();
        for lang in [Lang::Ru, Lang::English] {
            set_lang(lang);
            for key in KEYS {
                let value = tr(key);
                assert!(!value.is_empty(), "пустой перевод {key} для {lang:?}");
                assert_ne!(value, *key, "нет перевода {key} для {lang:?}");
            }
        }
        set_lang(saved);
    }

    #[test]
    fn resolve_lang_explicit_and_auto() {
        assert_eq!(resolve_lang("ru"), Lang::Ru);
        assert_eq!(resolve_lang("en"), Lang::English);
        assert_eq!(resolve_lang("EN"), Lang::English);
        // пустое/неизвестное — авто (в тестовом окружении без LANG это Ru)
        assert_eq!(resolve_lang(""), detect_lang());
        assert_eq!(resolve_lang("xx"), detect_lang());
    }
}
