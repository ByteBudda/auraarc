//! Раунд 65: каркас Signer — абстракция подписания ключом (программный RSA
//! и аппаратный PKCS#11/Рутокен — см. `signer_pkcs11`) + detached CMS
//! (PKCS#7, RFC 5652) поверх trait.
//!
//! Применение в форматы AuraArc (SFX-установщик, футер .aura) — следующим
//! шагом; здесь только каркас, CMS-сборка/верификация и программный signer
//! для тестов.

use std::str::FromStr;
use std::time::Duration;

use der::{Decode, Encode};
use rsa::sha2::{Digest as Sha2Digest, Sha256, Sha384, Sha512};
use rsa::{Pkcs1v15Sign, PrivateKey, Pss, PublicKey};
use x509_cert::Certificate;

use crate::Result;

/// OID id-data (ContentInfo для наших данных).
const OID_DATA: &str = "1.2.840.113549.1.7.1";
/// OID signedData.
const OID_SIGNED_DATA: &str = "1.2.840.113549.1.7.2";
/// Атрибут contentType.
const OID_ATTR_CONTENT_TYPE: &str = "1.2.840.113549.1.9.3";
/// Атрибут messageDigest.
const OID_ATTR_MESSAGE_DIGEST: &str = "1.2.840.113549.1.9.4";
/// Атрибут signingTime.
const OID_ATTR_SIGNING_TIME: &str = "1.2.840.113549.1.9.5";
/// OID MGF1.
const OID_MGF1: &str = "1.2.840.113549.1.1.8";
/// OID RSASSA-PSS.
const OID_RSA_PSS: &str = "1.2.840.113549.1.1.10";
/// OID rsaEncryption (SPKI) — только для определения алгоритма по сертификату токена.
#[cfg(feature = "pkcs11-sign")]
const OID_RSA_ENCRYPTION: &str = "1.2.840.113549.1.1.1";

/// Алгоритм подписи: семейство ключа + дайджест. Для ГОСТ дайджест — Стрибог.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SignAlg {
    /// RSASSA-PKCS1-v1_5 + SHA-256.
    RsaPkcs1Sha256,
    /// RSASSA-PKCS1-v1_5 + SHA-384.
    RsaPkcs1Sha384,
    /// RSASSA-PKCS1-v1_5 + SHA-512.
    RsaPkcs1Sha512,
    /// RSASSA-PSS + SHA-256 (MGF1-SHA256, соль = дайджест).
    RsaPssSha256,
    /// RSASSA-PSS + SHA-384 (MGF1-SHA384, соль = дайджест).
    RsaPssSha384,
    /// RSASSA-PSS + SHA-512 (MGF1-SHA512, соль = дайджест).
    RsaPssSha512,
    /// ГОСТ Р 34.10-2012-256 + Стрибог-256.
    GostR3410_2012_256,
    /// ГОСТ Р 34.10-2012-512 + Стрибог-512.
    GostR3410_2012_512,
}

