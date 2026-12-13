//! Encrypted ML-KEM-768 Key & Password Vault manager for Android.
//!
//! Wraps `auraarc_core::vault` (Argon2id + ChaCha20-Poly1305 AEAD, AAD-bound
//! header, atomic persistence, Zeroizing private keys) and `auraarc_core::kem`
//! (FIPS 203 ML-KEM-768).

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use auraarc_core::archives::AuraAuth;
use auraarc_core::kem::{
    self, MlKemPublicKey, MlKemSecretKey, MLKEM768_EK_LEN, MLKEM768_SEED_LEN,
};
use auraarc_core::vault::{
    make_keypair_entry, make_public_entry, KeyEntry, KeyRole, Vault,
};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

struct VaultSession {
    path: PathBuf,
    master_password: Zeroizing<String>,
    vault: Vault,
}

static VAULT_STATE: OnceLock<Mutex<Option<VaultSession>>> = OnceLock::new();

fn state() -> &'static Mutex<Option<VaultSession>> {
    VAULT_STATE.get_or_init(|| Mutex::new(None))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(unix)]
fn restrict_unix_0600(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_unix_0600(_path: &Path) {}

fn save_session(session: &VaultSession) -> Result<(), String> {
    if let Some(parent) = session.path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir vault dir: {e}"))?;
    }
    session
        .vault
        .save_to_file(&session.path, session.master_password.as_str())?;
    restrict_unix_0600(&session.path);
    Ok(())
}

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct VaultStatusDto {
    pub exists: bool,
    pub unlocked: bool,
    pub path: String,
    pub key_count: usize,
    pub binding_count: usize,
    pub password_count: usize,
    pub default_fingerprint: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct KeyCardDto {
    pub id: String,
    pub label: String,
    pub fingerprint: String,
    pub param_set: String,
    pub role: String,
    pub has_private: bool,
    pub created_at: u64,
    pub last_used_at: u64,
    pub is_default: bool,
    pub notes: String,
    pub binding_count: usize,
    pub public_key_b64: String,
}

#[derive(Debug, Serialize)]
pub struct ArchiveBindingDto {
    pub archive_uid: String,
    pub last_known_path: String,
    pub key_fingerprint: String,
    pub key_label: Option<String>,
    pub updated_at: u64,
}

#[derive(Debug, Serialize)]
pub struct SavedPasswordDto {
    pub index: usize,
    pub archive_id: String,
    pub last_known_path: String,
    pub updated_at: u64,
    pub password_preview_len: usize,
}

#[derive(Debug, Serialize)]
pub struct ExportedPublicKeyDto {
    pub fingerprint: String,
    pub label: String,
    pub public_key_b64: String,
    pub output_path: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct VaultPathReq {
    pub vault_path: String,
}

#[derive(Debug, Deserialize)]
pub struct VaultPasswordReq {
    pub vault_path: String,
    pub master_password: String,
}

#[derive(Debug, Deserialize)]
pub struct ChangeMasterPasswordReq {
    pub new_password: String,
}

#[derive(Debug, Deserialize)]
pub struct GenerateKeypairReq {
    pub label: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub set_default: bool,
}

#[derive(Debug, Deserialize)]
pub struct ImportKeyFileReq {
    pub path: String,
    pub label: String,
    #[serde(default)]
    pub set_default: bool,
}

#[derive(Debug, Deserialize)]
pub struct ImportPublicKeyB64Req {
    pub label: String,
    pub public_key_b64: String,
    #[serde(default)]
    pub notes: String,
}

#[derive(Debug, Deserialize)]
pub struct FingerprintReq {
    pub fingerprint: String,
}

#[derive(Debug, Deserialize)]
pub struct ExportKeyReq {
    pub fingerprint: String,
    pub output_path: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct BindArchiveReq {
    pub archive_path: String,
    pub key_fingerprint: String,
}

#[derive(Debug, Deserialize)]
pub struct RememberPasswordReq {
    pub archive_path: String,
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct RemovePasswordReq {
    pub index: usize,
}

fn role_str(role: KeyRole) -> &'static str {
    match role {
        KeyRole::Keypair => "keypair",
        KeyRole::PublicOnly => "public_only",
        KeyRole::PrivateOnly => "private_only",
    }
}

fn entry_to_dto(entry: &KeyEntry, vault: &Vault) -> KeyCardDto {
    KeyCardDto {
        id: entry.id.clone(),
        label: entry.label.clone(),
        fingerprint: entry.fingerprint.clone(),
        param_set: entry.param_set.clone(),
        role: role_str(entry.role).to_string(),
        has_private: entry.private_key.is_some(),
        created_at: entry.created_at,
        last_used_at: entry.last_used_at,
        is_default: entry.is_default,
        notes: entry.notes.clone(),
        binding_count: vault.bindings_using(&entry.fingerprint).len(),
        public_key_b64: base64::engine::general_purpose::STANDARD.encode(&entry.public_key),
    }
}

// ---------------------------------------------------------------------------
// Public Vault Operations
// ---------------------------------------------------------------------------

pub fn vault_status(vault_path: &str) -> Result<VaultStatusDto, String> {
    let path = Path::new(vault_path);
    let exists = path.exists() && Vault::read_header(path).is_ok();
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref sess) = *guard {
        if sess.path == path {
            return Ok(VaultStatusDto {
                exists: true,
                unlocked: true,
                path: vault_path.to_string(),
                key_count: sess.vault.data.entries.len(),
                binding_count: sess.vault.data.bindings.len(),
                password_count: sess.vault.data.passwords.len(),
                default_fingerprint: sess.vault.default_fingerprint().map(str::to_string),
            });
        }
    }
    Ok(VaultStatusDto {
        exists,
        unlocked: false,
        path: vault_path.to_string(),
        key_count: 0,
        binding_count: 0,
        password_count: 0,
        default_fingerprint: None,
    })
}

pub fn vault_create(vault_path: &str, master_password: &str) -> Result<VaultStatusDto, String> {
    let path = PathBuf::from(vault_path);
    let vault = Vault::new();
    let session = VaultSession {
        path: path.clone(),
        master_password: Zeroizing::new(master_password.to_string()),
        vault,
    };
    save_session(&session)?;
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(session);
    drop(guard);
    vault_status(vault_path)
}

pub fn vault_unlock(vault_path: &str, master_password: &str) -> Result<VaultStatusDto, String> {
    let path = PathBuf::from(vault_path);
    let (vault, _hdr) = Vault::load_from_file(&path, master_password)?;
    let session = VaultSession {
        path,
        master_password: Zeroizing::new(master_password.to_string()),
        vault,
    };
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(session);
    drop(guard);
    vault_status(vault_path)
}

pub fn vault_lock() -> Result<bool, String> {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let was_unlocked = guard.is_some();
    *guard = None;
    Ok(was_unlocked)
}

pub fn vault_change_master_password(new_password: &str) -> Result<bool, String> {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_mut()
        .ok_or_else(|| "Хранилище ключей заблокировано".to_string())?;
    sess.master_password = Zeroizing::new(new_password.to_string());
    save_session(sess)?;
    Ok(true)
}

pub fn vault_list_keys() -> Result<Vec<KeyCardDto>, String> {
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_ref()
        .ok_or_else(|| "Хранилище ключей заблокировано".to_string())?;
    Ok(sess
        .vault
        .data
        .entries
        .iter()
        .map(|e| entry_to_dto(e, &sess.vault))
        .collect())
}

pub fn vault_generate_keypair(req: GenerateKeypairReq) -> Result<KeyCardDto, String> {
    let label = req.label.trim();
    if label.is_empty() {
        return Err("Введите имя для ключевой пары".into());
    }
    let (sk, pk) = kem::generate_pair()?;
    let now = now_unix();
    let mut entry = make_keypair_entry(label, &sk, &pk, now, req.set_default)?;
    entry.notes = req.notes.trim().to_string();
    let fp = entry.fingerprint.clone();

    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_mut()
        .ok_or_else(|| "Хранилище ключей заблокировано".to_string())?;
    sess.vault.upsert_entry(entry, now);
    save_session(sess)?;
    let stored = sess
        .vault
        .by_fingerprint(&fp)
        .ok_or_else(|| "Не удалось прочитать созданный ключ".to_string())?;
    Ok(entry_to_dto(stored, &sess.vault))
}

pub fn vault_import_key_file(req: ImportKeyFileReq) -> Result<KeyCardDto, String> {
    let path = Path::new(&req.path);
    let now = now_unix();
    let label = if req.label.trim().is_empty() {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Импортированный ключ")
            .to_string()
    } else {
        req.label.trim().to_string()
    };

    // Try AuraArc ML-KEM-768 .key pair first, then raw 1184-byte .pub
    let mut entry = match kem::load_pair_file(path) {
        Ok((sk, pk)) => make_keypair_entry(&label, &sk, &pk, now, req.set_default)?,
        Err(_) => {
            let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let pk_bytes: [u8; MLKEM768_EK_LEN] = if bytes.len() == MLKEM768_EK_LEN {
                bytes
                    .try_into()
                    .map_err(|_| "Некорректный размер публичного ключа ML-KEM-768")?
            } else {
                // Also support base64-encoded public key file
                let text = std::str::from_utf8(&bytes)
                    .map_err(|_| "Файл не является ключом ML-KEM-768 (.key или .pub)")?
                    .trim();
                let decoded = base64::engine::general_purpose::STANDARD
                    .decode(text.as_bytes())
                    .map_err(|_| "Файл не является ключом ML-KEM-768 (.key или .pub)")?;
                decoded
                    .try_into()
                    .map_err(|_| "Некорректная длина публичного ключа ML-KEM-768 (нужно 1184 байта)")?
            };
            let pk = MlKemPublicKey::from_bytes(pk_bytes);
            make_public_entry(&label, &pk, now)?
        }
    };
    entry.source_path = req.path.clone();
    let fp = entry.fingerprint.clone();

    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_mut()
        .ok_or_else(|| "Хранилище ключей заблокировано".to_string())?;
    sess.vault.upsert_entry(entry, now);
    save_session(sess)?;
    let stored = sess
        .vault
        .by_fingerprint(&fp)
        .ok_or_else(|| "Ошибка сохранения ключа".to_string())?;
    Ok(entry_to_dto(stored, &sess.vault))
}

pub fn vault_import_public_key_b64(req: ImportPublicKeyB64Req) -> Result<KeyCardDto, String> {
    let label = req.label.trim();
    if label.is_empty() {
        return Err("Введите имя получателя".into());
    }
    let clean: String = req
        .public_key_b64
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(clean.as_bytes())
        .map_err(|e| format!("Некорректный Base64 публичного ключа: {e}"))?;
    let pk_arr: [u8; MLKEM768_EK_LEN] = decoded.try_into().map_err(|v: Vec<u8>| {
        format!(
            "Неверная длина публичного ключа ML-KEM-768: получено {} байт, ожидается {}",
            v.len(),
            MLKEM768_EK_LEN
        )
    })?;
    let pk = MlKemPublicKey::from_bytes(pk_arr);
    let now = now_unix();
    let mut entry = make_public_entry(label, &pk, now)?;
    entry.notes = req.notes.trim().to_string();
    let fp = entry.fingerprint.clone();

    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_mut()
        .ok_or_else(|| "Хранилище ключей заблокировано".to_string())?;
    sess.vault.upsert_entry(entry, now);
    save_session(sess)?;
    let stored = sess
        .vault
        .by_fingerprint(&fp)
        .ok_or_else(|| "Ошибка сохранения публичного ключа".to_string())?;
    Ok(entry_to_dto(stored, &sess.vault))
}

pub fn vault_export_public_key(req: ExportKeyReq) -> Result<ExportedPublicKeyDto, String> {
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_ref()
        .ok_or_else(|| "Хранилище ключей заблокировано".to_string())?;
    let entry = sess
        .vault
        .by_fingerprint(&req.fingerprint)
        .ok_or_else(|| "Ключ с таким отпечатком не найден".to_string())?;
    if let Some(ref out) = req.output_path {
        let p = Path::new(out);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(p, &entry.public_key).map_err(|e| format!("{out}: {e}"))?;
    }
    Ok(ExportedPublicKeyDto {
        fingerprint: entry.fingerprint.clone(),
        label: entry.label.clone(),
        public_key_b64: base64::engine::general_purpose::STANDARD.encode(&entry.public_key),
        output_path: req.output_path,
    })
}

pub fn vault_export_keypair(req: ExportKeyReq) -> Result<String, String> {
    let out = req
        .output_path
        .ok_or_else(|| "Не указан путь для экспорта .key".to_string())?;
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_ref()
        .ok_or_else(|| "Хранилище ключей заблокировано".to_string())?;
    let entry = sess
        .vault
        .by_fingerprint(&req.fingerprint)
        .ok_or_else(|| "Ключ не найден".to_string())?;
    let sk = sess
        .vault
        .secret_by_fingerprint(&req.fingerprint)
        .ok_or_else(|| "У этого ключа нет приватной части (PublicOnly)".to_string())?;
    let pk_arr: [u8; MLKEM768_EK_LEN] = entry
        .public_key
        .as_slice()
        .try_into()
        .map_err(|_| "Повреждённый публичный ключ в хранилище".to_string())?;
    let pk = MlKemPublicKey::from_bytes(pk_arr);
    let p = Path::new(&out);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    kem::save_pair_file(p, &sk, &pk)?;
    restrict_unix_0600(p);
    Ok(out)
}

pub fn vault_set_default_key(fingerprint: &str) -> Result<bool, String> {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_mut()
        .ok_or_else(|| "Хранилище ключей заблокировано".to_string())?;
    if sess.vault.by_fingerprint(fingerprint).is_none() {
        return Err("Ключ не найден".into());
    }
    sess.vault.set_default_by_fingerprint(fingerprint);
    save_session(sess)?;
    Ok(true)
}

pub fn vault_remove_key(fingerprint: &str) -> Result<usize, String> {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_mut()
        .ok_or_else(|| "Хранилище ключей заблокировано".to_string())?;
    let detached = sess.vault.remove_entry(fingerprint);
    save_session(sess)?;
    Ok(detached)
}

pub fn vault_list_bindings() -> Result<Vec<ArchiveBindingDto>, String> {
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_ref()
        .ok_or_else(|| "Хранилище ключей заблокировано".to_string())?;
    Ok(sess
        .vault
        .data
        .bindings
        .iter()
        .map(|b| {
            let key_label = sess
                .vault
                .by_fingerprint(&b.key_fingerprint)
                .map(|k| k.label.clone());
            ArchiveBindingDto {
                archive_uid: b.archive_uid.clone(),
                last_known_path: b.last_known_path.clone(),
                key_fingerprint: b.key_fingerprint.clone(),
                key_label,
                updated_at: b.updated_at,
            }
        })
        .collect())
}

pub fn vault_bind_archive(archive_path: &str, key_fingerprint: &str) -> Result<bool, String> {
    let p = Path::new(archive_path);
    let uid = auraarc_core::aura::read_archive_uid(p);
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_mut()
        .ok_or_else(|| "Хранилище ключей заблокировано".to_string())?;
    let now = now_unix();
    sess.vault
        .bind_archive(uid.as_deref(), archive_path, key_fingerprint, now);
    sess.vault.touch(key_fingerprint, now);
    save_session(sess)?;
    Ok(true)
}

pub fn vault_list_passwords() -> Result<Vec<SavedPasswordDto>, String> {
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_ref()
        .ok_or_else(|| "Хранилище ключей заблокировано".to_string())?;
    Ok(sess
        .vault
        .data
        .passwords
        .iter()
        .enumerate()
        .map(|(index, p)| SavedPasswordDto {
            index,
            archive_id: p.archive_id.clone(),
            last_known_path: p.last_known_path.clone(),
            updated_at: p.updated_at,
            password_preview_len: p.password.len(),
        })
        .collect())
}

pub fn vault_remember_password(archive_path: &str, password: &str) -> Result<bool, String> {
    let p = Path::new(archive_path);
    let archive_id = auraarc_core::aura::read_archive_uid(p)
        .unwrap_or_else(|| format!("path:{archive_path}"));
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_mut()
        .ok_or_else(|| "Хранилище ключей заблокировано".to_string())?;
    let changed =
        sess.vault
            .remember_password(&archive_id, archive_path, password.as_bytes(), now_unix());
    if changed {
        save_session(sess)?;
    }
    Ok(changed)
}

pub fn vault_remove_password(index: usize) -> Result<bool, String> {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_mut()
        .ok_or_else(|| "Хранилище ключей заблокировано".to_string())?;
    let removed = sess.vault.remove_password(index).is_some();
    if removed {
        save_session(sess)?;
    }
    Ok(removed)
}

pub fn vault_clear_passwords() -> Result<usize, String> {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_mut()
        .ok_or_else(|| "Хранилище ключей заблокировано".to_string())?;
    let count = sess.vault.clear_passwords();
    if count > 0 {
        save_session(sess)?;
    }
    Ok(count)
}

// ---------------------------------------------------------------------------
// Internal helpers used by archive_ops
// ---------------------------------------------------------------------------

pub fn lookup_secret_key(fingerprint: &str) -> Result<MlKemSecretKey, String> {
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_ref()
        .ok_or_else(|| "Разблокируйте хранилище ключей ML-KEM".to_string())?;
    sess.vault
        .secret_by_fingerprint(fingerprint)
        .ok_or_else(|| format!("Приватный ключ ML-KEM ({fingerprint}) не найден"))
}

pub fn lookup_public_key(fingerprint: &str) -> Result<MlKemPublicKey, String> {
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let sess = guard
        .as_ref()
        .ok_or_else(|| "Разблокируйте хранилище ключей ML-KEM".to_string())?;
    let entry = sess
        .vault
        .by_fingerprint(fingerprint)
        .ok_or_else(|| format!("Ключ ML-KEM ({fingerprint}) не найден"))?;
    let arr: [u8; MLKEM768_EK_LEN] = entry
        .public_key
        .as_slice()
        .try_into()
        .map_err(|_| "Повреждённый публичный ключ в хранилище".to_string())?;
    Ok(MlKemPublicKey::from_bytes(arr))
}

pub fn vault_probe_hints(
    archive_uid: Option<&str>,
    archive_path: &str,
) -> (Option<String>, bool, bool) {
    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ref sess) = *guard else {
        return (None, false, false);
    };
    let bound_fp = sess
        .vault
        .binding_for(archive_uid, archive_path)
        .map(|b| b.key_fingerprint.clone());
    let has_pw = !sess
        .vault
        .passwords_for(archive_uid, archive_path)
        .is_empty();
    (bound_fp, has_pw, true)
}

/// Resolves authentication for opening/extracting/verifying/editing an archive:
/// 1. Explicit password
/// 2. Explicit ML-KEM key fingerprint
/// 3. Unlocked Vault lookup: bound ML-KEM key -> any matching ML-KEM key via `kem_key_opens` -> saved password
pub fn resolve_open_auth(
    archive_path: &Path,
    explicit_password: Option<&str>,
    explicit_key_fingerprint: Option<&str>,
) -> Result<Option<AuraAuth>, String> {
    if let Some(pw) = explicit_password {
        if !pw.is_empty() {
            return Ok(Some(AuraAuth::Password(pw.to_string())));
        }
    }
    if let Some(fp) = explicit_key_fingerprint {
        if !fp.is_empty() {
            let sk = lookup_secret_key(fp)?;
            return Ok(Some(AuraAuth::MlKem(sk)));
        }
    }

    let guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(ref sess) = *guard else {
        return Ok(None);
    };
    let path_str = archive_path.to_string_lossy();
    let is_aura = auraarc_core::archives::is_aura(archive_path);
    let uid = if is_aura {
        auraarc_core::aura::read_archive_uid(archive_path)
    } else {
        None
    };

    if is_aura && auraarc_core::archives::aura_is_kem(archive_path) {
        if let Some(binding) = sess.vault.binding_for(uid.as_deref(), &path_str) {
            if let Some(sk) = sess.vault.secret_by_fingerprint(&binding.key_fingerprint) {
                return Ok(Some(AuraAuth::MlKem(sk)));
            }
        }
        // Fallback: probe unlocked vault's private keys (fast KEM decap check)
        for entry in &sess.vault.data.entries {
            if let Some(ref sk_bytes) = entry.private_key {
                if let Ok(seed) = <[u8; MLKEM768_SEED_LEN]>::try_from(sk_bytes.as_slice()) {
                    let sk = MlKemSecretKey::from_seed(seed);
                    if auraarc_core::aura::kem_key_opens(archive_path, &sk) {
                        return Ok(Some(AuraAuth::MlKem(sk)));
                    }
                }
            }
        }
        return Ok(None);
    }

    // Try saved passwords from unlocked vault
    let saved = sess.vault.passwords_for(uid.as_deref(), &path_str);
    if let Some(first) = saved.first() {
        if let Ok(pw_str) = std::str::from_utf8(&first.password) {
            return Ok(Some(AuraAuth::Password(pw_str.to_string())));
        }
    }
    Ok(None)
}

/// Auto-record archive UID binding in unlocked Vault after creating a KEM archive.
pub fn try_bind_after_create(archive_path: &Path, key_fingerprint: &str) {
    let uid = auraarc_core::aura::read_archive_uid(archive_path);
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref mut sess) = *guard {
        let now = now_unix();
        sess.vault.bind_archive(
            uid.as_deref(),
            &archive_path.to_string_lossy(),
            key_fingerprint,
            now,
        );
        sess.vault.touch(key_fingerprint, now);
        let _ = save_session(sess);
    }
}

/// Auto-record password in unlocked Vault if requested.
pub fn try_remember_password_after_op(archive_path: &Path, password: &str) {
    let path_str = archive_path.to_string_lossy().to_string();
    let archive_id = auraarc_core::aura::read_archive_uid(archive_path)
        .unwrap_or_else(|| format!("path:{path_str}"));
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref mut sess) = *guard {
        if sess
            .vault
            .remember_password(&archive_id, &path_str, password.as_bytes(), now_unix())
        {
            let _ = save_session(sess);
        }
    }
}
