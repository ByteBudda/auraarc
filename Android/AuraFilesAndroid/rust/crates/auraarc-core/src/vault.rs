//! Раунд 58 (49): защищённый контейнер ключей ML-KEM (vault.bin).
//!
//! Модель (продуктовый план):
//! - KeyEntry — карточка ключа: человекочитаемое имя («ООО «Аура»,
//!   «ИП Сидоров»»), отпечаток BLAKE3(public_key)[..16], роль, ключи;
//! - ArchiveBinding — привязка «архив → ключ» по отпечатку ключа
//!   (переименование ключа не ломает привязки);
//! - файл vault.bin: magic + версия + параметры KDF + соль + nonce,
//!   payload (JSON карточек и привязок) под ChaCha20-Poly1305;
//!   AAD — все байты заголовка (защита параметров KDF от подмены);
//! - вывод ключа: Argon2id(мастер-пароль, соль) → BLAKE3-derive_key
//!   («aura-vault-v1») — 32 байта для AEAD;
//! - атомарная запись: vault.bin.tmp → fsync → rename;
//! - приватные ключи в памяти — Zeroizing (обнуляются при drop).

use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    ChaCha20Poly1305, Nonce,
};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

/// Магия и версия формата хранилища.
pub const VAULT_MAGIC: [u8; 8] = *b"AURAVLT\x01";
/// Версия схемы (u16 LE).
pub const VAULT_VERSION: u16 = 1;
/// Режим KDF: 0 — мастер-пароль (Argon2id); 1 — системный keychain (резерв).
pub const KDF_MODE_PASSWORD: u8 = 0;
/// Раунд 58 (70), аудит: верхние границы параметров KDF хранилища.
/// Заголовок читается ДО аутентификации, поэтому его поля контролирует
/// атакующий: без лимитов Argon2 резервирует гигабайты и вешает
/// разблокировку (DoS крафт-файлом keystore.vault). Свои хранилища —
/// 64 МиБ / 3 / 2; запас оставлен, но не безграничный.
const VAULT_MAX_KDF_M_COST: u32 = 1024 * 1024; // КиБ = 1 ГиБ
const VAULT_MAX_KDF_T_COST: u32 = 32;
const VAULT_MAX_KDF_P_COST: u32 = 8;
/// m_cost(KiB) * t_cost — суммарный «проход» Argon2: не более 4 ГиБ.
const VAULT_MAX_KDF_WORK_KIB: u64 = 4 * 1024 * 1024;
/// Размер отпечатка ключа (первые байты BLAKE3 от публичного ключа).
pub const FINGERPRINT_LEN: usize = 16;
/// Размер UID архива (случайный, для узнавания архива после переноса).
pub const ARCHIVE_UID_LEN: usize = 16;

/// Роль карточки: что лежит в хранилище.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyRole {
    /// Есть приватный и публичный (свой ключ, полное владение).
    Keypair,
    /// Только публичный (для шифрования контрагенту).
    PublicOnly,
    /// Только приватный (нестандартно; публичный выводится из seed).
    PrivateOnly,
}

/// Карточка ключа ML-KEM-768.
#[derive(Serialize, Deserialize, Clone)]
pub struct KeyEntry {
    /// Внутренний стабильный идентификатор (16 байт, hex).
    pub id: String,
    /// Отображаемое имя («ООО «Аура»», «ИП Сидоров»).
    pub label: String,
    /// Отпечаток публичного ключа — стабильная ссылка для привязок.
    pub fingerprint: String,
    /// ML-KEM-768 (единственный поддержанный набор параметров).
    pub param_set: String,
    /// Что хранится: пара / только публичный / только приватный.
    pub role: KeyRole,
    /// Публичный ключ инкапсуляции (нужен и для fingerprint).
    #[serde(with = "b64_bytes")]
    pub public_key: Vec<u8>,
    /// Приватный ключ (seed-форма); None для PublicOnly.
    #[serde(default, with = "b64_bytes_opt")]
    pub private_key: Option<Zeroizing<Vec<u8>>>,
    /// Unix-время создания (сек).
    pub created_at: u64,
    /// Unix-время последнего использования (сек).
    pub last_used_at: u64,
    /// Ключ по умолчанию для новых архивов.
    pub is_default: bool,
    /// Короткая заметка («Договор №14, бухгалтерия»).
    #[serde(default)]
    pub notes: String,
    /// Раунд 58 (56): путь .key-файла, из которого ключ попал в хранилище
    /// (для активации/экспорта/удаления); может быть пустым (сгенерирован
    /// в приложении без файла).
    #[serde(default)]
    pub source_path: String,
}

