//! ML-KEM-768 (FIPS 203, ex-Kyber) — post-quantum конверт ключа архива .aura
//! (Раунд 58 (33)).
//!
//! Модель: содержимое чанков шифруется XChaCha20-Poly1305 на случайном DEK
//! (Data Encryption Key, 32 байта, как и при парольной схеме). DEK не
//! хранится открыто — он завёрнут в crypto-envelope секцию футера:
//! для каждого получателя `ML-KEM.Encaps(ek) → (ct, shared)`, затем
//! `sealed_dek = XChaCha20-Poly1305(shared, dek)`. Владелец секретного
//! ключа декапсулирует shared и разворачивает DEK. Атакующий с квантовым
//! компьютером, перехвативший архив, не может получить DEK — проблема
//! MLWE, устойчивая к Шору.
//!
//! Секретный ключ хранится/экспортируется в SEED-форме FIPS 203
//! (64 байта: d || z) — восстановление ключа детерминировано.
//!
//! Связка с форматом: crypto-заголовок v2 (magic AURACR02, mode=mlkem768)
//! в начале архива + секция футера FOOTER_SEC_CRYPTO_ENVELOPE (kind 2).
//! Заголовок:
//! ```text
//! u8[8]  "AURACR02", u32 ver=2, u8 mode=2, 3×0,
//! u8[16] соль (входит в nonce конверта — привязка к архиву),
//! u8[24] базовый nonce чанков, 8×0 резерв (итого 64 байта)
//! ```
//! Секция конверта (в футере, payload):
//! ```text
//! u8 alg (1 = mlkem768), u8 count, затем записи:
//!   ct[1088] || sealed_dek[48] (XChaCha20-Poly1305: DEK 32 + тег 16)
//! ```
use ml_kem::kem::{Encapsulate, Kem, KeyExport, TryDecapsulate};
use ml_kem::{array::Array, MlKem768};
use zeroize::Zeroizing;

/// Длина публичного ключа инкапсуляции ML-KEM-768 (FIPS 203).
pub const MLKEM768_EK_LEN: usize = 1184;
/// Длина шифртекста инкапсуляции ML-KEM-768.
pub const MLKEM768_CT_LEN: usize = 1088;
/// Длина SEED секретного ключа FIPS 203 (d || z).
pub const MLKEM768_SEED_LEN: usize = 64;
/// Одна запись конверта: ct + sealed DEK (32 байта DEK + 16 тег AEAD).
pub const MLKEM_ENVELOPE_ENTRY_LEN: usize = MLKEM768_CT_LEN + 48;
/// Алгоритм записи конверта.
pub const KEM_ALG_MLKEM768: u8 = 1;

/// Секретный ключ ML-KEM-768 (SEED-форма, зануляется при уничтожении).
#[derive(Clone)]
pub struct MlKemSecretKey(Zeroizing<[u8; MLKEM768_SEED_LEN]>);

impl std::fmt::Debug for MlKemSecretKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // seed не печатаем никогда
        write!(f, "MlKemSecretKey(***)")
    }
}

impl MlKemSecretKey {
    pub fn from_seed(seed: [u8; MLKEM768_SEED_LEN]) -> Self {
        Self(Zeroizing::new(seed))
    }
    pub fn seed(&self) -> &[u8; MLKEM768_SEED_LEN] {
        &self.0
    }
}

/// Публичный ключ инкапсуляции ML-KEM-768.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MlKemPublicKey([u8; MLKEM768_EK_LEN]);

impl MlKemPublicKey {
    pub fn from_bytes(bytes: [u8; MLKEM768_EK_LEN]) -> Self {
        Self(bytes)
    }
    pub fn as_bytes(&self) -> &[u8; MLKEM768_EK_LEN] {
        &self.0
    }
}

/// Сгенерировать пару ключей ML-KEM-768 (системный криптографический RNG).
pub fn generate_pair() -> Result<(MlKemSecretKey, MlKemPublicKey), String> {
    let (dk, ek) = MlKem768::generate_keypair();
    let seed: [u8; MLKEM768_SEED_LEN] = dk
        .to_seed()
        .ok_or("ml-kem: ключ не инициализирован из seed")?
        .0;
    let mut ek_bytes = [0u8; MLKEM768_EK_LEN];
    let serialized = ek.to_bytes();
    ek_bytes.copy_from_slice(serialized.as_slice());
    Ok((MlKemSecretKey::from_seed(seed), MlKemPublicKey(ek_bytes)))
}

