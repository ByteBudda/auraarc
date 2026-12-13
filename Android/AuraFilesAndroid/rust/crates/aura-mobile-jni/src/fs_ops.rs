//! Native high-speed mobile filesystem engine for Android.
//!
//! Provides directory listing (enriched with AuraArc archive/encryption badges),
//! recursive search, category breakdown, storage telemetry, copy/move/delete/
//! rename/mkdir, and streaming BLAKE3 checksums.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct FsEntryDto {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    pub mtime_unix: u64,
    pub extension: String,
    pub category: String,
    pub is_archive: bool,
    pub is_aura: bool,
    pub aura_encrypted: bool,
    pub aura_is_kem: bool,
    pub children_count: Option<u64>,
}

#[derive(Debug, Serialize)]
pub struct DirListingDto {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<FsEntryDto>,
    pub total_dirs: usize,
    pub total_files: usize,
    pub total_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct StorageInfoDto {
    pub path: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub used_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct CategoryStatDto {
    pub category: String,
    pub count: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct CategoryScanDto {
    pub root: String,
    pub categories: Vec<CategoryStatDto>,
    pub recent_archives: Vec<FsEntryDto>,
    pub total_files: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Serialize)]
pub struct FileDetailsDto {
    pub entry: FsEntryDto,
    pub canonical_path: String,
    pub readonly: bool,
    pub blake3_hex: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ListDirReq {
    pub path: String,
    #[serde(default)]
    pub show_hidden: bool,
    #[serde(default = "default_sort")]
    pub sort_by: String,
    #[serde(default)]
    pub descending: bool,
}

fn default_sort() -> String {
    "name".to_string()
}

#[derive(Debug, Deserialize)]
pub struct SearchFilesReq {
    pub root: String,
    pub query: String,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default = "default_max_results")]
    pub max_results: usize,
    #[serde(default)]
    pub show_hidden: bool,
}

fn default_max_results() -> usize {
    200
}

#[derive(Debug, Deserialize)]
pub struct CategoryScanReq {
    pub root: String,
    #[serde(default = "default_max_depth")]
    pub max_depth: usize,
}

fn default_max_depth() -> usize {
    6
}

#[derive(Debug, Deserialize)]
pub struct PathReq {
    pub path: String,
}

#[derive(Debug, Deserialize)]
pub struct FileDetailsReq {
    pub path: String,
    #[serde(default)]
    pub compute_blake3: bool,
}

#[derive(Debug, Deserialize)]
pub struct RenameReq {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Deserialize)]
pub struct DeletePathsReq {
    pub paths: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct TransferPathsReq {
    pub sources: Vec<String>,
    pub dest_dir: String,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Debug, Serialize)]
pub struct BatchOpResultDto {
    pub processed: usize,
    pub errors: Vec<String>,
}

// ---------------------------------------------------------------------------
// Classification Helpers
// ---------------------------------------------------------------------------

pub fn classify_extension(ext: &str) -> &'static str {
    match ext {
        "aura" | "7z" | "zip" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "tbz2" | "xz" | "txz"
        | "zst" | "zstd" | "tzst" | "cab" | "cpio" | "lha" | "lzh" | "ar" | "jar" | "war"
        | "ear" => "archives",
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "heic" | "heif" | "avif" | "svg"
        | "raw" | "dng" | "ico" => "images",
        "mp4" | "mkv" | "webm" | "mov" | "avi" | "m4v" | "3gp" | "mts" | "flv" => "video",
        "mp3" | "flac" | "ogg" | "opus" | "wav" | "aac" | "m4a" | "wma" | "alac" => "audio",
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "ods" | "odp"
        | "txt" | "md" | "rtf" | "csv" | "epub" | "fb2" | "djvu" => "documents",
        "apk" | "apks" | "xapk" | "aab" => "apk",
        "rs" | "kt" | "kts" | "java" | "c" | "h" | "cpp" | "hpp" | "py" | "js" | "ts" | "tsx"
        | "json" | "xml" | "yaml" | "yml" | "toml" | "gradle" | "sh" | "html" | "css" | "sql" => {
            "code"
        }
        _ => "other",
    }
}

