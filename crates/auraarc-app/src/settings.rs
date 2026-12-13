//! Настройки AuraArc: JSON-файл в %APPDATA%/AuraArc/settings.json.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Settings {
    /// Использовать тёмную тему (по умолчанию — светлая).
    pub dark_theme: bool,
    /// Формат по умолчанию: "7z" | "zip".
    pub default_format: String,
    /// Уровень сжатия 0..9 по умолчанию.
    pub default_level: u32,
    /// Каталог сохранения архивов по умолчанию.
    pub save_dir: Option<String>,
    /// Спрашивать подтверждение при перезаписи при извлечении.
    pub confirm_overwrite: bool,
    /// Извлекать выделенные записи с сохранением полных путей
    /// (иначе файлы кладутся в корень каталога, без структуры).
    #[serde(default)]
    pub extract_full_paths: bool,
    /// Обычный SFX — только распаковка (без шагов установки).
    #[serde(default)]
    pub plain_sfx: bool,
    /// Раунд 58 (54), аудит K-18: чекбокс «Шифрование ML-KEM» на странице
    /// «Создать» сохраняется между сеансами.
    #[serde(default)]
    pub create_ml_kem: bool,
    /// Раунд 58 (54), аудит K-15: бэкапы перезаписанных файлов при
    /// извлечении (x.bak) — можно отключить.
    #[serde(default = "default_true")]
    pub overwrite_backups: bool,
    /// Раунд 58 (56), UX-4: не требовать мастер-пароль при запуске
    /// (хранилище пересохраняется с пустым паролем).
    #[serde(default)]
    pub keystore_no_ask: bool,
    /// SFX-модуль карточек установщика: "glass" | "classic".
    #[serde(default = "default_sfx_module")]
    pub sfx_module: String,
    /// Раунд 59 (10.8): язык интерфейса — "" (авто по локали) | "ru" | "en".
    #[serde(default)]
    pub language: String,
    /// Раунд 59 (10.4a): пользовательские шаблоны каталога установки SFX —
    /// дополняют встроенные пресеты в выпадающем списке конструктора.
    #[serde(default)]
    pub sfx_path_templates: Vec<String>,
    /// Последние открытые архивы (не более 6).
    pub recent: Vec<String>,
    /// Вид «Обзора»: колонка сортировки ("name"|"size"|"packed"|"date").
    #[serde(default = "default_browse_sort")]
    pub browse_sort_key: String,
    /// Вид «Обзора»: направление сортировки (true — по возрастанию).
    #[serde(default = "default_true")]
    pub browse_sort_asc: bool,
    /// Вид «Обзора»: категория фильтра ("all"|"dirs"|"docs"|"media"|"archives").
    #[serde(default = "default_browse_filter")]
    pub browse_filter: String,
    /// Вид «Обзора»: поиск по всему архиву по умолчанию для новых архивов
    /// (отсутствие поля в старом settings.json = глобальный поиск).
    #[serde(default = "default_true")]
    pub browse_search_global: bool,
    /// Раунд 58 (39): путь к файлу ключа ML-KEM (.key от save_pair_file);
    /// нужен для распаковки/добавления в KEM-архивы из GUI.
    /// Раунд 58 (72): vault — единственный источник НА ДИСКЕ; поля ниже
    /// НЕ сериализуются (plaintext-зеркало в settings.json удалено) и
    /// служат только рантайм-кэшем, заполняемым из хранилища при
    /// разблокировке. Десериализация оставлена: старый settings.json
    /// однократно мигрирует в vault при настройке мастер-пароля.
    #[serde(default, skip_serializing)]
    pub kem_keyfile: Option<String>,
    /// Раунд 58 (49): контейнер ключей — все .key, добавленные в
    /// приложение (свои и чужие). Файлы хранятся с защищённым DACL
    /// (save_pair_file); активный — kem_keyfile.
    #[serde(default, skip_serializing)]
    pub kem_keys: Vec<String>,
    /// Раунд 58 (49): память «архив → ключ»: нормализованный путь архива
    /// → путь файла ключа; подставляется автоматически при операциях.
    /// Раунд 58 (50): ключ «uid:<hex>» — привязка по uid архива (переживает
    /// перенос/переименование файла), ключ-путь — для старых архивов.
    #[serde(default, skip_serializing)]
    pub kem_archive_keys: std::collections::HashMap<String, String>,
    /// Раунд 58 (50): человекочитаемые имена ключей (карточки):
    /// путь файла ключа → имя («ООО «Аура»», «ИП Сидоров»).
    #[serde(default, skip_serializing)]
    pub kem_key_labels: std::collections::HashMap<String, String>,
}