/// Раунд 58 (41): публичный ключ из секретного (seed → детерминированная
/// пара). Нужен GC: при перепаковке конверт создаётся заново под того же
/// получателя, а в руках только секретный ключ.
pub fn public_of(sk: &MlKemSecretKey) -> Result<MlKemPublicKey, String> {
    use ml_kem::kem::KeyExport as _;
    let seed_arr = Array::from(*sk.seed());
    let dk = ml_kem::DecapsulationKey::<MlKem768>::from_seed(seed_arr);
    let ek = dk.encapsulation_key();
    let mut ek_bytes = [0u8; MLKEM768_EK_LEN];
    ek_bytes.copy_from_slice(ek.to_bytes().as_slice());
    Ok(MlKemPublicKey(ek_bytes))
}

const KEYFILE_MAGIC: &[u8; 8] = b"AURAKEM1";

/// Раунд 58 (43): аудит K-8 — ограничить ACL файла ключей: DACL заменяется
/// на защищённый (наследование обрублено) с полным доступом только для
/// текущего пользователя, SYSTEM и Администраторов.
#[cfg(windows)]
pub fn restrict_keyfile_acl(path: &std::path::Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{LocalFree, BOOL, HANDLE, HLOCAL};
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows::Win32::Security::{
        GetSecurityDescriptorDacl, GetTokenInformation, TokenUser, ACL, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        // Раунд 58 (70), аудит: дескриптор токена закрываем RAII-обёрткой —
        // прежний код не закрывал его НИ НА ОДНОМ пути (утечка HANDLE на
        // каждое сохранение ключа/хранилища).
        struct TokenGuard(HANDLE);
        impl Drop for TokenGuard {
            fn drop(&mut self) {
                use windows::Win32::Foundation::CloseHandle;
                if !self.0.is_invalid() {
                    let _ = unsafe { CloseHandle(self.0) };
                }
            }
        }
        // SID текущего пользователя из токена процесса
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .map_err(|e| format!("kem: токен пользователя: {e}"))?;
        let token = TokenGuard(token);
        let mut len = 0u32;
        // проба размера (ожидаем ошибку INSUFFICIENT_BUFFER с нужной длиной)
        let _ = GetTokenInformation(token.0, TokenUser, None, 0, &mut len);
        if len == 0 {
            return Err("kem: не удалось определить SID пользователя".into());
        }
        let mut tbuf = vec![0u8; len as usize];
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(tbuf.as_mut_ptr().cast()),
            len,
            &mut len,
        )
        .map_err(|e| format!("kem: SID пользователя: {e}"))?;
        let tu = &*(tbuf.as_ptr() as *const TOKEN_USER);
        let mut sid_str = PWSTR::null();
        ConvertSidToStringSidW(tu.User.Sid, &mut sid_str)
            .map_err(|e| format!("kem: SID в строку: {e}"))?;
        let user_sid = sid_str.to_string().unwrap_or_default();
        let _ = LocalFree(HLOCAL(sid_str.0 as _));
        if user_sid.is_empty() {
            return Err("kem: пустой SID пользователя".into());
        }
        // защищённый DACL: только текущий пользователь, SYSTEM, Администраторы
        let sddl = format!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;{user_sid})");
        let sddl_w: Vec<u16> = sddl.encode_utf16().chain([0]).collect();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl_w.as_ptr()),
            1, // SDDL_REVISION_1
            &mut sd,
            None,
        )
        .map_err(|e| format!("kem: дескриптор безопасности: {e}"))?;
        let mut present = BOOL::default();
        let mut defaulted = BOOL::default();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let _ = GetSecurityDescriptorDacl(
            PSECURITY_DESCRIPTOR(sd.0),
            &mut present,
            &mut dacl,
            &mut defaulted,
        );
        if present.as_bool() && !dacl.is_null() {
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
            let err = SetNamedSecurityInfoW(
                PCWSTR(wide.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(dacl.cast()),
                None,
            );
            let _ = LocalFree(HLOCAL(sd.0));
            if err.0 != 0 {
                return Err(format!("kem: ACL файла ключей: ошибка {:#x}", err.0));
            }
            Ok(())
        } else {
            let _ = LocalFree(HLOCAL(sd.0));
            Err("kem: DACL дескриптора безопасности".into())
        }
    }
}

