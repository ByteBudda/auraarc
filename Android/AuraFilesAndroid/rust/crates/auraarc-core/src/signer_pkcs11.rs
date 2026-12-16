//! Раунд 65: Signer поверх PKCS#11 (Cryptoki) — аппаратный токен:
//! Рутокен (`rtpkcs11ecp.dll` / `librutokenpkcs11.so`) и любые модули с
//! RSA + ГОСТ Р 34.10-2012 ключами. Фича `pkcs11-sign`, по умолчанию выкл.
//!
//! Открытие: модуль → слот (указанный или первый с токеном) → сессия RW →
//! login CKU_USER → поиск приватного ключа (CKA_CLASS=CKO_PRIVATE_KEY,
//! CKA_SIGN=true, опц. фильтр по CKA_ID/CKA_LABEL) → сертификат с тем же
//! CKA_ID. Алгоритм по умолчанию — из сертификата/типа ключа.

use std::path::PathBuf;
use std::sync::Mutex;

use pkcs11::types::*;
use pkcs11::Ctx;

use crate::signer::{alg_for_certificate, parse_certificate, SignAlg, Signer};
use crate::{LockRecover, Result};

/// Параметры открытия токена.
#[derive(Debug, Clone)]
pub struct Pkcs11Config {
    /// Путь к PKCS#11-модулю (dlopen).
    pub module_path: PathBuf,
    /// Явный слот; `None` — первый слот с токеном.
    pub slot_id: Option<CK_SLOT_ID>,
    /// PIN пользователя; `None` — login без PIN (CKF_PROTECTED_AUTHENTICATION_PATH).
    pub pin: Option<String>,
    /// Фильтр ключа по CKA_ID (обычно 1 байт/строка с токена).
    pub key_id: Option<Vec<u8>>,
    /// Фильтр ключа по CKA_LABEL.
    pub key_label: Option<String>,
}

struct Inner {
    ctx: Ctx,
    session: CK_SESSION_HANDLE,
    key_handle: CK_OBJECT_HANDLE,
    cert_der: Vec<u8>,
}

/// Signer на аппаратном токене. Сессия держится открытой на время жизни;
/// Drop закрывает сессию и финализирует контекст (best-effort).
pub struct Pkcs11Signer {
    inner: Mutex<Inner>,
    alg: SignAlg,
}

fn p11e(e: pkcs11::errors::Error) -> String {
    format!("PKCS#11: {e}")
}

/// Найти объекты шаблоном; возвращает хендлы (FindFinal всегда вызывается).
fn find_objects(
    ctx: &Ctx,
    session: CK_SESSION_HANDLE,
    template: &[CK_ATTRIBUTE],
) -> Result<Vec<CK_OBJECT_HANDLE>> {
    ctx.find_objects_init(session, template).map_err(p11e)?;
    let found = ctx.find_objects(session, 16);
    let _ = ctx.find_objects_final(session);
    found.map_err(p11e)
}

/// Значение байтового атрибута объекта (двухпроходный C_GetAttributeValue).
fn attr_bytes(
    ctx: &Ctx,
    session: CK_SESSION_HANDLE,
    object: CK_OBJECT_HANDLE,
    attr_type: CK_ATTRIBUTE_TYPE,
) -> Result<Vec<u8>> {
    let mut template = vec![CK_ATTRIBUTE::new(attr_type)];
    let (_rv, _) = ctx
        .get_attribute_value(session, object, &mut template)
        .map_err(p11e)?;
    let len = template[0].ulValueLen as usize;
    if len == 0 {
        return Ok(Vec::new());
    }
    let buf = vec![0u8; len];
    template[0].set_bytes(&buf);
    let (_rv, _) = ctx
        .get_attribute_value(session, object, &mut template)
        .map_err(p11e)?;
    template[0].get_bytes().map_err(p11e)
}