impl SignAlg {
    /// OID дайджест-алгоритма (для AlgorithmIdentifier в CMS).
    #[must_use]
    pub fn digest_oid(self) -> &'static str {
        match self {
            SignAlg::RsaPkcs1Sha256 | SignAlg::RsaPssSha256 => "2.16.840.1.101.3.4.2.1",
            SignAlg::RsaPkcs1Sha384 | SignAlg::RsaPssSha384 => "2.16.840.1.101.3.4.2.2",
            SignAlg::RsaPkcs1Sha512 | SignAlg::RsaPssSha512 => "2.16.840.1.101.3.4.2.3",
            SignAlg::GostR3410_2012_256 => "1.2.643.7.1.1.2.2",
            SignAlg::GostR3410_2012_512 => "1.2.643.7.1.1.2.3",
        }
    }

    /// OID алгоритма подписи (для signatureAlgorithm в CMS). Для ГОСТ
    /// параметры (кривая) берутся из сертификата — см. `signature_alg_id`.
    #[must_use]
    pub fn signature_oid(self) -> &'static str {
        match self {
            SignAlg::RsaPkcs1Sha256 => "1.2.840.113549.1.1.11",
            SignAlg::RsaPkcs1Sha384 => "1.2.840.113549.1.1.12",
            SignAlg::RsaPkcs1Sha512 => "1.2.840.113549.1.1.13",
            SignAlg::RsaPssSha256 | SignAlg::RsaPssSha384 | SignAlg::RsaPssSha512 => OID_RSA_PSS,
            SignAlg::GostR3410_2012_256 => "1.2.643.7.1.1.3.2",
            SignAlg::GostR3410_2012_512 => "1.2.643.7.1.1.3.3",
        }
    }

    /// ГОСТ-алгоритм?
    #[must_use]
    pub fn is_gost(self) -> bool {
        matches!(
            self,
            SignAlg::GostR3410_2012_256 | SignAlg::GostR3410_2012_512
        )
    }

    /// Дайджест данных алгоритмом `self`.
    #[must_use]
    pub fn digest(self, data: &[u8]) -> Vec<u8> {
        match self {
            SignAlg::RsaPkcs1Sha256 | SignAlg::RsaPssSha256 => Vec::from(&Sha256::digest(data)[..]),
            SignAlg::RsaPkcs1Sha384 | SignAlg::RsaPssSha384 => Vec::from(&Sha384::digest(data)[..]),
            SignAlg::RsaPkcs1Sha512 | SignAlg::RsaPssSha512 => Vec::from(&Sha512::digest(data)[..]),
            SignAlg::GostR3410_2012_256 => {
                Vec::from(&<streebog::Streebog256 as streebog::Digest>::digest(data)[..])
            }
            SignAlg::GostR3410_2012_512 => {
                Vec::from(&<streebog::Streebog512 as streebog::Digest>::digest(data)[..])
            }
        }
    }

    /// Подпись по дайджесту без OID: обратный поиск по `digest_oid`.
    #[must_use]
    pub fn from_digest_oid(oid: &str) -> Option<Self> {
        Some(match oid {
            "2.16.840.1.101.3.4.2.1" => SignAlg::RsaPkcs1Sha256,
            "2.16.840.1.101.3.4.2.2" => SignAlg::RsaPkcs1Sha384,
            "2.16.840.1.101.3.4.2.3" => SignAlg::RsaPkcs1Sha512,
            "1.2.643.7.1.1.2.2" => SignAlg::GostR3410_2012_256,
            "1.2.643.7.1.1.2.3" => SignAlg::GostR3410_2012_512,
            _ => return None,
        })
    }
}

/// Подписант: приватный ключ где-то за trait (программный ключ, токен).
///
/// Контракт `sign`: подписать РОВНО переданные байты алгоритмом `alg`
/// (дайджест считается внутри реализации: токен — механизмом
/// `CKM_SHAxxx_*`, ГОСТ-токен — Стрибог + сырая мех-ма ГОСТ). Для CMS это
/// DER подписанных атрибутов (SET OF, тег 0x31).
pub trait Signer: Send + Sync {
    /// Алгоритм ключа по умолчанию (для программных/токенных ключей).
    fn algorithm(&self) -> SignAlg;
    /// DER сертификата подписанта (X.509).
    fn certificate_der(&self) -> Result<Vec<u8>>;
    /// Подпись байтов `data` алгоритмом `alg`.
    fn sign(&self, alg: SignAlg, data: &[u8]) -> Result<Vec<u8>>;
}

// ---------- DER: минимальная ручная сборка/разбор ----------

fn der_len(len: usize) -> Vec<u8> {
    if len < 0x80 {
        vec![len as u8]
    } else {
        let mut tmp = Vec::new();
        let mut n = len;
        while n > 0 {
            tmp.push((n & 0xff) as u8);
            n >>= 8;
        }
        tmp.reverse();
        let mut out = vec![0x80 | tmp.len() as u8];
        out.extend(tmp);
        out
    }
}

fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + 5);
    out.push(tag);
    out.extend(der_len(content.len()));
    out.extend_from_slice(content);
    out
}

fn seq(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut content = Vec::new();
    for p in parts {
        content.extend_from_slice(p);
    }
    tlv(0x30, &content)
}

/// SET OF: элементы обязаны идти в порядке сортировки DER-кодировок.
fn set_of(mut parts: Vec<Vec<u8>>) -> Vec<u8> {
    parts.sort();
    let mut content = Vec::new();
    for p in parts {
        content.extend_from_slice(&p);
    }
    tlv(0x31, &content)
}

fn oid_content(oid: &str) -> Result<Vec<u8>> {
    let arcs: std::result::Result<Vec<u64>, _> = oid.split('.').map(|s| s.parse::<u64>()).collect();
    let arcs = arcs.map_err(|_| format!("неверный OID: {oid}"))?;
    if arcs.len() < 2 || arcs[0] > 2 || (arcs[0] < 2 && arcs[1] >= 40) {
        return Err(format!("неверный OID: {oid}"));
    }
    let mut out = Vec::new();
    let push128 = |out: &mut Vec<u8>, mut v: u64| {
        if v == 0 {
            out.push(0);
            return;
        }
        let mut tmp = Vec::new();
        while v > 0 {
            tmp.push((v & 0x7f) as u8);
            v >>= 7;
        }
        tmp.reverse();
        for i in 0..tmp.len() - 1 {
            tmp[i] |= 0x80;
        }
        out.extend(tmp);
    };
    push128(&mut out, arcs[0] * 40 + arcs[1]);
    for a in &arcs[2..] {
        push128(&mut out, *a);
    }
    Ok(out)
}

