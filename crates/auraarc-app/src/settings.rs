//! Настройки AuraArc: JSON-файл в %APPDATA%/AuraArc/settings.json.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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
    /// Последние открытые архивы (не более 6).
    pub recent: Vec<String>,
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
            recent: Vec::new(),
            kem_keyfile: None,
            kem_keys: Vec::new(),
            kem_archive_keys: std::collections::HashMap::new(),
            kem_key_labels: std::collections::HashMap::new(),
        }
    }
}

/// Раунд 58 (49): каталог-контейнер ключей ML-KEM — защищённое хранилище
/// (файлы с ограниченным DACL из save_pair_file).
pub fn kem_keys_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            settings_path()
                .parent()
                .unwrap_or(Path::new("."))
                .to_path_buf()
        });
    let dir = base.join("AuraArc").join("keys");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn settings_path() -> PathBuf {
    let base = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    base.join("AuraArc").join("settings.json")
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
            let _ = std::fs::write(&path, json);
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