fn default_true() -> bool {
    true
}

fn default_browse_sort() -> String {
    "name".into()
}

fn default_browse_filter() -> String {
    "all".into()
}

fn default_sfx_module() -> String {
    "glass".into()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dark_theme: false,
            default_format: "7z".into(),
            default_level: 5,
            save_dir: None,
            confirm_overwrite: true,
            extract_full_paths: false,
            plain_sfx: false,
            create_ml_kem: false,
            overwrite_backups: true,
            keystore_no_ask: false,
            sfx_module: "glass".into(),
            language: String::new(),
            sfx_path_templates: Vec::new(),
            recent: Vec::new(),
            browse_sort_key: "name".into(),
            browse_sort_asc: true,
            browse_filter: "all".into(),
            browse_search_global: true,
            kem_keyfile: None,
            kem_keys: Vec::new(),
            kem_archive_keys: std::collections::HashMap::new(),
            kem_key_labels: std::collections::HashMap::new(),
        }
    }
}

/// Базовый каталог конфигурации приложения (без суффикса AuraArc):
/// Windows — %APPDATA%, остальные — $XDG_CONFIG_HOME или ~/.config.
pub(crate) fn app_config_dir() -> PathBuf {
    if let Ok(v) = std::env::var("APPDATA") {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    if let Ok(v) = std::env::var("XDG_CONFIG_HOME") {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".config");
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Каталог приложения AuraArc внутри базового каталога конфигурации.
pub(crate) fn app_dir() -> PathBuf {
    app_config_dir().join("AuraArc")
}

/// Раунд 58 (49): каталог-контейнер ключей ML-KEM — защищённое хранилище
/// (файлы с ограниченным DACL из save_pair_file).
pub fn kem_keys_dir() -> PathBuf {
    // На Windows ключи исторически лежат в %LOCALAPPDATA%\AuraArc\keys;
    // вне Windows — рядом с настройками (app_config_dir).
    let base = std::env::var("LOCALAPPDATA")
        .ok()
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(app_config_dir);
    let dir = base.join("AuraArc").join("keys");
    let _ = std::fs::create_dir_all(&dir);
    // Аудит 2026-12-13 (В-5): на Unix каталог ключей — только владельцу.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    dir
}

fn settings_path() -> PathBuf {
    app_dir().join("settings.json")
}

impl Settings {
    pub fn load() -> Self {
        let path = settings_path();
        match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice::<Settings>(&bytes) {
                Ok(s) => s,
                Err(_) => {
                    // Раунд 58 (52), аудит K-11: битый settings.json НЕ
                    // должен молча уничтожаться следующим save() — весь
                    // контейнер ключей и привязки были бы потеряны навсегда
                    let bad = path.with_extension("json.bad");
                    let _ = std::fs::copy(&path, &bad);
                    eprintln!(
                        "[settings] не удалось разобрать {} — сохранён как {}",
                        path.display(),
                        bad.display()
                    );
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let path = settings_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_vec_pretty(self) {
            // Атомарное сохранение через временный файл + атомарная замена
            let _ = auraarc_core::disk::atomic_replace_file(&path, &json);
        }
    }

    /// Запомнить открытый архив (без дубликатов, не более 6).
    pub fn push_recent(&mut self, path: &std::path::Path) {
        let s = path.to_string_lossy().to_string();
        self.recent.retain(|p| p != &s);
        self.recent.insert(0, s);
        self.recent.truncate(6);
        self.save();
    }

    /// Удалить недоступный архив из списка недавних (битые записи не должны
    /// оставаться навсегда — аудит «Главная»): вызывается при ошибке открытия.
    pub fn remove_recent(&mut self, path: &std::path::Path) {
        let s = path.to_string_lossy().to_string();
        if self.recent.iter().any(|p| p == &s) {
            self.recent.retain(|p| p != &s);
            self.save();
        }
    }
}