fn oid_der(oid: &str) -> Result<Vec<u8>> {
    Ok(tlv(0x06, &oid_content(oid)?))
}

fn oid_from_content(content: &[u8]) -> Result<String> {
    let mut arcs: Vec<u64> = Vec::new();
    let mut i = 0;
    while i < content.len() {
        let mut v: u64 = 0;
        loop {
            if i >= content.len() {
                return Err("битый OID в DER".into());
            }
            let b = content[i];
            i += 1;
            v = v
                .checked_shl(7)
                .and_then(|x| x.checked_add(u64::from(b & 0x7f)))
                .ok_or("OID слишком длинный")?;
            if b & 0x80 == 0 {
                break;
            }
        }
        arcs.push(v);
    }
    if arcs.is_empty() {
        return Err("пустой OID в DER".into());
    }
    let first = arcs[0];
    let (a, b) = if first < 40 {
        (0, first)
    } else if first < 80 {
        (1, first - 40)
    } else {
        (2, first - 80)
    };
    let mut s = format!("{a}.{b}");
    for arc in &arcs[1..] {
        s.push_str(&format!(".{arc}"));
    }
    Ok(s)
}

fn octet_string(data: &[u8]) -> Vec<u8> {
    tlv(0x04, data)
}

/// ASN.1 INTEGER из unsigned big-endian байтов (серийники, мелкие числа).
fn integer_der(unsigned_be: &[u8]) -> Vec<u8> {
    let mut b = unsigned_be;
    while b.len() > 1 && b[0] == 0 {
        b = &b[1..];
    }
    if b.is_empty() {
        b = &[0];
    }
    let mut content = Vec::with_capacity(b.len() + 1);
    if b[0] & 0x80 != 0 {
        content.push(0);
    }
    content.extend_from_slice(b);
    tlv(0x02, &content)
}

fn null_der() -> Vec<u8> {
    vec![0x05, 0x00]
}

fn alg_id(oid: &str, params: Option<Vec<u8>>) -> Result<Vec<u8>> {
    let mut parts = vec![oid_der(oid)?];
    if let Some(p) = params {
        parts.push(p);
    }
    Ok(seq(&parts))
}

/// Один TLV-элемент разобранного DER.
struct Tlv<'a> {
    tag: u8,
    content: &'a [u8],
    full: &'a [u8],
}

fn parse_one(bytes: &[u8]) -> Result<(Tlv<'_>, &[u8])> {
    if bytes.len() < 2 {
        return Err("DER: слишком коротко".into());
    }
    let tag = bytes[0];
    let mut pos = 1usize;
    let first = bytes[pos];
    pos += 1;
    let len = if first & 0x80 == 0 {
        usize::from(first)
    } else {
        let n = usize::from(first & 0x7f);
        if n == 0 || n > 4 || bytes.len() < pos + n {
            return Err("DER: битая длина".into());
        }
        let mut v = 0usize;
        for i in 0..n {
            v = (v << 8) | usize::from(bytes[pos + i]);
        }
        pos += n;
        v
    };
    if bytes.len() < pos + len {
        return Err("DER: контент обрезан".into());
    }
    Ok((
        Tlv {
            tag,
            content: &bytes[pos..pos + len],
            full: &bytes[..pos + len],
        },
        &bytes[pos + len..],
    ))
}

fn children(content: &[u8]) -> Result<Vec<Tlv<'_>>> {
    let mut out = Vec::new();
    let mut rest = content;
    while !rest.is_empty() {
        let (t, r) = parse_one(rest)?;
        out.push(t);
        rest = r;
    }
    Ok(out)
}

fn expect_tag(t: &Tlv<'_>, tag: u8, what: &str) -> Result<()> {
    if t.tag == tag {
        Ok(())
    } else {
        Err(format!(
            "DER: ожидался {what} (тег 0x{:02x}), найден 0x{:02x}",
            tag, t.tag
        ))
    }
}

