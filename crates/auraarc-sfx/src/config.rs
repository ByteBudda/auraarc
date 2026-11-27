//! Разбор конфигурации AuraArc Install (UTF-8, Key="Value").
//!
//! Логика разбора единая с сериализацией и живёт в `core::sfx`
//! (`SfxConfig::parse`) — заглушка только преобразует типы.

use base64::Engine;
use auraarc_core::sfx::{self, CFG_BEGIN, CFG_END};

#[derive(Clone, Debug, Default)]
pub struct SfxSetup {
    pub title: String,
    pub begin_prompt: String,
    pub extract_title: String,
    pub install_path: String,
    pub run_programs: Vec<String>,
    pub run_wait: bool,
    pub shortcuts: Vec<(String, String, String, String)>, // loc, name, target, args
    pub finish_message: String,
    pub auto_start: bool,
    pub silent: bool,
    pub overwrite: u32,
    pub delete_temp: bool,
    pub elevation: bool,
    pub progress: bool,
    /// Раунд 55: тема установщика (светлая/тёмная) из конфига.
    /// Модуль ("glass"/"classic") больше не управляет темой.
    #[allow(dead_code)]
    pub module: String,
    pub light: bool,
    /// Фоновая картинка карточки (BMP, 32bpp, декодировано из base64).
    pub image_bmp: Vec<u8>,
    /// Текст README (показывается после установки).
    pub readme: String,
    /// Текст лицензии (карточка перед установкой).
    pub license: String,
    /// Раунд 56: пароль payload (подсказка; "" — не требуется, "1" —
    /// стандартный текст вопроса).
    pub password_hint: String,
    /// Раунд 56: лицензионные ключи (BLAKE3-хэши, lowercase hex).
    pub license_keys: Vec<String>,
}

impl From<sfx::SfxConfig> for SfxSetup {
    fn from(c: sfx::SfxConfig) -> Self {
        let image_bmp = if c.image.is_empty() {
            Vec::new()
        } else {
            base64::engine::general_purpose::STANDARD
                .decode(c.image.trim())
                .unwrap_or_default()
        };
        Self {
            title: c.title,
            begin_prompt: c.begin_prompt,
            extract_title: c.extract_title,
            install_path: c.install_path,
            run_programs: c.run_programs,
            run_wait: c.run_wait,
            shortcuts: c
                .shortcuts
                .into_iter()
                .map(|s| (s.loc, s.name, s.target, s.args))
                .collect(),
            finish_message: c.finish_message,
            auto_start: c.auto_start,
            silent: c.silent,
            overwrite: c.overwrite,
            delete_temp: c.delete_temp,
            elevation: c.elevation,
            progress: c.progress,
            module: c.module,
            light: c.light,
            image_bmp,
            readme: c.readme,
            license: c.license,
            password_hint: c.password_hint,
            license_keys: c.license_keys,
        }
    }
}

/// Извлечь текстовый блок конфигурации из байтов установщика
/// (альтернатива разбору трейлера, полезна для отладки).
#[allow(dead_code)]
pub fn find_config_block(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let start = text.find(CFG_BEGIN)? + CFG_BEGIN.len();
    let end = text[start..].find(CFG_END)? + start;
    Some(text[start..end].to_string())
}

/// Разобрать блок конфигурации.
pub fn parse(block: &str) -> SfxSetup {
    sfx::SfxConfig::parse(block).into()
}
