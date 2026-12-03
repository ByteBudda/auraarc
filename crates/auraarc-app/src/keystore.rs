//! Раунд 58 (56), UX-4/UX-7: зашифрованное хранилище ключей и паролей
//! («bitwarden для архивов»).
//!
//! Файл `keystore.vault` в каталоге настроек (APPDATA/AuraArc) —
//! ChaCha20-Poly1305 поверх JSON-сериализации `VaultData` (auraarc-core
//! `vault::Vault`), ключ — KDF(master_password, salt). Пока хранилище
//! заблокировано, приватные ключи и сохранённые пароли недоступны:
//! архивы ML-KEM не открываются, менеджер показывает оверлей разблокировки.

use auraarc_core::vault::Vault;
use std::path::PathBuf;

/// Путь файла хранилища.
pub fn vault_path() -> PathBuf {
    let base = std::env::var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        });
    base.join("AuraArc").join("keystore.vault")
}

/// Есть ли файл хранилища (создавался ли мастер-пароль).
pub fn vault_exists() -> bool {
    vault_path().exists()
}

/// Сохранить хранилище под мастер-паролем (атомарно, tmp→fsync→rename).
pub fn save(vault: &Vault, password: &str) -> Result<(), String> {
    let path = vault_path();
    vault.save_to_file(&path, password)
}

/// Загрузить хранилище (расшифровать) под мастер-паролем.
pub fn load(password: &str) -> Result<Vault, String> {
    let (vault, _header) = Vault::load_from_file(&vault_path(), password)?;
    Ok(vault)
}

// Раунд 58 (57): в CLI-процессе хранилище расшифровывается один раз
// (cli_saved_kem_key) и переиспользуется (cli_saved_password) — второй
// Argon2-вывод не нужен.
static CLI_VAULT: std::sync::Mutex<Option<Vault>> = std::sync::Mutex::new(None);

pub fn cache_cli_vault(vault: Vault) {
    if let Ok(mut slot) = CLI_VAULT.lock() {
        *slot = Some(vault);
    }
}

pub fn cached_cli_vault() -> Option<Vault> {
    CLI_VAULT.lock().ok().and_then(|s| s.clone())
}