// Раунд 58 (70), аудит: приватный ключ не должен попадать в {:?}
// (журнал, паника, отладочная печать). Ручной Debug — с редактированием.
impl std::fmt::Debug for KeyEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyEntry")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("fingerprint", &self.fingerprint)
            .field("param_set", &self.param_set)
            .field("role", &self.role)
            .field(
                "public_key",
                &format_args!("<{} байт>", self.public_key.len()),
            )
            .field("private_key", &self.private_key.as_ref().map(|_| "<скрыт>"))
            .field("created_at", &self.created_at)
            .field("last_used_at", &self.last_used_at)
            .field("is_default", &self.is_default)
            .field("notes", &self.notes)
            .field("source_path", &self.source_path)
            .finish()
    }
}

/// Привязка архива к ключу: по отпечатку ключа (не по имени).
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ArchiveBinding {
    /// Случайный UID архива (секция футера .aura, kind 3).
    pub archive_uid: String,
    /// Последний известный путь (fallback/отображение).
    pub last_known_path: String,
    /// Отпечаток ключа получателя.
    pub key_fingerprint: String,
    /// Unix-время последнего открытия/обновления (сек).
    pub updated_at: u64,
}

/// Раунд 58 (56), UX-5: сохранённый пароль архива (в шифрованном
/// хранилище; для выпадающего списка при извлечении).
#[derive(Serialize, Deserialize, Clone)]
pub struct PasswordEntry {
    /// uid архива или «path:<путь>» — тот же идентификатор, что у
    /// привязок ключей.
    pub archive_id: String,
    /// Последний известный путь (отображение/fallback).
    pub last_known_path: String,
    #[serde(with = "b64_bytes")]
    pub password: Vec<u8>,
    /// Unix-время последнего использования (сек).
    pub updated_at: u64,
}

impl std::fmt::Debug for PasswordEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PasswordEntry")
            .field("archive_id", &self.archive_id)
            .field("last_known_path", &self.last_known_path)
            .field("password", &"<скрыт>")
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

impl Drop for PasswordEntry {
    fn drop(&mut self) {
        // Раунд 58 (70), аудит: пароль не оставляем в освобождаемой
        // памяти после выгрузки/блокировки хранилища.
        self.password.zeroize();
    }
}

/// Данные хранилища (то, что шифруется).
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct VaultData {
    pub entries: Vec<KeyEntry>,
    pub bindings: Vec<ArchiveBinding>,
    /// Раунд 58 (56): сохранённые пароли архивов (вкладка «Сохранённые
    /// пароли»); для старых хранилищ — пусто.
    #[serde(default)]
    pub passwords: Vec<PasswordEntry>,
}

impl std::fmt::Debug for VaultData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultData")
            .field("entries", &self.entries.len())
            .field("bindings", &self.bindings.len())
            .field("passwords", &self.passwords.len())
            .finish()
    }
}

/// Хранилище в памяти (только в разблокированном состоянии).
#[derive(Clone)]
pub struct Vault {
    pub data: VaultData,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vault").field("data", &self.data).finish()
    }
}