fn mtime_secs(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Fast O(1) check whether an extension is an archive format supported by
/// AuraArc Core (`aura-codec` + `aura-arc`) without touching disk I/O.
fn is_archive_extension(ext: &str) -> bool {
    matches!(
        ext,
        "aura"
            | "7z"
            | "zip"
            | "jar"
            | "war"
            | "ear"
            | "tar"
            | "tgz"
            | "tbz2"
            | "txz"
            | "tzst"
            | "gz"
            | "bz2"
            | "xz"
            | "zst"
            | "zstd"
            | "rar"
            | "cab"
            | "cpio"
            | "ar"
            | "lha"
            | "lzh"
    )
}

/// Ultra-fast 13-byte header peek strictly for `.aura` files to detect
/// Argon2id/XChaCha20 (`AURACR01`) vs ML-KEM-768 (`AURACR02`) without running
/// multi-volume directory scans or full-file backscans.
fn peek_aura_crypto_fast(path: &Path) -> (bool, bool) {
    let Ok(mut f) = fs::File::open(path) else {
        return (false, false);
    };
    let mut hdr = [0u8; 13];
    if f.read_exact(&mut hdr).is_err() {
        return (false, false);
    }
    if &hdr[..8] == b"AURACR02" && hdr[12] == 2 {
        (true, true)
    } else if &hdr[..8] == b"AURACR01" {
        (true, false)
    } else {
        (false, false)
    }
}

fn build_fs_entry_from_meta(
    path: &Path,
    name: String,
    meta: &fs::Metadata,
    is_symlink: bool,
    probe_children: bool,
) -> FsEntryDto {
    let is_dir = meta.is_dir();

    let extension = if is_dir {
        String::new()
    } else {
        path.extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    };

    let category = if is_dir {
        "folder".to_string()
    } else {
        classify_extension(&extension).to_string()
    };

    // Zero disk reads for 99.9% of files; only actual `.aura` files get a 13-byte peek!
    let (is_archive, is_aura, aura_encrypted, aura_is_kem) = if is_dir {
        (false, false, false, false)
    } else {
        let aura = extension == "aura";
        let archive = aura || is_archive_extension(&extension);
        let (enc, kem) = if aura {
            peek_aura_crypto_fast(path)
        } else {
            (false, false)
        };
        (archive, aura, enc, kem)
    };

    let children_count = if is_dir && probe_children {
        fs::read_dir(path).ok().map(|rd| rd.count() as u64)
    } else {
        None
    };

    FsEntryDto {
        name,
        path: path.to_string_lossy().to_string(),
        is_dir,
        is_symlink,
        size: if is_dir { 0 } else { meta.len() },
        mtime_unix: mtime_secs(meta),
        extension,
        category,
        is_archive,
        is_aura,
        aura_encrypted,
        aura_is_kem,
        children_count,
    }
}

pub fn build_fs_entry(path: &Path, probe_children: bool) -> Result<FsEntryDto, String> {
    let sym_meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let is_symlink = sym_meta.file_type().is_symlink();
    let meta = if is_symlink {
        fs::metadata(path).unwrap_or(sym_meta)
    } else {
        sym_meta
    };
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string_lossy().to_string());
    Ok(build_fs_entry_from_meta(
        path,
        name,
        &meta,
        is_symlink,
        probe_children,
    ))
}

// ---------------------------------------------------------------------------
// Operations
// ---------------------------------------------------------------------------