/// OID кривой ГОСТ из SPKI сертификата (параметры алгоритма ключа):
/// OID напрямую или первая OID в SEQUENCE-параметрах. Фолбэк — узел A.
fn gost_curve_oid(cert: &Certificate, alg: SignAlg) -> String {
    let fallback = match alg {
        SignAlg::GostR3410_2012_512 => "1.2.643.7.1.1.1.3",
        _ => "1.2.643.7.1.1.1.1",
    };
    let spki = cert.tbs_certificate().subject_public_key_info();
    let Some(params) = &spki.algorithm.parameters else {
        return fallback.to_string();
    };
    let Ok(der) = params.to_der() else {
        return fallback.to_string();
    };
    let Ok((t, _)) = parse_one(&der) else {
        return fallback.to_string();
    };
    if t.tag == 0x06 {
        if let Ok(s) = oid_from_content(t.content) {
            return s;
        }
    } else if t.tag == 0x30 {
        if let Ok(kids) = children(t.content) {
            for k in kids {
                if k.tag == 0x06 {
                    if let Ok(s) = oid_from_content(k.content) {
                        return s;
                    }
                }
            }
        }
    }
    fallback.to_string()
}

/// AlgorithmIdentifier подписи для CMS с учётом сертификата (ГОСТ-кривая, PSS-параметры).
fn signature_alg_id(alg: SignAlg, cert: &Certificate) -> Result<Vec<u8>> {
    match alg {
        SignAlg::RsaPkcs1Sha256 | SignAlg::RsaPkcs1Sha384 | SignAlg::RsaPkcs1Sha512 => {
            alg_id(alg.signature_oid(), Some(null_der()))
        }
        SignAlg::RsaPssSha256 | SignAlg::RsaPssSha384 | SignAlg::RsaPssSha512 => {
            let digest_alg = alg_id(alg.digest_oid(), None)?;
            let mgf_alg = alg_id(OID_MGF1, Some(digest_alg.clone()))?;
            let salt_len = alg.digest(&[]).len() as u64;
            let params = seq(&[
                tlv(0xA0, &digest_alg),
                tlv(0xA1, &mgf_alg),
                tlv(0xA2, &integer_der(&salt_len.to_be_bytes())),
            ]);
            alg_id(OID_RSA_PSS, Some(params))
        }
        SignAlg::GostR3410_2012_256 | SignAlg::GostR3410_2012_512 => {
            let params = seq(&[
                oid_der(alg.digest_oid())?,
                oid_der(&gost_curve_oid(cert, alg))?,
            ]);
            alg_id(alg.signature_oid(), Some(params))
        }
    }
}

pub(crate) fn parse_certificate(der: &[u8]) -> Result<Certificate> {
    Certificate::from_der(der).map_err(|e| format!("сертификат X.509 не разобран: {e}"))
}

/// Алгоритм по умолчанию по сертификату (+ опционально CKA_KEY_TYPE токена:
/// 0 = RSA, 0x30 = ГОСТ). Для ГОСТ размер публичного ключа в SPKI:
/// 64 байта (256) / 128 байт (512).
#[cfg(feature = "pkcs11-sign")]
pub(crate) fn alg_for_certificate(
    cert: &Certificate,
    key_type_hint: Option<u64>,
) -> Result<SignAlg> {
    const CKK_RSA: u64 = 0x0000_0000;
    const CKK_GOSTR3410: u64 = 0x0000_0030;
    let spki = cert.tbs_certificate().subject_public_key_info();
    let oid = spki.algorithm.oid.to_string();
    if key_type_hint == Some(CKK_GOSTR3410)
        || (oid.starts_with("1.2.643.") && oid != OID_RSA_ENCRYPTION)
    {
        let pubkey_len = spki
            .subject_public_key
            .as_bytes()
            .map(|b| b.len())
            .unwrap_or(0);
        return match pubkey_len {
            64 => Ok(SignAlg::GostR3410_2012_256),
            128 => Ok(SignAlg::GostR3410_2012_512),
            n => Err(format!(
                "ГОСТ-ключ неожиданной длины публичного ключа: {n} байт"
            )),
        };
    }
    if key_type_hint == Some(CKK_RSA) || oid == OID_RSA_ENCRYPTION {
        return Ok(SignAlg::RsaPkcs1Sha256);
    }
    Err(format!("неподдерживаемый тип ключа сертификата: OID {oid}"))
}

