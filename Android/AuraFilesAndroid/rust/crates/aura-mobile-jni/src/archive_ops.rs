//! Full AuraArc Core archive operations for Android:
//! - Probe / metadata inspection (format, flags, ML-KEM/Argon2 mode, UID, volumes, Vault hints)
//! - List entries (`.aura`, `7z`, `zip`, `tar*`, `rar`, `cab`, `cpio`, `ar`, `lha`)
//! - Compress (`.aura` with HYBR/Auto/Zstd/LZMA2, levels 0..=22, FastCDC dedup, multi-volume,
//!   Argon2id/XChaCha20 password OR ML-KEM-768 key / recipient public key; plus 7z/zip/tar*)
//! - Extract (all / selected / flat) with live progress & cancel
//! - BLAKE3 Integrity test (`verify_aura_secret` for `.aura` + full test for other formats)
//! - In-place `.aura` editing: append files, tombstone delete, rename entry, GC compaction
//! - Multi-volume discovery and joining

use std::path::{Path, PathBuf};
use std::time::Instant;

use auraarc_core::archives::{
    self, ArchiveEntry, AuraAuth, CompressMethod, CompressOptions, Format,
};
use auraarc_core::aura::{
    self, AuraSecret, CryptoMode, FLAG_HAS_DEDUP, FLAG_HAS_FEC, FLAG_HAS_RAW_CHUNKS,
};
use auraarc_core::volumes;
use serde::{Deserialize, Serialize};