pub fn list_dir(req: ListDirReq) -> Result<DirListingDto, String> {
    let dir = Path::new(&req.path);
    let rd = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;

    let mut items: Vec<(String, FsEntryDto)> = Vec::new();
    let mut total_dirs = 0usize;
    let mut total_files = 0usize;
    let mut total_bytes = 0u64;

    for item in rd.flatten() {
        let fname = item.file_name();
        let name = fname.to_string_lossy().to_string();
        if !req.show_hidden && name.starts_with('.') {
            continue;
        }
        let p = item.path();
        // Single metadata syscall per entry (uses d_type from getdents64;
        // only follows symlink via fs::metadata when actually a symlink).
        let ft = item.file_type().ok();
        let is_symlink = ft.map(|t| t.is_symlink()).unwrap_or(false);
        let meta = if is_symlink {
            match fs::metadata(&p).or_else(|_| item.metadata()) {
                Ok(m) => m,
                Err(_) => continue,
            }
        } else {
            match item.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            }
        };

        // Do NOT count subfolder children during directory listing — avoids
        // opening every child folder across Android FUSE!
        let entry = build_fs_entry_from_meta(&p, name, &meta, is_symlink, false);
        if entry.is_dir {
            total_dirs += 1;
        } else {
            total_files += 1;
            total_bytes = total_bytes.saturating_add(entry.size);
        }
        let sort_key = entry.name.to_lowercase();
        items.push((sort_key, entry));
    }

    // Directories always come first; sort with precomputed lowercase key (zero allocs in comparator)
    let sort_by = req.sort_by.as_str();
    let desc = req.descending;
    items.sort_unstable_by(|(ka, a), (kb, b)| {
        if a.is_dir != b.is_dir {
            return b.is_dir.cmp(&a.is_dir);
        }
        let ord = match sort_by {
            "size" => a.size.cmp(&b.size).then_with(|| ka.cmp(kb)),
            "date" | "mtime" => a.mtime_unix.cmp(&b.mtime_unix).then_with(|| ka.cmp(kb)),
            "type" | "ext" => a.extension.cmp(&b.extension).then_with(|| ka.cmp(kb)),
            _ => ka.cmp(kb),
        };
        if desc {
            ord.reverse()
        } else {
            ord
        }
    });

    let entries: Vec<FsEntryDto> = items.into_iter().map(|(_, e)| e).collect();
    let parent = dir
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .filter(|s| !s.is_empty());

    Ok(DirListingDto {
        path: dir.to_string_lossy().to_string(),
        parent,
        entries,
        total_dirs,
        total_files,
        total_bytes,
    })
}

pub fn storage_info(path_str: &str) -> Result<StorageInfoDto, String> {
    let path = Path::new(path_str);
    #[cfg(unix)]
    {
        let mut cur = path;
        loop {
            if let Ok(cpath) = std::ffi::CString::new(cur.as_os_str().as_encoded_bytes()) {
                let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
                if unsafe { libc::statvfs(cpath.as_ptr(), stat.as_mut_ptr()) } == 0 {
                    let s = unsafe { stat.assume_init() };
                    let frsize = s.f_frsize as u64;
                    let total = (s.f_blocks as u64).saturating_mul(frsize);
                    let free = (s.f_bavail as u64).saturating_mul(frsize);
                    let used = total.saturating_sub(free);
                    return Ok(StorageInfoDto {
                        path: path_str.to_string(),
                        total_bytes: total,
                        free_bytes: free,
                        used_bytes: used,
                    });
                }
            }
            match cur.parent() {
                Some(p) => cur = p,
                None => break,
            }
        }
    }
    let free = auraarc_core::disk::free_disk_bytes(path).unwrap_or(0);
    Ok(StorageInfoDto {
        path: path_str.to_string(),
        total_bytes: free,
        free_bytes: free,
        used_bytes: 0,
    })
}

pub fn search_files(
    req: SearchFilesReq,
    cancel: Arc<AtomicBool>,
) -> Result<Vec<FsEntryDto>, String> {
    let root = Path::new(&req.root);
    let q = req.query.trim().to_lowercase();
    let cat_filter = req.category.as_deref().map(str::to_lowercase);
    let mut results = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    const MAX_DEPTH: usize = 16;

    while let Some((dir, depth)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) || results.len() >= req.max_results {
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for item in rd.flatten() {
            if cancel.load(Ordering::Relaxed) || results.len() >= req.max_results {
                break;
            }
            let p = item.path();
            let name = item.file_name().to_string_lossy().to_string();
            if !req.show_hidden && name.starts_with('.') {
                continue;
            }
            let Ok(ft) = item.file_type() else {
                continue;
            };
            if ft.is_dir() && !ft.is_symlink() {
                if depth < MAX_DEPTH && !is_heavy_android_cache_dir(&p, &name) {
                    stack.push((p.clone(), depth + 1));
                }
                if cat_filter.is_some() {
                    continue;
                }
            }
            if let Some(ref cf) = cat_filter {
                let ext = p
                    .extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                if classify_extension(&ext) != cf.as_str() {
                    continue;
                }
            }
            let name_matches = q.is_empty() || name.to_lowercase().contains(&q);
            if !name_matches {
                continue;
            }
            if let Ok(meta) = item.metadata() {
                let entry = build_fs_entry_from_meta(&p, name, &meta, ft.is_symlink(), false);
                results.push(entry);
            }
        }
    }
    Ok(results)
}