/// Собрать detached CMS (ContentInfo/SignedData) для `data` подписантом `signer`.
pub fn sign_detached_cms<S: Signer + ?Sized>(signer: &S, alg: SignAlg, data: &[u8]) -> Result<Vec<u8>> {
    let cert_der = signer.certificate_der()?;
    let cert = parse_certificate(&cert_der)?;
    let digest = alg.digest(data);

    let ct_attr = seq(&[
        oid_der(OID_ATTR_CONTENT_TYPE)?,
        set_of(vec![oid_der(OID_DATA)?]),
    ]);
    let now = chrono::Utc::now().format("%y%m%d%H%M%SZ").to_string();
    let st_attr = seq(&[
        oid_der(OID_ATTR_SIGNING_TIME)?,
        set_of(vec![tlv(0x17, now.as_bytes())]),
    ]);
    let md_attr = seq(&[
        oid_der(OID_ATTR_MESSAGE_DIGEST)?,
        set_of(vec![octet_string(&digest)]),
    ]);
    // SET OF атрибутов: DER требует сортировки кодировок.
    let mut attr_ders = vec![ct_attr, st_attr, md_attr];
    attr_ders.sort();
    let mut attrs_content = Vec::new();
    for a in &attr_ders {
        attrs_content.extend_from_slice(a);
    }
    // Подпись — по DER с тегом SET OF (0x31), не [0].
    let signed_bytes = tlv(0x31, &attrs_content);
    let signature = signer.sign(alg, &signed_bytes)?;

    let issuer_der = cert
        .tbs_certificate()
        .issuer()
        .to_der()
        .map_err(|e| format!("issuer сертификата: {e}"))?;
    let serial = integer_der(cert.tbs_certificate().serial_number().as_bytes());
    let issuer_and_serial = seq(&[issuer_der, serial]);

    let signer_info = seq(&[
        integer_der(&[1]),
        issuer_and_serial,
        alg_id(alg.digest_oid(), None)?,
        tlv(0xA0, &attrs_content),
        signature_alg_id(alg, &cert)?,
        octet_string(&signature),
    ]);
    let signed_data = seq(&[
        integer_der(&[1]),
        set_of(vec![alg_id(alg.digest_oid(), None)?]),
        seq(&[oid_der(OID_DATA)?]),
        tlv(0xA0, &cert_der),
        set_of(vec![signer_info]),
    ]);
    Ok(seq(&[oid_der(OID_SIGNED_DATA)?, tlv(0xA0, &signed_data)]))
}