fn attr_ck_ulong(
    ctx: &Ctx,
    session: CK_SESSION_HANDLE,
    object: CK_OBJECT_HANDLE,
    attr_type: CK_ATTRIBUTE_TYPE,
) -> Result<Option<u64>> {
    let bytes = attr_bytes(ctx, session, object, attr_type)?;
    if bytes.is_empty() {
        return Ok(None);
    }
    let mut padded = [0u8; 8];
    let n = bytes.len().min(8);
    padded[..n].copy_from_slice(&bytes[..n]);
    Ok(Some(u64::from_le_bytes(padded)))
}

impl Pkcs11Signer {
    /// Открыть токен и найти ключ+сертификат по конфигу.
    pub fn open(config: Pkcs11Config) -> Result<Self> {
        let ctx = Ctx::new_and_initialize(&config.module_path)
            .map_err(|e| format!("PKCS#11 модуль {}: {e}", config.module_path.display()))?;

        let slots = ctx.get_slot_list(true).map_err(p11e)?;
        let slot_id = match config.slot_id {
            Some(id) => {
                if !slots.contains(&id) {
                    return Err(format!(
                        "PKCS#11: слот {id} не найден (доступны: {slots:?})"
                    ));
                }
                id
            }
            None => *slots
                .first()
                .ok_or("PKCS#11: токен не вставлен (нет слотов с токеном)")?,
        };

        let session = ctx
            .open_session(slot_id, CKF_SERIAL_SESSION | CKF_RW_SESSION, None, None)
            .map_err(p11e)?;
        let login = ctx.login(session, CKU_USER, config.pin.as_deref());
        if let Err(e) = login {
            let _ = ctx.close_session(session);
            return Err(format!("PKCS#11: вход с PIN: {e}"));
        }

        match Self::find_key_and_cert(&ctx, session, &config) {
            Ok((key_handle, cert_der, key_type)) => {
                let cert = parse_certificate(&cert_der)?;
                let alg = alg_for_certificate(&cert, key_type)?;
                Ok(Self {
                    inner: Mutex::new(Inner {
                        ctx,
                        session,
                        key_handle,
                        cert_der,
                    }),
                    alg,
                })
            }
            Err(e) => {
                let _ = ctx.logout(session);
                let _ = ctx.close_session(session);
                Err(e)
            }
        }
    }

    /// Поиск пары (приватный ключ, сертификат по тому же CKA_ID).
    fn find_key_and_cert(
        ctx: &Ctx,
        session: CK_SESSION_HANDLE,
        config: &Pkcs11Config,
    ) -> Result<(CK_OBJECT_HANDLE, Vec<u8>, Option<u64>)> {
        let class = CKO_PRIVATE_KEY;
        let sign_true: CK_BBOOL = CK_TRUE;
        let mut template = vec![
            CK_ATTRIBUTE::new(CKA_CLASS).with_ck_ulong(&class),
            CK_ATTRIBUTE::new(CKA_SIGN).with_bool(&sign_true),
        ];
        let id_buf;
        if let Some(id) = &config.key_id {
            id_buf = id.clone();
            template.push(CK_ATTRIBUTE::new(CKA_ID).with_bytes(&id_buf));
        }
        if let Some(label) = &config.key_label {
            template.push(CK_ATTRIBUTE::new(CKA_LABEL).with_string(label));
        }
        let keys = find_objects(ctx, session, &template)?;
        if keys.is_empty() {
            return Err("PKCS#11: приватный ключ для подписи не найден".into());
        }

        for key in keys {
            let key_id = attr_bytes(ctx, session, key, CKA_ID).unwrap_or_default();
            let key_type = attr_ck_ulong(ctx, session, key, CKA_KEY_TYPE).unwrap_or(None);

            let cert_class = CKO_CERTIFICATE;
            let cert_type = CKC_X_509;
            let mut cert_template = vec![
                CK_ATTRIBUTE::new(CKA_CLASS).with_ck_ulong(&cert_class),
                CK_ATTRIBUTE::new(CKA_CERTIFICATE_TYPE).with_ck_ulong(&cert_type),
            ];
            if !key_id.is_empty() {
                cert_template.push(CK_ATTRIBUTE::new(CKA_ID).with_bytes(&key_id));
            }
            let certs = find_objects(ctx, session, &cert_template)?;
            for cert_handle in certs {
                if let Ok(cert_der) = attr_bytes(ctx, session, cert_handle, CKA_VALUE) {
                    if parse_certificate(&cert_der).is_ok() {
                        return Ok((key, cert_der, key_type));
                    }
                }
            }
        }
        Err("PKCS#11: сертификат к приватному ключу не найден (нужен CKA_ID-линк)".into())
    }
}