/// Skip massive Android app cache/internal subtrees during dashboard/category crawls
/// (users can still browse into Android/ manually in the File Browser).
fn is_heavy_android_cache_dir(path: &Path, name: &str) -> bool {
    if name == ".thumbnails" || name == "cache" || name == "Cache" {
        return true;
    }
    if name == "data" || name == "obb" {
        if let Some(parent_name) = path.parent().and_then(|p| p.file_name()) {
            if parent_name == "Android" {
                return true;
            }
        }
    }
    false
}

pub fn scan_categories(
    req: CategoryScanReq,
    cancel: Arc<AtomicBool>,
) -> Result<CategoryScanDto, String> {
    let root = Path::new(&req.root);
    let mut counts: HashMap<&'static str, (u64, u64)> = HashMap::new();
    for cat in [
        "archives",
        "documents",
        "images",
        "video",
        "audio",
        "apk",
        "code",
        "other",
    ] {
        counts.insert(cat, (0, 0));
    }

    let mut archives_found: Vec<FsEntryDto> = Vec::new();
    let mut total_files = 0u64;
    let mut total_bytes = 0u64;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    const MAX_SCAN_FILES: u64 = 25_000;

    while let Some((dir, depth)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) || total_files >= MAX_SCAN_FILES {
            break;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for item in rd.flatten() {
            if cancel.load(Ordering::Relaxed) || total_files >= MAX_SCAN_FILES {
                break;
            }
            let name = item.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let p = item.path();
            let Ok(ft) = item.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if depth < req.max_depth && !is_heavy_android_cache_dir(&p, &name) {
                    stack.push((p, depth + 1));
                }
                continue;
            }
            if let Ok(meta) = item.metadata() {
                let sz = meta.len();
                let ext = p
                    .extension()
                    .map(|e| e.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                let cat = classify_extension(&ext);
                let slot = counts.entry(cat).or_insert((0, 0));
                slot.0 += 1;
                slot.1 = slot.1.saturating_add(sz);
                total_files += 1;
                total_bytes = total_bytes.saturating_add(sz);

                if cat == "archives" && archives_found.len() < 40 {
                    archives_found.push(build_fs_entry_from_meta(&p, name, &meta, false, false));
                }
            }
        }
    }

    archives_found.sort_by(|a, b| b.mtime_unix.cmp(&a.mtime_unix));
    archives_found.truncate(12);

    let ordered_cats = [
        "archives",
        "documents",
        "images",
        "video",
        "audio",
        "apk",
        "code",
        "other",
    ];
    let categories = ordered_cats
        .iter()
        .map(|&c| {
            let (count, bytes) = counts.get(c).copied().unwrap_or((0, 0));
            CategoryStatDto {
                category: c.to_string(),
                count,
                total_bytes: bytes,
            }
        })
        .collect();

    Ok(CategoryScanDto {
        root: req.root,
        categories,
        recent_archives: archives_found,
        total_files,
        total_bytes,
    })
}

pub fn create_dir(path: &str) -> Result<FsEntryDto, String> {
    let p = Path::new(path);
    fs::create_dir_all(p).map_err(|e| format!("{path}: {e}"))?;
    build_fs_entry(p, true)
}

pub fn rename_path(from: &str, to: &str) -> Result<FsEntryDto, String> {
    let src = Path::new(from);
    let dst = Path::new(to);
    if !src.exists() {
        return Err(format!("Исходный путь не найден: {from}"));
    }
    if dst.exists() {
        return Err(format!("Файл или папка уже существует: {to}"));
    }
    fs::rename(src, dst).map_err(|e| format!("Переименование: {e}"))?;
    build_fs_entry(dst, true)
}

pub fn delete_paths(paths: &[String]) -> Result<BatchOpResultDto, String> {
    let mut processed = 0usize;
    let mut errors = Vec::new();
    for p_str in paths {
        let p = Path::new(p_str);
        let res = if p.is_dir() && !p.is_symlink() {
            fs::remove_dir_all(p)
        } else {
            fs::remove_file(p)
        };
        match res {
            Ok(()) => processed += 1,
            Err(e) => errors.push(format!("{p_str}: {e}")),
        }
    }
    Ok(BatchOpResultDto { processed, errors })
}