#[cfg(not(windows))]
pub fn restrict_keyfile_acl(path: &std::path::Path) -> Result<(), String> {
    // Аудит 2026-12-13 (В-5): раньше на Unix функция была пустой —
    // .key/vault создавались с правами umask и seed мог читать любой
    // локальный пользователь. Теперь — жёсткие 0600.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("kem: права файла ключей: {e}"))?;
    }
    Ok(())
}

/// Сохранить пару ключей в файл (публичный + SEED).
/// Аудит 2026-12-13 (В-5/Н): запись атомарна — временный соседний файл с
/// `create_new` (не следует заранее подложенным symlink-ам), ACL/0600
/// выставляется ДО записи секрета (как и раньше, но на tmp), затем
/// fsync и атомарная замена назначения.
pub fn save_pair_file(
    path: &std::path::Path,
    sk: &MlKemSecretKey,
    pk: &MlKemPublicKey,
) -> Result<(), String> {
    use std::io::Write as _;
    let tmp_path = crate::disk::unique_tmp_sibling(path, "tmp");
    let write_res = (|| -> Result<(), String> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| e.to_string())?;
        restrict_keyfile_acl(&tmp_path)?; // до записи секрета
        f.write_all(KEYFILE_MAGIC).map_err(|e| e.to_string())?;
        f.write_all(&1u16.to_le_bytes())
            .map_err(|e| e.to_string())?;
        f.write_all(pk.as_bytes()).map_err(|e| e.to_string())?;
        f.write_all(sk.seed()).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    if let Err(e) = crate::disk::atomic_replace_from_temp(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    Ok(())
}

/// Загрузить пару ключей из файла `save_pair_file`.
pub fn load_pair_file(path: &std::path::Path) -> Result<(MlKemSecretKey, MlKemPublicKey), String> {
    use std::io::Read as _;
    // Раунд 58 (43): аудит K-8 — буфер файла (и копия seed на стеке)
    // зануляется на любом выходе
    let mut buf = zeroize::Zeroizing::new(Vec::new());
    std::fs::File::open(path)
        .and_then(|mut f| f.read_to_end(&mut buf))
        .map_err(|e| e.to_string())?;
    if buf.len() != 8 + 2 + MLKEM768_EK_LEN + MLKEM768_SEED_LEN || &buf[..8] != KEYFILE_MAGIC {
        return Err("Повреждённый файл ключей ML-KEM".into());
    }
    let ver = u16::from_le_bytes(
        buf[8..10]
            .try_into()
            .map_err(|_| "Повреждённый файл ключей ML-KEM")?,
    );
    if ver != 1 {
        return Err(format!("Неподдерживаемая версия файла ключей: {ver}"));
    }
    let mut ek = [0u8; MLKEM768_EK_LEN];
    ek.copy_from_slice(&buf[10..10 + MLKEM768_EK_LEN]);
    let mut seed = zeroize::Zeroizing::new([0u8; MLKEM768_SEED_LEN]);
    seed.copy_from_slice(&buf[10 + MLKEM768_EK_LEN..]);
    let sk = MlKemSecretKey::from_seed(*seed);
    // Аудит 2026-12-13 (Н): публичный ключ обязан соответствовать seed —
    // иначе fingerprint/экспорт относились бы к чужому ключу.
    let expected = public_of(&sk)?;
    if expected.as_bytes() != ek.as_ref() {
        return Err(
            "Повреждённый файл ключей ML-KEM (публичный ключ не соответствует секретному)".into(),
        );
    }
    Ok((sk, MlKemPublicKey(ek)))
}

/// Nonce конверта: привязан к соли архива и к шифртексту KEM
/// (BLAKE3-деривация, 24 байта).
fn envelope_nonce(salt: &[u8; 16], ct: &[u8]) -> [u8; 24] {
    let mut n = [0u8; 24];
    n.copy_from_slice(
        &blake3::Hasher::new()
            .update(b"aura-kem-nonce-v1")
            .update(salt)
            .update(ct)
            .finalize()
            .as_bytes()[..24],
    );
    n
}

/// Аудит 2026-12-13 (В-6): проверка публичного ключа как точки на кривой
/// (FIPS 203 §7.2) — для импорта .pub до сохранения в хранилище.
/// Длина обязана быть ровно ML-KEM-768 EK.
pub fn is_valid_public_key(bytes: &[u8]) -> bool {
    let Ok(chunk) = <&[u8; MLKEM768_EK_LEN]>::try_from(bytes) else {
        return false;
    };
    let arr = Array::from(*chunk);
    ml_kem::EncapsulationKey::<MlKem768>::new(&arr).is_ok()
}

/// Инкапсулировать свежий DEK получателю: `(DEK, запись конверта)`.
/// Запись = ct[1088] || sealed_dek[48]; AEAD-ключ = shared secret KEM.
pub fn encap_dek(
    pk: &MlKemPublicKey,
    salt: &[u8; 16],
) -> Result<(Zeroizing<[u8; 32]>, Vec<u8>), String> {
    let ek_arr = Array::from(pk.0);
    let ek = ml_kem::EncapsulationKey::<MlKem768>::new(&ek_arr)
        .map_err(|_| "Некорректный публичный ключ ML-KEM".to_string())?;
    let (ct, shared) = ek.encapsulate();
    let mut dek = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(&mut dek[..]).map_err(|e| format!("getrandom (DEK): {e}"))?;
    let nonce = envelope_nonce(salt, ct.as_slice());
    let sealed = crate::aura::aead_seal(
        shared
            .as_slice()
            .try_into()
            .map_err(|_| "shared key ML-KEM не 32 байта")?,
        &nonce,
        b"aura-kem-dek-v1",
        &dek[..],
    )?;
    debug_assert_eq!(sealed.len(), 48);
    let mut entry = Vec::with_capacity(MLKEM_ENVELOPE_ENTRY_LEN);
    entry.extend_from_slice(ct.as_slice());
    entry.extend_from_slice(&sealed);
    Ok((dek, entry))
}

/// Раунд 58 (37): мультикапсула — собрать payload конверта для нескольких
/// получателей: u8 alg, u8 count, записи ct||sealed_dek. Один DEK на всех:
/// содержимое шифруется один раз, каждый получатель оборачивает его своим
/// KEM. Лимит 255 — count u8.
pub fn build_envelope(
    recipients: &[MlKemPublicKey],
    salt: &[u8; 16],
) -> Result<(Zeroizing<[u8; 32]>, Vec<u8>), String> {
    if recipients.is_empty() || recipients.len() > u8::MAX as usize {
        return Err("Неверное число получателей ML-KEM (1..=255)".into());
    }
    let mut payload = Vec::with_capacity(2 + recipients.len() * MLKEM_ENVELOPE_ENTRY_LEN);
    payload.push(KEM_ALG_MLKEM768);
    payload.push(recipients.len() as u8);
    // DEK случайный на архив; каждая запись оборачивает его своим shared
    let mut dek = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(&mut dek[..]).map_err(|e| format!("getrandom (DEK): {e}"))?;
    for pk in recipients {
        let ek_arr = Array::from(pk.0);
        let ek = ml_kem::EncapsulationKey::<MlKem768>::new(&ek_arr)
            .map_err(|_| "Некорректный публичный ключ ML-KEM".to_string())?;
        let (ct, shared) = ek.encapsulate();
        let nonce = envelope_nonce(salt, ct.as_slice());
        let sealed = crate::aura::aead_seal(
            shared
                .as_slice()
                .try_into()
                .map_err(|_| "shared key ML-KEM не 32 байта")?,
            &nonce,
            b"aura-kem-dek-v1",
            &dek[..],
        )?;
        debug_assert_eq!(sealed.len(), 48);
        payload.extend_from_slice(ct.as_slice());
        payload.extend_from_slice(&sealed);
    }
    Ok((dek, payload))
}

/// Декапсулировать DEK из payload конверта (мультикапсула): перебор записей —
/// чужой шифртекст декапсулируется с ошибкой (implicit rejection).
pub fn decap_envelope(
    sk: &MlKemSecretKey,
    salt: &[u8; 16],
    payload: &[u8],
) -> Result<Zeroizing<[u8; 32]>, String> {
    if payload.len() < 2 || payload[0] != KEM_ALG_MLKEM768 || payload[1] == 0 {
        return Err("Повреждённая секция crypto-envelope".into());
    }
    let cnt = payload[1] as usize;
    if payload.len() != 2 + cnt * MLKEM_ENVELOPE_ENTRY_LEN {
        return Err("Повреждённая секция crypto-envelope (длина)".into());
    }
    let mut last_err = String::from("Получатель не найден в конверте ML-KEM");
    for i in 0..cnt {
        let entry =
            &payload[2 + i * MLKEM_ENVELOPE_ENTRY_LEN..2 + (i + 1) * MLKEM_ENVELOPE_ENTRY_LEN];
        match decap_dek(sk, salt, entry) {
            Ok(dek) => return Ok(dek),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

/// Декапсулировать DEK из записи конверта.
pub fn decap_dek(
    sk: &MlKemSecretKey,
    salt: &[u8; 16],
    entry: &[u8],
) -> Result<Zeroizing<[u8; 32]>, String> {
    if entry.len() != MLKEM_ENVELOPE_ENTRY_LEN {
        return Err("Повреждённая запись конверта ML-KEM".into());
    }
    // Аудит 2026-12-13 (Н): seed-копия и shared secret — под Zeroizing;
    // сам DecapsulationKey зануляется на drop (фича ml-kem/zeroize).
    let seed_arr = Zeroizing::new(Array::from(*sk.0));
    let dk = ml_kem::DecapsulationKey::<MlKem768>::from_seed(*seed_arr);
    let ct_arr = Array::try_from(&entry[..MLKEM768_CT_LEN])
        .map_err(|_| "Повреждённая запись конверта ML-KEM".to_string())?;
    let shared = dk
        .try_decapsulate(&ct_arr)
        .map_err(|_| "Не удалось декапсулировать ключ архива".to_string())?;
    let mut key = Zeroizing::new([0u8; 32]);
    key.copy_from_slice(shared.as_slice());
    let ct = &entry[..MLKEM768_CT_LEN];
    let nonce = envelope_nonce(salt, ct);
    let mut dek = Zeroizing::new([0u8; 32]);
    dek.copy_from_slice(&crate::aura::aead_open(
        &key,
        &nonce,
        b"aura-kem-dek-v1",
        &entry[MLKEM768_CT_LEN..],
    )?);
    Ok(dek)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keypair_roundtrip_and_dek_wrap() {
        let (sk, pk) = generate_pair().unwrap();
        // сохранение/загрузка файла ключей
        let dir = std::env::temp_dir().join(format!("aura_kem_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let kf = dir.join("test.key");
        save_pair_file(&kf, &sk, &pk).unwrap();
        let (sk2, pk2) = load_pair_file(&kf).unwrap();
        assert_eq!(pk, pk2);
        assert_eq!(sk.seed(), sk2.seed());

        // encap/decap DEK
        let mut salt = [0u8; 16];
        getrandom::getrandom(&mut salt).unwrap();
        let (dek, entry) = encap_dek(&pk, &salt).unwrap();
        assert_eq!(entry.len(), MLKEM_ENVELOPE_ENTRY_LEN);
        let dek2 = decap_dek(&sk2, &salt, &entry).unwrap();
        assert_eq!(dek.as_slice(), dek2.as_slice());

        // чужой ключ и подмена записи не проходят
        let (sk_other, _) = generate_pair().unwrap();
        assert!(decap_dek(&sk_other, &salt, &entry).is_err());
        let mut bad = entry.clone();
        bad[MLKEM768_CT_LEN] ^= 1;
        assert!(decap_dek(&sk2, &salt, &bad).is_err());
        let mut salt2 = salt;
        salt2[0] ^= 1;
        assert!(decap_dek(&sk2, &salt2, &entry).is_err());

        let _ = std::fs::remove_file(&kf);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