impl Signer for Pkcs11Signer {
    fn algorithm(&self) -> SignAlg {
        self.alg
    }

    fn certificate_der(&self) -> Result<Vec<u8>> {
        Ok(self.inner.lock_recover().cert_der.clone())
    }

    fn sign(&self, alg: SignAlg, data: &[u8]) -> Result<Vec<u8>> {
        if alg.is_gost() != self.alg.is_gost() {
            return Err(format!(
                "PKCS#11: алгоритм {alg:?} не соответствует ключу токена ({:?})",
                self.alg
            ));
        }
        let inner = self.inner.lock_recover();
        let ctx = &inner.ctx;
        let session = inner.session;
        let key = inner.key_handle;

        let mut mech = CK_MECHANISM {
            mechanism: CKM_RSA_PKCS,
            pParameter: std::ptr::null_mut(),
            ulParameterLen: 0,
        };
        let pss_params: CK_RSA_PKCS_PSS_PARAMS;
        let sign_data: Vec<u8>;
        match alg {
            SignAlg::RsaPkcs1Sha256 => mech.mechanism = CKM_SHA256_RSA_PKCS,
            SignAlg::RsaPkcs1Sha384 => mech.mechanism = CKM_SHA384_RSA_PKCS,
            SignAlg::RsaPkcs1Sha512 => mech.mechanism = CKM_SHA512_RSA_PKCS,
            SignAlg::RsaPssSha256 | SignAlg::RsaPssSha384 | SignAlg::RsaPssSha512 => {
                let (mech_type, hash_alg, mgf, salt) = match alg {
                    SignAlg::RsaPssSha256 => {
                        (CKM_SHA256_RSA_PKCS_PSS, CKM_SHA256, CKG_MGF1_SHA256, 32)
                    }
                    SignAlg::RsaPssSha384 => {
                        (CKM_SHA384_RSA_PKCS_PSS, CKM_SHA384, CKG_MGF1_SHA384, 48)
                    }
                    _ => (CKM_SHA512_RSA_PKCS_PSS, CKM_SHA512, CKG_MGF1_SHA512, 64),
                };
                pss_params = CK_RSA_PKCS_PSS_PARAMS {
                    hashAlg: hash_alg,
                    mgf,
                    sLen: salt,
                };
                mech.mechanism = mech_type;
                mech.pParameter = &pss_params as *const _ as CK_VOID_PTR;
                mech.ulParameterLen = std::mem::size_of::<CK_RSA_PKCS_PSS_PARAMS>() as CK_ULONG;
            }
            // ГОСТ: дайджест Стрибог считаем сами, токен подписывает дайджест
            // сырой мех-мой CKM_GOSTR3410 (2012-ключи Рутокена/КриптоПро).
            SignAlg::GostR3410_2012_256 | SignAlg::GostR3410_2012_512 => {
                mech.mechanism = CKM_GOSTR3410;
                sign_data = alg.digest(data);
                ctx.sign_init(session, &mech, key).map_err(p11e)?;
                return ctx.sign(session, &sign_data).map_err(p11e);
            }
        }
        ctx.sign_init(session, &mech, key).map_err(p11e)?;
        ctx.sign(session, data).map_err(p11e)
    }
}

impl Drop for Pkcs11Signer {
    fn drop(&mut self) {
        if let Ok(inner) = self.inner.get_mut() {
            let _ = inner.ctx.logout(inner.session);
            let _ = inner.ctx.close_session(inner.session);
            let _ = inner.ctx.finalize();
        }
    }
}