/// Параметры KDF (для отображения и проверки совместимости).
#[derive(Clone, Copy, Debug)]
pub struct KdfParams {
    pub m_cost: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl Default for KdfParams {
    fn default() -> Self {
        // умеренные параметры: разблокировка — интерактивная операция
        Self {
            m_cost: 64 * 1024,
            t_cost: 3,
            p_cost: 2,
        }
    }
}

/// Заголовок хранилища (AAD для AEAD).
#[derive(Clone, Debug)]
pub struct VaultHeader {
    pub version: u16,
    pub kdf_mode: u8,
    pub kdf: KdfParams,
    pub salt: [u8; 16],
    pub nonce: [u8; 12],
}

impl VaultHeader {
    /// 8 + 2 + 1 + 12 + 16 + 12 = 51 байт.
    pub const LEN: usize = 8 + 2 + 1 + 12 + 16 + 12;

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        out.extend_from_slice(&VAULT_MAGIC);
        out.extend_from_slice(&self.version.to_le_bytes());
        out.push(self.kdf_mode);
        out.extend_from_slice(&self.kdf.m_cost.to_le_bytes());
        out.extend_from_slice(&self.kdf.t_cost.to_le_bytes());
        out.extend_from_slice(&self.kdf.p_cost.to_le_bytes());
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&self.nonce);
        out
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < Self::LEN {
            return Err("Повреждённый хранилище ключей (короткий заголовок)".into());
        }
        if bytes[..8] != VAULT_MAGIC {
            return Err("Это не хранилище ключей AuraArc (магия не совпала)".into());
        }
        let version = u16::from_le_bytes(
            bytes[8..10]
                .try_into()
                .map_err(|_| "Повреждённый хранилище ключей (короткий заголовок)")?,
        );
        if version > VAULT_VERSION {
            return Err(format!(
                "Хранилище ключей новее этой версии (формат {version})"
            ));
        }
        let kdf_mode = bytes[10];
        if kdf_mode != KDF_MODE_PASSWORD {
            return Err("Режим хранилища не поддерживается (только мастер-пароль)".into());
        }
        let le32 = |range: std::ops::Range<usize>| -> Result<u32, String> {
            Ok(u32::from_le_bytes(bytes[range].try_into().map_err(
                |_| "Повреждённый хранилище ключей (короткий заголовок)",
            )?))
        };
        let m = le32(11..15)?;
        let t = le32(15..19)?;
        let p = le32(19..23)?;
        // Раунд 58 (70), аудит: m<8 Argon2 всё равно отвергнет, а вот
        // огромные m/t/p приводили к многогигабайтному выделению до
        // проверки AEAD. Лимиты — до любого вывода ключа.
        if !(8..=VAULT_MAX_KDF_M_COST).contains(&m)
            || t == 0
            || t > VAULT_MAX_KDF_T_COST
            || p == 0
            || p > VAULT_MAX_KDF_P_COST
            || (m as u64) * (t as u64) > VAULT_MAX_KDF_WORK_KIB
        {
            return Err("Повреждённое хранилище ключей (параметры KDF вне лимитов)".into());
        }
        let salt: [u8; 16] = bytes[23..39]
            .try_into()
            .map_err(|_| "Повреждённый хранилище ключей (короткий заголовок)")?;
        let nonce: [u8; 12] = bytes[39..51]
            .try_into()
            .map_err(|_| "Повреждённый хранилище ключей (короткий заголовок)")?;
        Ok(Self {
            version,
            kdf_mode,
            kdf: KdfParams {
                m_cost: m,
                t_cost: t,
                p_cost: p,
            },
            salt,
            nonce,
        })
    }

    fn aad(&self) -> Vec<u8> {
        self.to_bytes()
    }
}

/// Вывод ключа шифрования: Argon2id(пароль, соль, параметры) →
/// BLAKE3 derive_key("aura-vault-v1") — 32 байта.
fn vault_key(
    password: &str,
    salt: &[u8; 16],
    kdf: &KdfParams,
) -> Result<Zeroizing<[u8; 32]>, String> {
    use argon2::{Algorithm, Argon2, Params, Version};
    let params = Params::new(kdf.m_cost, kdf.t_cost, kdf.p_cost, Some(32))
        .map_err(|e| format!("argon2: {e}"))?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut out = Zeroizing::new([0u8; 32]);
    argon
        .hash_password_into(password.as_bytes(), salt, out.as_mut())
        .map_err(|e| format!("argon2: {e}"))?;
    let mut derived = Zeroizing::new([0u8; 32]);
    let hash = blake3::derive_key("aura-vault-v1", out.as_slice());
    derived.copy_from_slice(&hash);
    Ok(derived)
}

/// Отпечаток ключа: первые 16 байт BLAKE3(public_key), hex.
pub fn fingerprint_of(public_key: &[u8]) -> String {
    hex(&blake3::hash(public_key).as_bytes()[..FINGERPRINT_LEN])
}

/// Случайный UID архива (16 байт), hex.
pub fn random_uid() -> Result<String, String> {
    let mut bytes = [0u8; ARCHIVE_UID_LEN];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("getrandom (UID): {e}"))?;
    Ok(hex(&bytes))
}