/// Верифицировать detached CMS по данным; вернуть DER сертификата подписанта.
///
/// Поддерживается RSA (PKCS1v5 + PSS). ГОСТ-верификация программно не
/// реализована (нужен gost3410-math или C_Verify токена) — возвращается
/// явная ошибка вместо ложного «неверно». Цепочка доверия и сроки
/// сертификата здесь не проверяются (это делает вызывающий код/CA-стор).
pub fn verify_detached_cms(cms: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let (root, _) = parse_one(cms)?;
    expect_tag(&root, 0x30, "ContentInfo SEQUENCE")?;
    let top = children(root.content)?;
    if top.len() != 2 {
        return Err("CMS: ContentInfo должен иметь 2 поля".into());
    }
    expect_tag(&top[0], 0x06, "OID signedData")?;
    if oid_from_content(top[0].content)? != OID_SIGNED_DATA {
        return Err("CMS: не signedData".into());
    }
    expect_tag(&top[1], 0xA0, "[0] EXPLICIT SignedData")?;
    let (sd, _) = parse_one(top[1].content)?;
    expect_tag(&sd, 0x30, "SignedData SEQUENCE")?;
    let sd_kids = children(sd.content)?;

    let mut cert_der: Option<Vec<u8>> = None;
    let mut signer_infos: Option<Tlv<'_>> = None;
    for kid in sd_kids.into_iter().skip(3) {
        match kid.tag {
            0xA0 => {
                // [0] IMPLICIT SET OF Certificate: первый элемент — наш.
                let certs = children(kid.content)?;
                if let Some(c0) = certs.first() {
                    cert_der = Some(c0.full.to_vec());
                }
            }
            0x31 => signer_infos = Some(kid),
            _ => {}
        }
    }
    let cert_der = cert_der.ok_or("CMS: нет сертификата подписанта")?;
    let cert = parse_certificate(&cert_der)?;
    let signer_infos = signer_infos.ok_or("CMS: нет signerInfos")?;
    let infos = children(signer_infos.content)?;
    let si = infos.first().ok_or("CMS: пустые signerInfos")?;
    expect_tag(si, 0x30, "SignerInfo SEQUENCE")?;
    let f = children(si.content)?;
    if f.len() < 5 {
        return Err("CMS: SignerInfo обрезан".into());
    }
    // f[1] issuerAndSerialNumber
    expect_tag(&f[1], 0x30, "issuerAndSerialNumber SEQUENCE")?;
    let ias = children(f[1].content)?;
    if ias.len() != 2 {
        return Err("CMS: issuerAndSerialNumber должен иметь 2 поля".into());
    }
    expect_tag(&ias[1], 0x02, "серийник сертификата INTEGER")?;
    let issuer_expect = cert
        .tbs_certificate()
        .issuer()
        .to_der()
        .map_err(|e| format!("issuer сертификата: {e}"))?;
    fn strip_leading_zeroes(mut b: &[u8]) -> &[u8] {
        while b.len() > 1 && b[0] == 0 {
            b = &b[1..];
        }
        b
    }
    let serial_norm = strip_leading_zeroes;
    if ias[0].full != issuer_expect.as_slice()
        || serial_norm(ias[1].content)
            != serial_norm(cert.tbs_certificate().serial_number().as_bytes())
    {
        return Err("CMS: подписант не совпадает с вложенным сертификатом".into());
    }

    // f[2] digestAlgorithm
    expect_tag(&f[2], 0x30, "digestAlgorithm SEQUENCE")?;
    let da_kids = children(f[2].content)?;
    let digest_oid = oid_from_content(
        da_kids
            .first()
            .filter(|k| k.tag == 0x06)
            .ok_or("CMS: нет OID дайджеста")?
            .content,
    )?;
    let digest_alg = SignAlg::from_digest_oid(&digest_oid)
        .ok_or_else(|| format!("CMS: дайджест {digest_oid} не поддерживается"))?;

    // [3] signedAttrs [0] OPTIONAL, далее signatureAlgorithm, signature.
    let mut idx = 3;
    let mut signed_bytes: Vec<u8> = data.to_vec();
    if f.get(idx).map(|t| t.tag) == Some(0xA0) {
        let attrs = &f[idx];
        let attr_list = children(attrs.content)?;
        for attr in &attr_list {
            expect_tag(attr, 0x30, "атрибут SEQUENCE")?;
            let parts = children(attr.content)?;
            if parts.len() != 2 || parts[0].tag != 0x06 {
                return Err("CMS: битый атрибут подписанта".into());
            }
            let aoid = oid_from_content(parts[0].content)?;
            let values = children(parts[1].content)?;
            let v0 = values.first().ok_or("CMS: атрибут без значения")?;
            match aoid.as_str() {
                OID_ATTR_MESSAGE_DIGEST => {
                    expect_tag(v0, 0x04, "messageDigest OCTET STRING")?;
                    let expect = digest_alg.digest(data);
                    use subtle::ConstantTimeEq;
                    if v0.content.len() != expect.len()
                        || v0.content.ct_eq(&expect[..]).unwrap_u8() != 1
                    {
                        return Err("CMS: messageDigest не совпадает с данными".into());
                    }
                }
                OID_ATTR_CONTENT_TYPE => {
                    expect_tag(v0, 0x06, "contentType OID")?;
                    if oid_from_content(v0.content)? != OID_DATA {
                        return Err("CMS: contentType не id-data".into());
                    }
                }
                _ => {}
            }
        }
        signed_bytes = tlv(0x31, attrs.content);
        idx += 1;
    }
    let sig_alg_tlv = f.get(idx).ok_or("CMS: нет signatureAlgorithm")?;
    let signature_tlv = f.get(idx + 1).ok_or("CMS: нет подписи")?;
    expect_tag(sig_alg_tlv, 0x30, "signatureAlgorithm SEQUENCE")?;
    expect_tag(signature_tlv, 0x04, "подпись OCTET STRING")?;
    let sa_kids = children(sig_alg_tlv.content)?;
    let sig_oid = oid_from_content(
        sa_kids
            .first()
            .filter(|k| k.tag == 0x06)
            .ok_or("CMS: нет OID алгоритма подписи")?
            .content,
    )?;
    let signature = signature_tlv.content;

    if sig_oid.starts_with("1.2.643.7.1.1.3.") {
        return Err(
            "CMS: ГОСТ-подпись — программная верификация не реализована (нужен токен C_Verify)"
                .into(),
        );
    }

    let spki_der = cert
        .tbs_certificate()
        .subject_public_key_info()
        .to_der()
        .map_err(|e| format!("SPKI сертификата: {e}"))?;
    use rsa::pkcs8::DecodePublicKey;
    let pubkey = PublicKey::from_public_key_der(&spki_der)
        .map_err(|e| format!("публичный RSA-ключ из сертификата: {e}"))?;

    let digest = digest_alg.digest(&signed_bytes);
    let check = |expected_sig_oid: &str| -> Result<()> {
        if sig_oid == expected_sig_oid && digest_alg.signature_oid() == expected_sig_oid {
            Ok(())
        } else {
            Err(format!(
                "CMS: расхождение digest/signature алгоритмов ({digest_oid} / {sig_oid})"
            ))
        }
    };
    match sig_oid.as_str() {
        "1.2.840.113549.1.1.11" => {
            check("1.2.840.113549.1.1.11")?;
            pubkey
                .verify(Pkcs1v15Sign::new::<Sha256>(), &digest, signature)
                .map_err(|e| format!("CMS: подпись RSA не сходится: {e}"))?;
        }
        "1.2.840.113549.1.1.12" => {
            check("1.2.840.113549.1.1.12")?;
            pubkey
                .verify(Pkcs1v15Sign::new::<Sha384>(), &digest, signature)
                .map_err(|e| format!("CMS: подпись RSA не сходится: {e}"))?;
        }
        "1.2.840.113549.1.1.13" => {
            check("1.2.840.113549.1.1.13")?;
            pubkey
                .verify(Pkcs1v15Sign::new::<Sha512>(), &digest, signature)
                .map_err(|e| format!("CMS: подпись RSA не сходится: {e}"))?;
        }
        OID_RSA_PSS => {
            if digest_alg.is_gost() {
                return Err("CMS: PSS с ГОСТ-дайджестом не бывает".into());
            }
            match digest_alg {
                SignAlg::RsaPssSha256 | SignAlg::RsaPkcs1Sha256 => {
                    let mut s = Pss::<Sha256>::new();
                    s.salt_len = None;
                    pubkey
                        .verify(s, &digest, signature)
                        .map_err(|e| format!("CMS: подпись RSA-PSS не сходится: {e}"))?;
                }
                SignAlg::RsaPssSha384 | SignAlg::RsaPkcs1Sha384 => {
                    let mut s = Pss::<Sha384>::new();
                    s.salt_len = None;
                    pubkey
                        .verify(s, &digest, signature)
                        .map_err(|e| format!("CMS: подпись RSA-PSS не сходится: {e}"))?;
                }
                SignAlg::RsaPssSha512 | SignAlg::RsaPkcs1Sha512 => {
                    let mut s = Pss::<Sha512>::new();
                    s.salt_len = None;
                    pubkey
                        .verify(s, &digest, signature)
                        .map_err(|e| format!("CMS: подпись RSA-PSS не сходится: {e}"))?;
                }
                SignAlg::GostR3410_2012_256 | SignAlg::GostR3410_2012_512 => {
                    unreachable!("ГОСТ отсечён проверкой выше")
                }
            }
        }
        other => return Err(format!("CMS: алгоритм подписи {other} не поддерживается")),
    }
    Ok(cert_der)
}

