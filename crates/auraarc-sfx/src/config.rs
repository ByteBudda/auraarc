//! Разбор конфигурации AuraArc Install (UTF-8, Key="Value").
//!
//! Логика разбора единая с сериализацией и живёт в `core::sfx`
//! (`SfxConfig::parse`) — заглушка только преобразует типы.

use auraarc_core::sfx::{self, CFG_BEGIN, CFG_END};
use base64::Engine;

#[derive(Clone, Debug, Default)]
pub struct SfxSetup {
    pub title: String,
    pub begin_prompt: String,
    pub extract_title: String,
    pub install_path: String,
    pub run_programs: Vec<String>,
    pub run_wait: bool,
    // Раунд 57:ShortcutSpec с полем icon (раньше — кортеж loc/name/target/args)
    pub shortcuts: Vec<sfx::ShortcutSpec>,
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
    /// Раунд 57: иконка окон установщика (байты PNG или .ico, декодировано
    /// из base64; пусто — системная иконка).
    pub icon_bytes: Vec<u8>,
    /// Текст README (показывается после установки).
    pub readme: String,
    /// Текст лицензии (карточка перед установкой).
    pub license: String,
    /// Раунд 56: пароль payload (подсказка; "" — не требуется, "1" —
    /// стандартный текст вопроса).
    pub password_hint: String,
    /// Раунд 56: лицензионные ключи (BLAKE3-хэши, lowercase hex).
    pub license_keys: Vec<String>,
    /// Раунд 59 (10.8): язык карточек («ru»|«en»); "" — авто по локали.
    pub language: String,
    /// Раунд 67 (10.7): записи в реестр Windows.
    pub registry: Vec<sfx::RegistrySpec>,
    /// Раунд 59 (10.5): размещение payload (имена/размеры/хэши срезов) —
    /// зеркало SfxConfig для сборки payload в main (`assemble_sfx_payload`
    /// работает напрямую с SfxConfig, поля нужны полноте представления).
    pub payload_file: String,
    pub volume_files: Vec<String>,
    pub volume_size: u64,
    pub payload_total: u64,
    pub volume_hashes: Vec<String>,
    pub volume_lens: Vec<u64>,
    /// Раунд 66 (10.6): создавать ли деинсталлятор.
    pub uninstall: bool,
    /// Раунд 66 (10.6): имя uninstall.exe.
    pub uninstall_name: String,
}

impl From<sfx::SfxConfig> for SfxSetup {
    fn from(c: sfx::SfxConfig) -> Self {
        // Раунд 58 (44): аудит S-7 — битый base64 не глотается молча:
        // диагностика на stderr (видна в silent-логе/консоли), ресурс
        // пропускается (пустое значение — системная иконка/без фона)
        let decode_res = |field: &str, s: &str| -> Vec<u8> {
            base64::engine::general_purpose::STANDARD
                .decode(s.trim())
                .unwrap_or_else(|e| {
                    eprintln!("AuraArcSfx: битая base64 в поле {field}: {e}");
                    Vec::new()
                })
        };
        let image_bmp = if c.image.is_empty() {
            Vec::new()
        } else {
            decode_res("image", &c.image)
        };
        // раунд 57: иконка окон (base64 PNG/ICO → байты)
        let icon_bytes = if c.icon.is_empty() {
            Vec::new()
        } else {
            decode_res("icon", &c.icon)
        };
        Self {
            title: c.title,
            begin_prompt: c.begin_prompt,
            extract_title: c.extract_title,
            install_path: c.install_path,
            run_programs: c.run_programs,
            run_wait: c.run_wait,
            shortcuts: c.shortcuts,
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
            icon_bytes,
            readme: c.readme,
            license: c.license,
            password_hint: c.password_hint,
            license_keys: c.license_keys,
            language: c.language,
            registry: c.registry,
            payload_file: c.payload_file,
            volume_files: c.volume_files,
            volume_size: c.volume_size,
            payload_total: c.payload_total,
            volume_hashes: c.volume_hashes,
            volume_lens: c.volume_lens,
            uninstall: c.uninstall,
            uninstall_name: c.uninstall_name,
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