/// Случайный идентификатор карточки ключа (16 байт), hex.
fn random_id() -> Result<String, String> {
    random_uid()
}

/// Публичный hex-хелпер (используется и для uid архива — aura.rs).
pub(crate) fn hex_bytes(bytes: &[u8]) -> String {
    hex(bytes)
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

mod b64_bytes {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        base64::engine::general_purpose::STANDARD
            .decode(s.as_bytes())
            .map_err(serde::de::Error::custom)
    }
}

mod b64_bytes_opt {
    use base64::Engine;
    use serde::{Deserialize, Deserializer, Serializer};
    use zeroize::Zeroizing;

    pub fn serialize<S: Serializer>(
        v: &Option<Zeroizing<Vec<u8>>>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        match v {
            Some(b) => {
                s.serialize_str(&base64::engine::general_purpose::STANDARD.encode(b.as_slice()))
            }
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, D::Error> {
        let opt: Option<String> = Option::deserialize(d)?;
        match opt {
            None => Ok(None),
            Some(s) => {
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(s.as_bytes())
                    .map_err(serde::de::Error::custom)?;
                Ok(Some(Zeroizing::new(bytes)))
            }
        }
    }
}

/// Раунд 58 (57), аудит K-8: карточка ЧУЖОГО публичного ключа (.pub).
pub fn make_public_entry(
    label: &str,
    pk: &crate::kem::MlKemPublicKey,
    now: u64,
) -> Result<KeyEntry, String> {
    let pk_bytes = pk.as_bytes().to_vec();
    Ok(KeyEntry {
        id: random_id()?,
        label: label.trim().to_string(),
        fingerprint: fingerprint_of(&pk_bytes),
        param_set: "ML-KEM-768".into(),
        role: KeyRole::PublicOnly,
        public_key: pk_bytes,
        private_key: None,
        created_at: now,
        last_used_at: now,
        is_default: false,
        notes: String::new(),
        source_path: String::new(),
    })
}

/// Создать новую карточку ключа (пара).
pub fn make_keypair_entry(
    label: &str,
    sk: &crate::kem::MlKemSecretKey,
    pk: &crate::kem::MlKemPublicKey,
    now: u64,
    is_default: bool,
) -> Result<KeyEntry, String> {
    let pk_bytes = pk.as_bytes().to_vec();
    let sk_bytes = sk.seed().to_vec();
    Ok(KeyEntry {
        id: random_id()?,
        label: label.trim().to_string(),
        fingerprint: fingerprint_of(&pk_bytes),
        param_set: "ML-KEM-768".into(),
        role: KeyRole::Keypair,
        public_key: pk_bytes,
        private_key: Some(Zeroizing::new(sk_bytes)),
        created_at: now,
        last_used_at: now,
        is_default,
        notes: String::new(),
        source_path: String::new(),
    })
}

impl Vault {
    /// Пустое хранилище.
    pub fn new() -> Self {
        Self {
            data: VaultData::default(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.data.entries.is_empty()
    }

    /// Карточка по отпечатку.
    pub fn by_fingerprint(&self, fingerprint: &str) -> Option<&KeyEntry> {
        self.data
            .entries
            .iter()
            .find(|e| e.fingerprint == fingerprint)
    }

    /// Отпечаток → приватный ключ (Keypair/PrivateOnly).
    pub fn secret_by_fingerprint(&self, fingerprint: &str) -> Option<crate::kem::MlKemSecretKey> {
        let entry = self.by_fingerprint(fingerprint)?;
        let sk = entry.private_key.as_ref()?;
        let seed: [u8; crate::kem::MLKEM768_SEED_LEN] = sk.as_slice().try_into().ok()?;
        Some(crate::kem::MlKemSecretKey::from_seed(seed))
    }

    /// Привязка архива: по UID, затем по пути.
    pub fn binding_for(&self, archive_uid: Option<&str>, path: &str) -> Option<&ArchiveBinding> {
        if let Some(uid) = archive_uid {
            if let Some(b) = self.data.bindings.iter().find(|b| b.archive_uid == uid) {
                return Some(b);
            }
        }
        let norm = path.to_lowercase();
        self.data
            .bindings
            .iter()
            .find(|b| b.last_known_path.to_lowercase() == norm)
    }

    /// Записать/обновить привязку архива.
    pub fn bind_archive(
        &mut self,
        archive_uid: Option<&str>,
        path: &str,
        key_fingerprint: &str,
        now: u64,
    ) {
        let uid = archive_uid
            .map(str::to_string)
            .unwrap_or_else(|| format!("path:{path}"));
        if let Some(b) = self
            .data
            .bindings
            .iter_mut()
            .find(|b| b.archive_uid == uid || b.last_known_path == path)
        {
            b.archive_uid = uid.clone();
            b.last_known_path = path.to_string();
            b.key_fingerprint = key_fingerprint.to_string();
            b.updated_at = now;
            return;
        }
        self.data.bindings.push(ArchiveBinding {
            archive_uid: uid,
            last_known_path: path.to_string(),
            key_fingerprint: key_fingerprint.to_string(),
            updated_at: now,
        });
    }

    /// Привязки, использующие отпечаток (для предупреждения при удалении).
    pub fn bindings_using(&self, fingerprint: &str) -> Vec<&ArchiveBinding> {
        self.data
            .bindings
            .iter()
            .filter(|b| b.key_fingerprint == fingerprint)
            .collect()
    }

    /// Добавить/обновить карточку; is_default — снять флаг с других.
    pub fn upsert_entry(&mut self, entry: KeyEntry, now: u64) {
        if let Some(old) = self
            .data
            .entries
            .iter_mut()
            .find(|e| e.fingerprint == entry.fingerprint)
        {
            let fp = old.fingerprint.clone();
            old.label = entry.label;
            old.notes = entry.notes;
            old.last_used_at = now;
            if old.role != KeyRole::PublicOnly && entry.role == KeyRole::Keypair {
                old.role = entry.role;
                old.private_key = entry.private_key.clone();
            }
            if entry.is_default {
                self.set_default_by_fingerprint(&fp);
            }
            return;
        }
        let is_default = entry.is_default || self.data.entries.is_empty();
        let fp = entry.fingerprint.clone();
        self.data.entries.push(entry);
        if is_default {
            self.set_default_by_fingerprint(&fp);
        }
    }

    pub fn set_default_by_fingerprint(&mut self, fingerprint: &str) {
        for e in &mut self.data.entries {
            e.is_default = e.fingerprint == fingerprint;
        }
    }

    /// Отпечаток ключа по умолчанию.
    pub fn default_fingerprint(&self) -> Option<&str> {
        self.data
            .entries
            .iter()
            .find(|e| e.is_default)
            .map(|e| e.fingerprint.as_str())
    }

    /// Удалить карточку; вернёт число затронутых привязок (они снимаются).
    pub fn remove_entry(&mut self, fingerprint: &str) -> usize {
        self.data.entries.retain(|e| e.fingerprint != fingerprint);
        let before = self.data.bindings.len();
        self.data
            .bindings
            .retain(|b| b.key_fingerprint != fingerprint);
        before - self.data.bindings.len()
    }

    pub fn touch(&mut self, fingerprint: &str, now: u64) {
        if let Some(e) = self
            .data
            .entries
            .iter_mut()
            .find(|e| e.fingerprint == fingerprint)
        {
            e.last_used_at = now;
        }
    }

    // --- Раунд 58 (56): сохранённые пароли ---

    /// Пароли, подходящие архиву: по uid, затем по нормализованному пути.
    pub fn passwords_for(&self, archive_uid: Option<&str>, path: &str) -> Vec<&PasswordEntry> {
        let norm = path.to_lowercase();
        self.data
            .passwords
            .iter()
            .filter(|p| {
                archive_uid.map(|uid| p.archive_id == uid).unwrap_or(false)
                    || p.last_known_path.to_lowercase() == norm
            })
            .collect()
    }

    /// Запомнить пароль архива (uid или path-идентификатор);
    /// дубликат по паролю не создаётся. Возвращает: изменились ли данные
    /// (0 — нет: перезапись хранилища с Argon2 не нужна).
    pub fn remember_password(
        &mut self,
        archive_id: &str,
        path: &str,
        password: &[u8],
        now: u64,
    ) -> bool {
        let norm = path.to_lowercase();
        if let Some(p) = self
            .data
            .passwords
            .iter_mut()
            .find(|p| p.archive_id == archive_id || p.last_known_path.to_lowercase() == norm)
        {
            let changed = p.password != password || p.archive_id != archive_id;
            p.archive_id = archive_id.to_string();
            p.last_known_path = path.to_string();
            if p.password != password {
                p.password = password.to_vec();
            }
            p.updated_at = now;
            return changed;
        }
        self.data.passwords.push(PasswordEntry {
            archive_id: archive_id.to_string(),
            last_known_path: path.to_string(),
            password: password.to_vec(),
            updated_at: now,
        });
        true
    }

    /// Удалить сохранённый пароль по индексу; возвращает удалённый.
    pub fn remove_password(&mut self, index: usize) -> Option<PasswordEntry> {
        if index < self.data.passwords.len() {
            Some(self.data.passwords.remove(index))
        } else {
            None
        }
    }

    /// Очистить все сохранённые пароли; возвращает, сколько было.
    pub fn clear_passwords(&mut self) -> usize {
        let n = self.data.passwords.len();
        self.data.passwords.clear();
        n
    }

    // --- шифрование/файлы ---

    /// Зашифровать и записать атомарно (tmp → fsync → rename).
    pub fn save_to_file(&self, path: &std::path::Path, password: &str) -> Result<(), String> {
        let header = VaultHeader {
            version: VAULT_VERSION,
            kdf_mode: KDF_MODE_PASSWORD,
            kdf: KdfParams::default(),
            salt: fresh_salt()?,
            nonce: fresh_salt12()?,
        };
        self.save_with_header(path, password, header)
    }

    /// То же с заданным заголовком (для смены пароля с сохранением соли).
    // Раунд 58 (70), аудит: НЕ pub — заголовок несёт nonce, и внешний
    // вызов мог бы повторить nonce под тем же ключом (утечка/подмена).
    fn save_with_header(
        &self,
        path: &std::path::Path,
        password: &str,
        header: VaultHeader,
    ) -> Result<(), String> {
        let key = vault_key(password, &header.salt, &header.kdf)?;
        let cipher = ChaCha20Poly1305::new(key.as_ref().into());
        // Аудит 2026-12-13 (Н): plaintext JSON — под Zeroizing.
        let payload = Zeroizing::new(serde_json::to_vec(&self.data).map_err(|e| e.to_string())?);
        let ct = cipher
            .encrypt(
                Nonce::from_slice(&header.nonce),
                Payload {
                    msg: &payload,
                    aad: &header.aad(),
                },
            )
            .map_err(|_| "Не удалось зашифровать хранилище".to_string())?;
        let tmp_path = tmp_sibling(path);
        // Аудит 2026-12-13 (В-5): create_new (не следует symlink-ам),
        // ошибка ACL — fail-closed ДО записи секрета (раньше игнорировалась),
        // tmp убирается при любом сбое записи.
        let write_res = (|| -> Result<(), String> {
            use std::io::Write as _;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)
                .map_err(|e| format!("{}: {e}", tmp_path.display()))?;
            crate::kem::restrict_keyfile_acl(&tmp_path)?;
            f.write_all(&header.to_bytes()).map_err(|e| e.to_string())?;
            f.write_all(&ct).map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| e.to_string())
        })();
        if let Err(e) = write_res {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e);
        }
        // Атомарная замена через MoveFileExW (Windows) / rename (Unix)
        // Это устраняет окно потери данных между fsync и rename.
        crate::disk::atomic_replace_from_temp(&tmp_path, path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(())
    }

    /// Прочитать и расшифровать (возвращает также заголовок для
    /// сохранения без смены соли/параметров).
    pub fn load_from_file(
        path: &std::path::Path,
        password: &str,
    ) -> Result<(Self, VaultHeader), String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if bytes.len() < VaultHeader::LEN {
            return Err("Повреждённое хранилище ключей (короткий файл)".into());
        }
        let header = VaultHeader::parse(&bytes[..VaultHeader::LEN])?;
        let ct = &bytes[VaultHeader::LEN..];
        let key = vault_key(password, &header.salt, &header.kdf)?;
        let cipher = ChaCha20Poly1305::new(key.as_ref().into());
        // Аудит 2026-12-13 (Н): расшифрованный JSON — под Zeroizing.
        let pt = Zeroizing::new(
            cipher
                .decrypt(
                    Nonce::from_slice(&header.nonce),
                    Payload {
                        msg: ct,
                        aad: &header.aad(),
                    },
                )
                .map_err(|_| "Неверный мастер-пароль или хранилище повреждено".to_string())?,
        );
        let data: VaultData =
            serde_json::from_slice(&pt).map_err(|e| format!("Повреждённое хранилище: {e}"))?;
        Ok((Self { data }, header))
    }

    /// Заголовок хранилища без расшифровки (для UI: есть ли файл вообще).
    pub fn read_header(path: &std::path::Path) -> Result<VaultHeader, String> {
        let mut bytes = Vec::new();
        use std::io::Read as _;
        std::fs::File::open(path)
            .and_then(|f| f.take(VaultHeader::LEN as u64).read_to_end(&mut bytes))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        VaultHeader::parse(&bytes)
    }
}

fn fresh_salt() -> Result<[u8; 16], String> {
    let mut s = [0u8; 16];
    getrandom::getrandom(&mut s).map_err(|e| format!("getrandom (соль): {e}"))?;
    Ok(s)
}

fn fresh_salt12() -> Result<[u8; 12], String> {
    let mut s = [0u8; 12];
    getrandom::getrandom(&mut s).map_err(|e| format!("getrandom (nonce): {e}"))?;
    Ok(s)
}

fn tmp_sibling(path: &std::path::Path) -> std::path::PathBuf {
    // Уникальное имя (PID+счётчик): параллельные save не делят один tmp.
    crate::disk::unique_tmp_sibling(path, "tmp")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    #[test]
    fn vault_passwords_match_and_dedup() {
        // Раунд 58 (56): сохранённые пароли — подбор по uid/пути,
        // дубликаты не плодятся, удаление по индексу
        let mut vault = Vault::new();
        vault.remember_password("uid-abc", "d:/old/x.aura", b"parol-1", now());
        vault.remember_password("uid-abc", "d:/old/x.aura", b"parol-1", now());
        assert_eq!(vault.data.passwords.len(), 1);
        vault.remember_password("uid-abc", "d:/old/x.aura", b"parol-2", now());
        assert_eq!(vault.data.passwords.len(), 1);
        // по uid
        assert_eq!(
            vault.passwords_for(Some("uid-abc"), "e:/новый.aura").len(),
            1
        );
        // по нормализованному пути
        assert_eq!(vault.passwords_for(None, "D:/OLD/X.AURA").len(), 1);
        // чужой архив — ничего
        assert!(vault
            .passwords_for(Some("uid-другой"), "e:/y.aura")
            .is_empty());
        assert!(vault.passwords_for(None, "e:/y.aura").is_empty());
        assert_eq!(
            vault.remove_password(0).map(|p| p.archive_id.clone()),
            Some("uid-abc".to_string())
        );
        assert!(vault.remove_password(5).is_none());
    }

    #[test]
    fn vault_data_with_passwords_roundtrip() {
        // Раунд 58 (56): PasswordEntry переживает сохранение/загрузку
        // (serde default — старые хранилища без паролей читаются)
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.bin");
        let mut vault = Vault::new();
        vault.remember_password("uid-1", "d:/x.aura", b"secret", now());
        vault.save_to_file(&path, "pw").unwrap();
        let (back, _) = Vault::load_from_file(&path, "pw").unwrap();
        assert_eq!(back.data.passwords.len(), 1);
        assert_eq!(back.data.passwords[0].password, b"secret");
        // старое хранилище без поля passwords — тоже читается
        let vault2 = Vault::new();
        vault2.save_to_file(&path, "pw2").unwrap();
        let (back2, _) = Vault::load_from_file(&path, "pw2").unwrap();
        assert!(back2.data.passwords.is_empty());
    }

    #[test]
    fn vault_roundtrip_wrong_password() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.bin");
        let mut vault = Vault::new();
        let (sk, pk) = crate::kem::generate_pair().unwrap();
        vault.upsert_entry(
            make_keypair_entry("ООО «Аура»", &sk, &pk, now(), true).unwrap(),
            now(),
        );
        vault.save_to_file(&path, "мастер-пароль").unwrap();

        // неверный пароль — честная ошибка, не паника
        assert!(Vault::load_from_file(&path, "неверный").is_err());
        // верный — данные на месте
        let (back, header) = Vault::load_from_file(&path, "мастер-пароль").unwrap();
        assert_eq!(back.data.entries.len(), 1);
        assert_eq!(back.data.entries[0].label, "ООО «Аура»");
        assert!(back.data.entries[0].private_key.is_some());
        // флаг по умолчанию — единственный
        assert_eq!(
            back.default_fingerprint().unwrap(),
            back.data.entries[0].fingerprint
        );
        // заголовок: версия/режим корректны
        assert_eq!(header.version, VAULT_VERSION);
        assert_eq!(header.kdf_mode, KDF_MODE_PASSWORD);
    }