// ---------- Программный RSA-подписант (тесты и софтовые ключи) ----------

/// Подписант с программным RSA-ключом и готовым сертификатом (DER).
pub struct SoftwareSigner {
    key: PrivateKey,
    cert_der: Vec<u8>,
    alg: SignAlg,
}

impl SoftwareSigner {
    /// Создать из готовых ключа (PKCS#8 DER) и сертификата.
    pub fn from_der(private_key_pkcs8_der: &[u8], cert_der: Vec<u8>, alg: SignAlg) -> Result<Self> {
        use rsa::pkcs8::DecodePrivateKey;
        let key = PrivateKey::from_pkcs8_der(private_key_pkcs8_der)
            .map_err(|e| format!("RSA-ключ PKCS#8: {e}"))?;
        Self::from_key(key, cert_der, alg)
    }

    /// Создать из готового ключа и сертификата.
    pub fn from_key(key: PrivateKey, cert_der: Vec<u8>, alg: SignAlg) -> Result<Self> {
        parse_certificate(&cert_der)?;
        Ok(Self { key, cert_der, alg })
    }

    /// Сгенерировать ключ (3072 бит) и самоподписанный сертификат CN=`cn`.
    /// Только RSA-алгоритмы (сертификат всегда на SHA256-RSA).
    pub fn generate_self_signed(cn: &str, alg: SignAlg) -> Result<Self> {
        if alg.is_gost() {
            return Err("программный ГОСТ-подписант не реализован (только токен PKCS#11)".into());
        }
        use rsa::Generate;
        use x509_cert::builder::{Builder, CertificateBuilder};
        use x509_cert::name::Name;
        use x509_cert::serial_number::SerialNumber;
        use x509_cert::time::Validity;

        let key = PrivateKey::generate();
        let signing = rsa::pkcs1v15::SigningKey::<Sha256>::new(key.clone());
        let pubkey = key.to_public_key();
        let spki =
            spki::SubjectPublicKeyInfoOwned::from_key(&pubkey).map_err(|e| format!("SPKI: {e}"))?;
        // cabf::Root требует C + O + CN в субъекте (в DER-порядке);
        // Name::from_str (RFC 4514) разворачивает строку, поэтому наоборот.
        let cn_esc = cn
            .replace('\\', "\\\\")
            .replace(',', "\\,")
            .replace('+', "\\+");
        let subject = Name::from_str(&format!("CN={cn_esc},O=AuraArc,C=US"))
            .map_err(|e| format!("имя сертификата: {e}"))?;
        let profile = x509_cert::builder::profile::cabf::Root::new(false, subject)
            .map_err(|e| format!("профиль сертификата: {e}"))?;
        let validity = Validity::from_now(Duration::from_secs(365 * 24 * 60 * 60))
            .map_err(|e| format!("срок сертификата: {e}"))?;
        let builder = CertificateBuilder::new(profile, SerialNumber::from(1u32), validity, spki)
            .map_err(|e| format!("билдер сертификата: {e}"))?;
        let cert = builder
            .build(&signing)
            .map_err(|e| format!("сертификат: {e}"))?;
        let cert_der = cert.to_der().map_err(|e| format!("сертификат DER: {e}"))?;
        Self::from_key(key, cert_der, alg)
    }
}

