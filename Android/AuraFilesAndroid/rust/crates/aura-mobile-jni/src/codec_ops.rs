//! Direct Aura Codec (HYBR) diagnostics, FastCDC analysis, Reed-Solomon FEC
//! check, and on-device compression benchmark for the mobile Codec Lab.

use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::Instant;

use aura_codec::{block, cdc, fec};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize)]
pub struct CodecInfoDto {
    pub engine_version: String,
    pub hybr_magic: String,
    pub hybr_format_version: u8,
    pub codecs: Vec<String>,
    pub transforms: Vec<String>,
    pub fastcdc_min_kb: usize,
    pub fastcdc_avg_kb: usize,
    pub fastcdc_max_kb: usize,
    pub fec_max_shards: usize,
    pub encryption_modes: Vec<String>,
    pub read_formats: Vec<String>,
    pub write_formats: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct HybrProbeFileReq {
    pub path: String,
    #[serde(default = "default_hybr_level")]
    pub level: u32,
    #[serde(default = "default_sample_mb")]
    pub max_sample_mb: usize,
}

fn default_hybr_level() -> u32 {
    5
}
fn default_sample_mb() -> usize {
    4
}

#[derive(Debug, Serialize)]
pub struct HybrProbeResultDto {
    pub path: String,
    pub sample_bytes: usize,
    pub hybr_level: u32,
    pub compressed_bytes: usize,
    pub ratio_percent: f64,
    pub encode_ms: u64,
    pub decode_ms: u64,
    pub encode_mb_s: f64,
    pub decode_mb_s: f64,
    pub blake3_verified: bool,
    pub probe_stats: String,
    pub cdc_chunks: usize,
    pub cdc_unique_chunks: usize,
    pub cdc_dedup_savings_percent: f64,
    pub fec_verified: bool,
}

pub fn codec_info() -> CodecInfoDto {
    CodecInfoDto {
        engine_version: env!("CARGO_PKG_VERSION").to_string(),
        hybr_magic: String::from_utf8_lossy(&block::MAGIC).to_string(),
        hybr_format_version: block::FORMAT_VERSION,
        codecs: vec![
            "RAW".into(),
            "ZSTD".into(),
            "rANS-O0".into(),
            "rANS-O1".into(),
            "tANS".into(),
        ],
        transforms: vec![
            "Split-LZ".into(),
            "BCJ-x86".into(),
            "BCJ2".into(),
            "BCJ2-RIP".into(),
            "Delta 1..4".into(),
            "WordDelta u16/u32/u64".into(),
            "PNG/ZIP Preflate".into(),
        ],
        fastcdc_min_kb: cdc::CHUNK_MIN / 1024,
        fastcdc_avg_kb: cdc::CHUNK_AVG / 1024,
        fastcdc_max_kb: cdc::CHUNK_MAX / 1024,
        fec_max_shards: fec::MAX_SHARDS,
        encryption_modes: vec![
            "Argon2id + XChaCha20-Poly1305".into(),
            "ML-KEM-768 (FIPS 203) Post-Quantum".into(),
            "BLAKE3 Keyed-MAC Sealed Footer".into(),
        ],
        read_formats: vec![
            "aura".into(),
            "7z".into(),
            "zip".into(),
            "jar".into(),
            "tar".into(),
            "tar.gz".into(),
            "tar.bz2".into(),
            "tar.xz".into(),
            "tar.zst".into(),
            "rar".into(),
            "cab".into(),
            "ar".into(),
            "lha".into(),
        ],
        write_formats: vec![
            "aura".into(),
            "7z".into(),
            "zip".into(),
            "tar".into(),
            "tar.gz".into(),
            "tar.bz2".into(),
            "tar.xz".into(),
            "tar.zst".into(),
        ],
    }
}

pub fn probe_file_hybr(req: HybrProbeFileReq) -> Result<HybrProbeResultDto, String> {
    let path = Path::new(&req.path);
    if !path.is_file() {
        return Err(format!("Файл не найден: {}", req.path));
    }
    let cap = req.max_sample_mb.clamp(1, 16) * 1024 * 1024;
    let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut data = Vec::new();
    f.take(cap as u64)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.is_empty() {
        return Err("Файл пустой — нечего анализировать".into());
    }

    let hybr_level = req.level.clamp(1, 9);
    let hint = detect_block_hint(path);
    let probe_stats = block::debug_probe_stats(&data, hint);

    // FastCDC chunking & BLAKE3 dedup probe
    let cuts = cdc::cut(&data);
    let mut seen_hashes = HashSet::new();
    let mut unique_bytes = 0usize;
    for &(off, len) in &cuts {
        let h = blake3::hash(&data[off..off + len]);
        if seen_hashes.insert(*h.as_bytes()) {
            unique_bytes += len;
        }
    }
    let cdc_dedup_savings = if !data.is_empty() {
        ((1.0 - (unique_bytes as f64 / data.len() as f64)) * 1000.0).round() / 10.0
    } else {
        0.0
    };

    // HYBR block encode + decode + bit-for-bit BLAKE3 check
    let orig_hash = blake3::hash(&data);
    let t_enc = Instant::now();
    let compressed = block::compress_block_hybr_with_hint(&data, hybr_level, hint)?;
    let enc_secs = t_enc.elapsed().as_secs_f64().max(1e-6);
    let encode_ms = t_enc.elapsed().as_millis() as u64;

    let t_dec = Instant::now();
    let restored = block::decompress_block(&compressed)?;
    let dec_secs = t_dec.elapsed().as_secs_f64().max(1e-6);
    let decode_ms = t_dec.elapsed().as_millis() as u64;
    let blake3_verified = restored.len() == data.len() && blake3::hash(&restored) == orig_hash;

    // Reed-Solomon FEC quick verification on up to 64 KiB slice (k=4, m=2)
    let fec_slice = &data[..data.len().min(64 * 1024)];
    let fec_verified = match fec::encode(fec_slice, 4, 2) {
        Ok((shard_len, shards)) => {
            let mut damaged: Vec<Option<Vec<u8>>> = shards.into_iter().map(Some).collect();
            if damaged.len() >= 3 {
                damaged[0] = None;
                damaged[2] = None;
            }
            fec::decode(shard_len, &damaged, 4, 2)
                .ok()
                .and_then(|restored_shards| {
                    fec::shards_to_data(shard_len, &restored_shards, fec_slice.len()).ok()
                })
                .map(|rec| rec == fec_slice)
                .unwrap_or(false)
        }
        Err(_) => false,
    };

    let mb = data.len() as f64 / (1024.0 * 1024.0);
    let ratio_percent = ((compressed.len() as f64 / data.len() as f64) * 1000.0).round() / 10.0;

    Ok(HybrProbeResultDto {
        path: req.path,
        sample_bytes: data.len(),
        hybr_level,
        compressed_bytes: compressed.len(),
        ratio_percent,
        encode_ms,
        decode_ms,
        encode_mb_s: ((mb / enc_secs) * 10.0).round() / 10.0,
        decode_mb_s: ((mb / dec_secs) * 10.0).round() / 10.0,
        blake3_verified,
        probe_stats,
        cdc_chunks: cuts.len(),
        cdc_unique_chunks: seen_hashes.len(),
        cdc_dedup_savings_percent: cdc_dedup_savings,
        fec_verified,
    })
}

fn detect_block_hint(path: &Path) -> block::BlockHint {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "so" | "exe" | "dll" | "elf" | "bin" | "o" => block::BlockHint::Code,
        "txt" | "md" | "json" | "xml" | "rs" | "kt" | "java" | "csv" | "log" | "html" | "css"
        | "js" | "ts" | "py" | "yaml" | "toml" => block::BlockHint::Text,
        "png" | "zip" | "apk" | "jar" => block::BlockHint::Deflate,
        "wav" | "pcm" | "bmp" | "tif" | "tiff" => block::BlockHint::RawMedia,
        _ => block::BlockHint::Generic,
    }
}