fn unique_dest(dest_dir: &Path, name: &std::ffi::OsStr, overwrite: bool) -> PathBuf {
    let candidate = dest_dir.join(name);
    if overwrite || !candidate.exists() {
        return candidate;
    }
    let stem = Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| name.to_string_lossy().to_string());
    let ext = Path::new(name)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    for i in 1..10_000 {
        let c = dest_dir.join(format!("{stem} ({i}){ext}"));
        if !c.exists() {
            return c;
        }
    }
    candidate
}

fn copy_recursive(src: &Path, dst: &Path, cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Операция отменена".into());
    }
    let meta = fs::symlink_metadata(src).map_err(|e| format!("{}: {e}", src.display()))?;
    if meta.is_dir() {
        fs::create_dir_all(dst).map_err(|e| format!("{}: {e}", dst.display()))?;
        for item in fs::read_dir(src).map_err(|e| format!("{}: {e}", src.display()))? {
            let item = item.map_err(|e| e.to_string())?;
            copy_recursive(&item.path(), &dst.join(item.file_name()), cancel)?;
        }
    } else {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::copy(src, dst)
            .map(|_| ())
            .map_err(|e| format!("{} → {}: {e}", src.display(), dst.display()))?;
    }
    Ok(())
}

pub fn copy_paths(
    req: TransferPathsReq,
    cancel: Arc<AtomicBool>,
) -> Result<BatchOpResultDto, String> {
    let dest_dir = Path::new(&req.dest_dir);
    fs::create_dir_all(dest_dir).map_err(|e| format!("{}: {e}", dest_dir.display()))?;
    let mut processed = 0usize;
    let mut errors = Vec::new();
    for s in &req.sources {
        if cancel.load(Ordering::Relaxed) {
            errors.push("Операция отменена".into());
            break;
        }
        let src = Path::new(s);
        let Some(name) = src.file_name() else {
            errors.push(format!("Некорректный путь: {s}"));
            continue;
        };
        let dst = unique_dest(dest_dir, name, req.overwrite);
        if dst.starts_with(src) && src.is_dir() {
            errors.push(format!("Нельзя копировать папку внутрь себя: {s}"));
            continue;
        }
        match copy_recursive(src, &dst, &cancel) {
            Ok(()) => processed += 1,
            Err(e) => errors.push(e),
        }
    }
    Ok(BatchOpResultDto { processed, errors })
}

pub fn move_paths(
    req: TransferPathsReq,
    cancel: Arc<AtomicBool>,
) -> Result<BatchOpResultDto, String> {
    let dest_dir = Path::new(&req.dest_dir);
    fs::create_dir_all(dest_dir).map_err(|e| format!("{}: {e}", dest_dir.display()))?;
    let mut processed = 0usize;
    let mut errors = Vec::new();
    for s in &req.sources {
        if cancel.load(Ordering::Relaxed) {
            errors.push("Операция отменена".into());
            break;
        }
        let src = Path::new(s);
        let Some(name) = src.file_name() else {
            errors.push(format!("Некорректный путь: {s}"));
            continue;
        };
        let dst = unique_dest(dest_dir, name, req.overwrite);
        if dst == src {
            processed += 1;
            continue;
        }
        if dst.starts_with(src) && src.is_dir() {
            errors.push(format!("Нельзя переместить папку внутрь себя: {s}"));
            continue;
        }
        // Fast rename if same filesystem; fallback to copy + remove across mount points
        match fs::rename(src, &dst) {
            Ok(()) => processed += 1,
            Err(_) => match copy_recursive(src, &dst, &cancel) {
                Ok(()) => {
                    let rm = if src.is_dir() {
                        fs::remove_dir_all(src)
                    } else {
                        fs::remove_file(src)
                    };
                    match rm {
                        Ok(()) => processed += 1,
                        Err(e) => errors.push(format!("Скопировано, но не удалён оригинал: {e}")),
                    }
                }
                Err(e) => errors.push(e),
            },
        }
    }
    Ok(BatchOpResultDto { processed, errors })
}

pub fn file_details(req: FileDetailsReq) -> Result<FileDetailsDto, String> {
    let path = Path::new(&req.path);
    let entry = build_fs_entry(path, true)?;
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    let canonical_path = fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_string();

    let blake3_hex = if req.compute_blake3 && !entry.is_dir {
        let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
        let mut hasher = blake3::Hasher::new();
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = f.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Some(hasher.finalize().to_hex().to_string())
    } else {
        None
    };

    Ok(FileDetailsDto {
        entry,
        canonical_path,
        readonly: meta.permissions().readonly(),
        blake3_hex,
    })
}