use crate::vault_ops;

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct ArchiveProbeDto {
    pub path: String,
    pub format: String,
    pub method_name: String,
    pub is_aura: bool,
    pub encrypted: bool,
    pub is_kem: bool,
    pub crypto_mode: String,
    pub archive_uid: Option<String>,
    pub has_dedup: bool,
    pub has_fec: bool,
    pub has_raw_chunks: bool,
    pub is_multivolume: bool,
    pub volume_count: usize,
    pub volume_paths: Vec<String>,
    pub file_size: u64,
    pub vault_unlocked: bool,
    pub vault_bound_key_fingerprint: Option<String>,
    pub vault_has_saved_password: bool,
    pub can_auto_unlock: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArchiveEntryDto {
    pub index: u32,
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub packed: u64,
    pub mtime_unix: Option<u64>,
    pub ratio_percent: f64,
}

#[derive(Debug, Serialize)]
pub struct ArchiveListingDto {
    pub probe: ArchiveProbeDto,
    pub entries: Vec<ArchiveEntryDto>,
    pub total_files: usize,
    pub total_dirs: usize,
    pub total_size: u64,
    pub total_packed: u64,
    pub compression_ratio: f64,
    pub tombstones_count: usize,
    pub chunk_count: usize,
    pub smart_root_dir: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct CompressResultDto {
    pub output_path: String,
    pub format: String,
    pub archive_size: u64,
    pub volume_paths: Vec<String>,
    pub archive_uid: Option<String>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Serialize)]
pub struct ExtractResultDto {
    pub output_dir: String,
    pub elapsed_ms: u64,
}

#[derive(Debug, Serialize)]
pub struct VerifyResultDto {
    pub path: String,
    pub ok: bool,
    pub message: String,
    pub chunks_verified: usize,
    pub total_orig_bytes: u64,
    pub elapsed_ms: u64,
}

#[derive(Debug, Serialize)]
pub struct GcResultDto {
    pub path: String,
    pub old_size: u64,
    pub new_size: u64,
    pub saved_bytes: u64,
    pub elapsed_ms: u64,
}

#[derive(Debug, Deserialize)]
pub struct ArchiveAuthReq {
    pub path: String,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub key_fingerprint: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CompressReq {
    pub sources: Vec<String>,
    pub output_path: String,
    #[serde(default = "default_format")]
    pub format: String,
    #[serde(default = "default_level")]
    pub level: u32,
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub dedup: bool,
    #[serde(default)]
    pub volume_size_mb: Option<u64>,
    #[serde(default)]
    pub volume_size_bytes: Option<u64>,
    /// "none" | "password" | "ml_kem_self" | "ml_kem_recipient"
    #[serde(default = "default_auth_mode")]
    pub auth_mode: String,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub key_fingerprint: Option<String>,
    #[serde(default)]
    pub remember_in_vault: bool,
}

fn default_format() -> String {
    "aura".into()
}
fn default_level() -> u32 {
    9
}
fn default_method() -> String {
    "hybr".into()
}
fn default_auth_mode() -> String {
    "none".into()
}

#[derive(Debug, Deserialize)]
pub struct ExtractReq {
    pub path: String,
    pub output_dir: String,
    #[serde(default)]
    pub selected_indices: Vec<u32>,
    #[serde(default)]
    pub flat: bool,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub key_fingerprint: Option<String>,
    #[serde(default)]
    pub remember_password: bool,
}

#[derive(Debug, Deserialize)]
pub struct AppendAuraReq {
    pub path: String,
    #[serde(default)]
    pub add_files: Vec<String>,
    #[serde(default)]
    pub remove_names: Vec<String>,
    #[serde(default = "default_level")]
    pub level: u32,
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub key_fingerprint: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RenameAuraEntryReq {
    pub path: String,
    pub old_name: String,
    pub new_name: String,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub key_fingerprint: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct GcAuraReq {
    pub path: String,
    #[serde(default = "default_level")]
    pub level: u32,
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub key_fingerprint: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct JoinVolumesReq {
    pub any_volume_path: String,
    pub output_path: String,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn to_aura_secret(auth: Option<&AuraAuth>) -> Option<AuraSecret> {
    match auth {
        None => None,
        Some(AuraAuth::Password(p)) => Some(AuraSecret::Password(p.clone())),
        Some(AuraAuth::MlKem(sk)) => Some(AuraSecret::MlKem(sk.clone())),
        Some(AuraAuth::MlKemPk(pk)) => Some(AuraSecret::MlKemPk(pk.clone())),
    }
}

fn format_label(path: &Path) -> (String, String) {
    if let Some(fmt) = archives::detect_format(path) {
        return (fmt.ext().to_string(), fmt.method_name().to_string());
    }
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_else(|| "archive".into());
    let method = archives::method_for_ext(&ext).unwrap_or("Archive");
    (ext, method.to_string())
}

fn entry_to_dto(e: &ArchiveEntry) -> ArchiveEntryDto {
    let ratio = if e.size > 0 && e.packed > 0 {
        (e.packed as f64 / e.size as f64) * 100.0
    } else if e.is_dir {
        0.0
    } else {
        100.0
    };
    ArchiveEntryDto {
        index: e.index,
        path: e.path.clone(),
        name: e.name.clone(),
        is_dir: e.is_dir,
        size: e.size,
        packed: e.packed,
        mtime_unix: archives::mtime_display(e.mtime_ft),
        ratio_percent: (ratio * 10.0).round() / 10.0,
    }
}

// ---------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------

pub fn probe_archive(path_str: &str) -> Result<ArchiveProbeDto, String> {
    let path = Path::new(path_str);
    if !path.exists() {
        return Err(format!("Архив не найден: {path_str}"));
    }
    let file_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let is_aura = archives::is_aura(path);
    let (format, method_name) = if is_aura {
        ("aura".to_string(), Format::Aura.method_name().to_string())
    } else {
        format_label(path)
    };

    let (
        encrypted,
        is_kem,
        crypto_mode,
        archive_uid,
        has_dedup,
        has_fec,
        has_raw_chunks,
        volume_paths,
    ) = if is_aura {
        let mode = aura::read_crypto_mode(path);
        let enc = archives::aura_encrypted(path) || mode.is_some();
        let kem = matches!(mode, Some(CryptoMode::MlKem768));
        let mode_str = match mode {
            Some(CryptoMode::MlKem768) => "ml_kem_768".to_string(),
            Some(CryptoMode::Argon2) => "argon2_xchacha20".to_string(),
            None if enc => "encrypted".to_string(),
            None => "none".to_string(),
        };
        let uid = aura::read_archive_uid(path);
        let flags = aura::read_trailer_file(path)
            .map(|(_, _, _, _, fl)| fl)
            .unwrap_or(0);
        let vols: Vec<String> = volumes::find_volumes(path)
            .map(|(v, _)| {
                v.into_iter()
                    .map(|(p, _)| p.to_string_lossy().to_string())
                    .collect()
            })
            .unwrap_or_else(|_| vec![path_str.to_string()]);
        (
            enc,
            kem,
            mode_str,
            uid,
            (flags & FLAG_HAS_DEDUP) != 0,
            (flags & FLAG_HAS_FEC) != 0,
            (flags & FLAG_HAS_RAW_CHUNKS) != 0,
            vols,
        )
    } else {
        let enc = archives::password_required(path);
        let mode_str = if enc {
            "password".to_string()
        } else {
            "none".to_string()
        };
        (
            enc,
            false,
            mode_str,
            None,
            false,
            false,
            false,
            vec![path_str.to_string()],
        )
    };

    let (bound_fp, has_saved_pw, vault_unlocked) =
        vault_ops::vault_probe_hints(archive_uid.as_deref(), path_str);

    let can_auto_unlock = if !encrypted {
        true
    } else if !vault_unlocked {
        false
    } else if is_kem {
        bound_fp.is_some()
            || vault_ops::resolve_open_auth(path, None, None)
                .ok()
                .flatten()
                .is_some()
    } else {
        has_saved_pw
    };

    let volume_count = volume_paths.len().max(1);
    Ok(ArchiveProbeDto {
        path: path_str.to_string(),
        format,
        method_name,
        is_aura,
        encrypted,
        is_kem,
        crypto_mode,
        archive_uid,
        has_dedup,
        has_fec,
        has_raw_chunks,
        is_multivolume: volume_count > 1,
        volume_count,
        volume_paths,
        file_size,
        vault_unlocked,
        vault_bound_key_fingerprint: bound_fp,
        vault_has_saved_password: has_saved_pw,
        can_auto_unlock,
    })
}

pub fn list_archive(req: ArchiveAuthReq) -> Result<ArchiveListingDto, String> {
    let path = Path::new(&req.path);
    let probe = probe_archive(&req.path)?;
    let auth = vault_ops::resolve_open_auth(
        path,
        req.password.as_deref(),
        req.key_fingerprint.as_deref(),
    )?;

    let raw_entries: Vec<ArchiveEntry> = match &auth {
        Some(AuraAuth::MlKem(sk)) => {
            let sec = AuraSecret::MlKem(sk.clone());
            archives::list_entries_with_secret(path, Some(&sec))?
        }
        Some(AuraAuth::Password(pw)) => archives::list_entries_with_password(path, Some(pw))?,
        _ => archives::list_entries(path)?,
    };

    let (tombstones_count, chunk_count) = if probe.is_aura {
        let sec = to_aura_secret(auth.as_ref());
        match aura::open_index_secret(path, sec.as_ref()) {
            Ok((idx, _, _)) => (idx.tombstones.len(), idx.chunks.len()),
            Err(_) => (0, 0),
        }
    } else {
        (0, 0)
    };

    let smart_root = archives::smart_root_dir(&raw_entries);
    let mut total_files = 0usize;
    let mut total_dirs = 0usize;
    let mut total_size = 0u64;
    let mut total_packed = 0u64;

    let entries: Vec<ArchiveEntryDto> = raw_entries
        .iter()
        .map(|e| {
            if e.is_dir {
                total_dirs += 1;
            } else {
                total_files += 1;
                total_size = total_size.saturating_add(e.size);
                total_packed = total_packed.saturating_add(e.packed);
            }
            entry_to_dto(e)
        })
        .collect();

    // If packed wasn't tracked per-entry (solid archive), use physical archive size
    let effective_packed = if total_packed > 0 {
        total_packed
    } else {
        probe.file_size
    };
    let ratio = if total_size > 0 {
        ((effective_packed as f64 / total_size as f64) * 1000.0).round() / 10.0
    } else {
        100.0
    };

    Ok(ArchiveListingDto {
        probe,
        entries,
        total_files,
        total_dirs,
        total_size,
        total_packed: effective_packed,
        compression_ratio: ratio,
        tombstones_count,
        chunk_count,
        smart_root_dir: smart_root,
    })
}

pub fn compress_archive(req: CompressReq) -> Result<CompressResultDto, String> {
    if req.sources.is_empty() {
        return Err("Выберите хотя бы один файл или папку для упаковки".into());
    }
    let started = Instant::now();
    let format = Format::from_label(&req.format);
    let method = CompressMethod::from_label(&req.method).unwrap_or(CompressMethod::Hybr);
    let sources: Vec<PathBuf> = req.sources.iter().map(PathBuf::from).collect();
    let out = PathBuf::from(&req.output_path);

    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }

    let mut bind_fp_after: Option<String> = None;
    let mut save_pw_after: Option<String> = None;

    let (password, auth) = match req.auth_mode.as_str() {
        "password" => {
            let pw = req
                .password
                .clone()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Введите пароль для шифрования архива".to_string())?;
            if req.remember_in_vault {
                save_pw_after = Some(pw.clone());
            }
            (Some(pw.clone()), Some(AuraAuth::Password(pw)))
        }
        "ml_kem_self" => {
            if format != Format::Aura {
                return Err("Шифрование ML-KEM-768 поддерживается только для формата .aura".into());
            }
            let fp = req
                .key_fingerprint
                .clone()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Выберите ключ ML-KEM-768 из хранилища".to_string())?;
            let sk = vault_ops::lookup_secret_key(&fp)?;
            bind_fp_after = Some(fp);
            (None, Some(AuraAuth::MlKem(sk)))
        }
        "ml_kem_recipient" => {
            if format != Format::Aura {
                return Err("Шифрование ML-KEM-768 поддерживается только для формата .aura".into());
            }
            let fp = req
                .key_fingerprint
                .clone()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "Выберите публичный ключ получателя ML-KEM-768".to_string())?;
            let pk = vault_ops::lookup_public_key(&fp)?;
            bind_fp_after = Some(fp);
            (None, Some(AuraAuth::MlKemPk(pk)))
        }
        _ => (None, None),
    };

    let volume_size = if format == Format::Aura {
        req.volume_size_bytes
            .filter(|&b| b > 0)
            .or_else(|| {
                req.volume_size_mb
                    .filter(|&mb| mb > 0)
                    .map(|mb| mb.saturating_mul(1024 * 1024))
            })
    } else {
        None
    };

    let max_level = if format == Format::Aura { 22 } else { 9 };
    let opts = CompressOptions {
        format,
        level: req.level.min(max_level),
        password,
        auth,
        dedup: format == Format::Aura && req.dedup,
        method,
        volume_size,
    };

    archives::compress(&sources, &out, &opts)?;

    // Resolve final output path (for multi-volume `.aura`, first volume is `stem-1.aura`)
    let actual_out = if out.exists() {
        out.clone()
    } else if format == Format::Aura {
        let stem = out.with_extension("");
        let v1 = volumes::volume_path(&stem, 1);
        if v1.exists() {
            v1
        } else {
            out.clone()
        }
    } else {
        out.clone()
    };

    if let Some(fp) = bind_fp_after {
        vault_ops::try_bind_after_create(&actual_out, &fp);
    }
    if let Some(pw) = save_pw_after {
        vault_ops::try_remember_password_after_op(&actual_out, &pw);
    }

    let volume_paths: Vec<String> = if format == Format::Aura {
        volumes::find_volumes(&actual_out)
            .map(|(v, _)| {
                v.into_iter()
                    .map(|(p, _)| p.to_string_lossy().to_string())
                    .collect()
            })
            .unwrap_or_else(|_| vec![actual_out.to_string_lossy().to_string()])
    } else {
        vec![actual_out.to_string_lossy().to_string()]
    };

    let archive_size: u64 = volume_paths
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok().map(|m| m.len()))
        .sum();
    let archive_uid = if format == Format::Aura {
        aura::read_archive_uid(&actual_out)
    } else {
        None
    };

    Ok(CompressResultDto {
        output_path: actual_out.to_string_lossy().to_string(),
        format: format.ext().to_string(),
        archive_size,
        volume_paths,
        archive_uid,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

pub fn extract_archive(req: ExtractReq) -> Result<ExtractResultDto, String> {
    let started = Instant::now();
    let path = Path::new(&req.path);
    let out_dir = Path::new(&req.output_dir);
    std::fs::create_dir_all(out_dir)
        .map_err(|e| format!("mkdir {}: {e}", out_dir.display()))?;

    let auth = vault_ops::resolve_open_auth(
        path,
        req.password.as_deref(),
        req.key_fingerprint.as_deref(),
    )?;

    if req.selected_indices.is_empty() {
        match &auth {
            Some(AuraAuth::MlKem(sk)) => archives::extract_with_secret(path, out_dir, sk)?,
            Some(AuraAuth::Password(pw)) => {
                archives::extract_with_password(path, out_dir, Some(pw))?
            }
            _ => archives::extract(path, out_dir)?,
        }
    } else if req.flat {
        match &auth {
            Some(AuraAuth::MlKem(sk)) => archives::extract_selected_flat_with_secret(
                path,
                out_dir,
                &req.selected_indices,
                sk,
                true,
            )?,
            Some(AuraAuth::Password(pw)) => archives::extract_selected_flat_ex(
                path,
                out_dir,
                &req.selected_indices,
                Some(pw),
                true,
            )?,
            _ => archives::extract_selected_flat_ex(
                path,
                out_dir,
                &req.selected_indices,
                None,
                true,
            )?,
        }
    } else {
        archives::extract_selected_with_auth_ref(
            path,
            out_dir,
            &req.selected_indices,
            auth.as_ref(),
        )?;
    }

    if req.remember_password {
        if let Some(ref pw) = req.password {
            if !pw.is_empty() {
                vault_ops::try_remember_password_after_op(path, pw);
            }
        }
    }

    Ok(ExtractResultDto {
        output_dir: req.output_dir,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

pub fn test_archive(req: ArchiveAuthReq) -> Result<VerifyResultDto, String> {
    let started = Instant::now();
    let path = Path::new(&req.path);
    let auth = vault_ops::resolve_open_auth(
        path,
        req.password.as_deref(),
        req.key_fingerprint.as_deref(),
    )?;

    if archives::is_aura(path) {
        let secret = to_aura_secret(auth.as_ref());
        let (index, _, _) = aura::open_index_secret(path, secret.as_ref())?;
        let chunks_verified = index.chunks.len();
        let total_orig_bytes = index.total_orig;
        aura::verify_aura_secret(path, &index, secret.as_ref())?;
        return Ok(VerifyResultDto {
            path: req.path,
            ok: true,
            message: format!(
                "BLAKE3 проверка пройдена: {chunks_verified} чанков, целостность 100%"
            ),
            chunks_verified,
            total_orig_bytes,
            elapsed_ms: started.elapsed().as_millis() as u64,
        });
    }

    match &auth {
        Some(AuraAuth::Password(pw)) => archives::test_archive_with_password(path, Some(pw))?,
        _ => archives::test_archive(path)?,
    }
    Ok(VerifyResultDto {
        path: req.path,
        ok: true,
        message: "Целостность архива подтверждена".to_string(),
        chunks_verified: 0,
        total_orig_bytes: 0,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

pub fn append_aura(req: AppendAuraReq) -> Result<ArchiveListingDto, String> {
    let path = Path::new(&req.path);
    if !archives::is_aura(path) {
        return Err("Дозапись и удаление записей поддерживаются только для формата .aura".into());
    }
    let auth = vault_ops::resolve_open_auth(
        path,
        req.password.as_deref(),
        req.key_fingerprint.as_deref(),
    )?;
    let secret = to_aura_secret(auth.as_ref());
    let method = CompressMethod::from_label(&req.method).unwrap_or(CompressMethod::Hybr);
    let add_paths: Vec<PathBuf> = req.add_files.iter().map(PathBuf::from).collect();

    aura::append_aura_secret_m_with_removals(
        path,
        &add_paths,
        req.level.min(22),
        secret.as_ref(),
        method,
        &req.remove_names,
    )?;

    list_archive(ArchiveAuthReq {
        path: req.path,
        password: req.password,
        key_fingerprint: req.key_fingerprint,
    })
}

pub fn rename_aura_entry(req: RenameAuraEntryReq) -> Result<ArchiveListingDto, String> {
    let path = Path::new(&req.path);
    if !archives::is_aura(path) {
        return Err("Переименование записей поддерживается только для формата .aura".into());
    }
    let auth = vault_ops::resolve_open_auth(
        path,
        req.password.as_deref(),
        req.key_fingerprint.as_deref(),
    )?;
    let secret = to_aura_secret(auth.as_ref());
    aura::rename_aura_secret_m(path, &req.old_name, &req.new_name, secret.as_ref())?;
    list_archive(ArchiveAuthReq {
        path: req.path,
        password: req.password,
        key_fingerprint: req.key_fingerprint,
    })
}

pub fn gc_aura(req: GcAuraReq) -> Result<GcResultDto, String> {
    let started = Instant::now();
    let path = Path::new(&req.path);
    if !archives::is_aura(path) {
        return Err("Сборка мусора (GC) поддерживается только для формата .aura".into());
    }
    let auth = vault_ops::resolve_open_auth(
        path,
        req.password.as_deref(),
        req.key_fingerprint.as_deref(),
    )?;
    let secret = to_aura_secret(auth.as_ref());
    let method = CompressMethod::from_label(&req.method).unwrap_or(CompressMethod::Hybr);
    let (new_size, old_size) =
        aura::gc_aura_secret(path, path, req.level.min(22), secret.as_ref(), method)?;
    Ok(GcResultDto {
        path: req.path,
        old_size,
        new_size,
        saved_bytes: old_size.saturating_sub(new_size),
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}

pub fn join_aura_volumes(req: JoinVolumesReq) -> Result<String, String> {
    let any = Path::new(&req.any_volume_path);
    let out = Path::new(&req.output_path);
    let (vols, _) = volumes::find_volumes(any)?;
    if vols.len() <= 1 {
        return Err("Указанный файл не является многотомным .aura архивом".into());
    }
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    volumes::join_volumes(&vols, out)?;
    Ok(req.output_path)
}