impl Signer for SoftwareSigner {
    fn algorithm(&self) -> SignAlg {
        self.alg
    }

    fn certificate_der(&self) -> Result<Vec<u8>> {
        Ok(self.cert_der.clone())
    }

    fn sign(&self, alg: SignAlg, data: &[u8]) -> Result<Vec<u8>> {
        let err = |e: rsa::Error| format!("программная RSA-подпись: {e}");
        match alg {
            SignAlg::RsaPkcs1Sha256 => self
                .key
                .sign(Pkcs1v15Sign::new::<Sha256>(), &Sha256::digest(data))
                .map_err(err),
            SignAlg::RsaPkcs1Sha384 => self
                .key
                .sign(Pkcs1v15Sign::new::<Sha384>(), &Sha384::digest(data))
                .map_err(err),
            SignAlg::RsaPkcs1Sha512 => self
                .key
                .sign(Pkcs1v15Sign::new::<Sha512>(), &Sha512::digest(data))
                .map_err(err),
            SignAlg::RsaPssSha256 => self
                .key
                .pss_sign_prehash::<Sha256>(&Sha256::digest(data))
                .map_err(err),
            SignAlg::RsaPssSha384 => self
                .key
                .pss_sign_prehash::<Sha384>(&Sha384::digest(data))
                .map_err(err),
            SignAlg::RsaPssSha512 => self
                .key
                .pss_sign_prehash::<Sha512>(&Sha512::digest(data))
                .map_err(err),
            SignAlg::GostR3410_2012_256 | SignAlg::GostR3410_2012_512 => {
                Err("программный ГОСТ-подписант не реализован (только токен PKCS#11)".into())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::OnceLock;

    fn test_signer() -> &'static SoftwareSigner {
        static SIGNER: OnceLock<SoftwareSigner> = OnceLock::new();
        SIGNER.get_or_init(|| {
            SoftwareSigner::generate_self_signed("AuraArc Signer Test", SignAlg::RsaPkcs1Sha256)
                .expect("test signer")
        })
    }

    #[test]
    fn oid_roundtrip() {
        for oid in [
            "1.2.840.113549.1.7.2",
            "2.16.840.1.101.3.4.2.1",
            "1.2.643.7.1.1.2.2",
            "0.9",
            "2.999",
        ] {
            assert_eq!(oid_from_content(&oid_content(oid).unwrap()).unwrap(), oid);
        }
    }

    #[test]
    fn cms_pkcs1_roundtrip() {
        let signer = test_signer();
        let data = b"payload bytes for detached cms";
        let cms = sign_detached_cms(signer, SignAlg::RsaPkcs1Sha256, data).unwrap();
        let cert = verify_detached_cms(&cms, data).unwrap();
        assert_eq!(cert, signer.certificate_der().unwrap());
    }

    #[test]
    fn cms_pss_roundtrip() {
        let signer = test_signer();
        let data = b"pss payload";
        let cms = sign_detached_cms(signer, SignAlg::RsaPssSha384, data).unwrap();
        verify_detached_cms(&cms, data).unwrap();
    }

    #[test]
    fn cms_tamper_data_fails() {
        let signer = test_signer();
        let cms = sign_detached_cms(signer, SignAlg::RsaPkcs1Sha256, b"original").unwrap();
        assert!(verify_detached_cms(&cms, b"tampered").is_err());
    }

    #[test]
    fn cms_tamper_signature_fails() {
        let signer = test_signer();
        let data = b"original";
        let mut cms = sign_detached_cms(signer, SignAlg::RsaPkcs1Sha256, data).unwrap();
        let n = cms.len();
        cms[n - 10] ^= 0xFF;
        assert!(verify_detached_cms(&cms, data).is_err());
    }

    #[test]
    fn gost_digest_lengths() {
        assert_eq!(SignAlg::GostR3410_2012_256.digest(b"abc").len(), 32);
        assert_eq!(SignAlg::GostR3410_2012_512.digest(b"abc").len(), 64);
        assert_ne!(
            SignAlg::GostR3410_2012_256.digest(b"abc"),
            SignAlg::GostR3410_2012_256.digest(b"abd")
        );
    }
}