    #[test]
    fn vault_bindings_by_fingerprint_survive_rename() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.bin");
        let mut vault = Vault::new();
        let (sk, pk) = crate::kem::generate_pair().unwrap();
        let entry = make_keypair_entry("ИП Сидоров", &sk, &pk, now(), true).unwrap();
        let fp = entry.fingerprint.clone();
        vault.upsert_entry(entry, now());
        let uid: String = "abcd".into();
        vault.bind_archive(Some(uid.as_str()), "D:/a/arch.aura", &fp, now());
        vault.save_to_file(&path, "p").unwrap();
        let (mut back, _) = Vault::load_from_file(&path, "p").unwrap();

        // переименование карточки не ломает привязку
        if let Some(e) = back.data.entries.first_mut() {
            e.label = "ООО «Аура Плюс»".into();
        }
        let binding = back.binding_for(Some("abcd"), "X:/new/place.aura").unwrap();
        assert_eq!(binding.key_fingerprint, fp);
        assert!(back.secret_by_fingerprint(&fp).is_some());
    }

    #[test]
    fn vault_corrupt_header_and_aad() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.bin");
        let vault = Vault::new();
        vault.save_to_file(&path, "pw").unwrap();

        // подмена параметров KDF (заголовок = AAD) → AEAD не расшифрует
        let mut bytes = std::fs::read(&path).unwrap();
        bytes[11] ^= 0xFF; // m_cost
        let tampered = dir.path().join("t.bin");
        std::fs::write(&tampered, &bytes).unwrap();
        assert!(Vault::load_from_file(&tampered, "pw").is_err());

        // чужая магия
        bytes[..8].copy_from_slice(b"NOTVAULT");
        std::fs::write(&tampered, &bytes).unwrap();
        assert!(Vault::load_from_file(&tampered, "pw").is_err());
    }

    #[test]
    fn vault_header_kdf_limits() {
        // Раунд 58 (70), аудит: поля KDF читаются до аутентификации —
        // огромные m/t/p не должны доходить до Argon2 (иначе DoS).
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vault.bin");
        Vault::new().save_to_file(&path, "pw").unwrap();
        let orig = std::fs::read(&path).unwrap();
        let parse = |b: &[u8]| VaultHeader::parse(&b[..VaultHeader::LEN]);
        let mut a = orig.clone();
        a[11..15].copy_from_slice(&u32::MAX.to_le_bytes()); // m_cost
        assert!(parse(&a).is_err());
        let mut b = orig.clone();
        b[15..19].copy_from_slice(&u32::MAX.to_le_bytes()); // t_cost
        assert!(parse(&b).is_err());
        let mut c = orig.clone();
        c[19..23].copy_from_slice(&u32::MAX.to_le_bytes()); // p_cost
        assert!(parse(&c).is_err());
        let mut d = orig.clone();
        d[11..15].copy_from_slice(&1_048_576u32.to_le_bytes()); // 1 ГиБ
        d[15..19].copy_from_slice(&5u32.to_le_bytes());
        assert!(parse(&d).is_err()); // m*t сверх бюджета
        assert!(parse(&orig).is_ok());
    }

    #[test]
    fn vault_remove_entry_drops_bindings() {
        let mut vault = Vault::new();
        let (sk, pk) = crate::kem::generate_pair().unwrap();
        let entry = make_keypair_entry("A", &sk, &pk, now(), true).unwrap();
        let fp = entry.fingerprint.clone();
        vault.upsert_entry(entry, now());
        let u1: String = "u1".into();
        vault.bind_archive(Some(u1.as_str()), "a.aura", &fp, now());
        vault.bind_archive(None, "b.aura", &fp, now());
        assert_eq!(vault.bindings_using(&fp).len(), 2);
        assert_eq!(vault.remove_entry(&fp), 2);
        assert!(vault.data.bindings.is_empty());
        assert!(vault.by_fingerprint(&fp).is_none());
    }
}
