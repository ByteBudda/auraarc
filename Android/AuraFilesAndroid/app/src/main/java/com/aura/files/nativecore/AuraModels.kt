package com.aura.files.nativecore

import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable

@Serializable
data class ApiEnvelope<T>(
    val ok: Boolean,
    val data: T? = null,
    val error: String? = null,
)

// ---------------------------------------------------------------------------
// Progress
// ---------------------------------------------------------------------------

@Serializable
data class ProgressEvent(
    @SerialName("op_id") val opId: String,
    val stage: String,
    val file: String,
    val index: Long,
    @SerialName("bytes_done") val bytesDone: Long,
    @SerialName("file_size") val fileSize: Long? = null,
    @SerialName("file_bytes_done") val fileBytesDone: Long = 0L,
    val done: Boolean = false,
)

// ---------------------------------------------------------------------------
// HYBR Codec Info & Lab Diagnostics
// ---------------------------------------------------------------------------

@Serializable
data class CodecInfo(
    @SerialName("engine_version") val engineVersion: String,
    @SerialName("hybr_magic") val hybrMagic: String,
    @SerialName("hybr_format_version") val hybrFormatVersion: Int,
    val codecs: List<String>,
    val transforms: List<String>,
    @SerialName("fastcdc_min_kb") val fastCdcMinKb: Int,
    @SerialName("fastcdc_avg_kb") val fastCdcAvgKb: Int,
    @SerialName("fastcdc_max_kb") val fastCdcMaxKb: Int,
    @SerialName("fec_max_shards") val fecMaxShards: Int,
    @SerialName("encryption_modes") val encryptionModes: List<String>,
    @SerialName("read_formats") val readFormats: List<String>,
    @SerialName("write_formats") val writeFormats: List<String>,
)

@Serializable
data class HybrProbeRequest(
    val path: String,
    val level: Int = 5,
    @SerialName("max_sample_mb") val maxSampleMb: Int = 4,
)

@Serializable
data class HybrProbeResult(
    val path: String,
    @SerialName("sample_bytes") val sampleBytes: Long,
    @SerialName("hybr_level") val hybrLevel: Int,
    @SerialName("compressed_bytes") val compressedBytes: Long,
    @SerialName("ratio_percent") val ratioPercent: Double,
    @SerialName("encode_ms") val encodeMs: Long,
    @SerialName("decode_ms") val decodeMs: Long,
    @SerialName("encode_mb_s") val encodeMbS: Double,
    @SerialName("decode_mb_s") val decodeMbS: Double,
    @SerialName("blake3_verified") val blake3Verified: Boolean,
    @SerialName("probe_stats") val probeStats: String,
    @SerialName("cdc_chunks") val cdcChunks: Int,
    @SerialName("cdc_unique_chunks") val cdcUniqueChunks: Int,
    @SerialName("cdc_dedup_savings_percent") val cdcDedupSavingsPercent: Double,
    @SerialName("fec_verified") val fecVerified: Boolean,
)

// ---------------------------------------------------------------------------
// Filesystem
// ---------------------------------------------------------------------------

@Serializable
data class FsEntry(
    val name: String,
    val path: String,
    @SerialName("is_dir") val isDir: Boolean,
    @SerialName("is_symlink") val isSymlink: Boolean = false,
    val size: Long = 0L,
    @SerialName("mtime_unix") val mtimeUnix: Long = 0L,
    val extension: String = "",
    val category: String = "other",
    @SerialName("is_archive") val isArchive: Boolean = false,
    @SerialName("is_aura") val isAura: Boolean = false,
    @SerialName("aura_encrypted") val auraEncrypted: Boolean = false,
    @SerialName("aura_is_kem") val auraIsKem: Boolean = false,
    @SerialName("children_count") val childrenCount: Long? = null,
)

@Serializable
data class DirListing(
    val path: String,
    val parent: String? = null,
    val entries: List<FsEntry>,
    @SerialName("total_dirs") val totalDirs: Int,
    @SerialName("total_files") val totalFiles: Int,
    @SerialName("total_bytes") val totalBytes: Long,
)

@Serializable
data class StorageInfo(
    val path: String,
    @SerialName("total_bytes") val totalBytes: Long,
    @SerialName("free_bytes") val freeBytes: Long,
    @SerialName("used_bytes") val usedBytes: Long,
)

@Serializable
data class CategoryStat(
    val category: String,
    val count: Long,
    @SerialName("total_bytes") val totalBytes: Long,
)

@Serializable
data class CategoryScan(
    val root: String,
    val categories: List<CategoryStat>,
    @SerialName("recent_archives") val recentArchives: List<FsEntry>,
    @SerialName("total_files") val totalFiles: Long,
    @SerialName("total_bytes") val totalBytes: Long,
)

@Serializable
data class FileDetails(
    val entry: FsEntry,
    @SerialName("canonical_path") val canonicalPath: String,
    val readonly: Boolean,
    @SerialName("blake3_hex") val blake3Hex: String? = null,
)

@Serializable
data class BatchOpResult(
    val processed: Int,
    val errors: List<String>,
)

@Serializable
data class ListDirRequest(
    val path: String,
    @SerialName("show_hidden") val showHidden: Boolean = false,
    @SerialName("sort_by") val sortBy: String = "name",
    val descending: Boolean = false,
)

@Serializable
data class SearchFilesRequest(
    val root: String,
    val query: String,
    val category: String? = null,
    @SerialName("max_results") val maxResults: Int = 200,
    @SerialName("show_hidden") val showHidden: Boolean = false,
)

@Serializable
data class CategoryScanRequest(
    val root: String,
    @SerialName("max_depth") val maxDepth: Int = 5,
)

@Serializable
data class PathRequest(val path: String)

@Serializable
data class FileDetailsRequest(
    val path: String,
    @SerialName("compute_blake3") val computeBlake3: Boolean = true,
)

@Serializable
data class RenameRequest(val from: String, val to: String)

@Serializable
data class DeletePathsRequest(val paths: List<String>)

@Serializable
data class TransferPathsRequest(
    val sources: List<String>,
    @SerialName("dest_dir") val destDir: String,
    val overwrite: Boolean = false,
)

// ---------------------------------------------------------------------------
// Archives (AuraArc Core)
// ---------------------------------------------------------------------------

@Serializable
data class ArchiveProbe(
    val path: String,
    val format: String,
    @SerialName("method_name") val methodName: String,
    @SerialName("is_aura") val isAura: Boolean,
    val encrypted: Boolean,
    @SerialName("is_kem") val isKem: Boolean,
    @SerialName("crypto_mode") val cryptoMode: String,
    @SerialName("archive_uid") val archiveUid: String? = null,
    @SerialName("has_dedup") val hasDedup: Boolean = false,
    @SerialName("has_fec") val hasFec: Boolean = false,
    @SerialName("has_raw_chunks") val hasRawChunks: Boolean = false,
    @SerialName("is_multivolume") val isMultivolume: Boolean = false,
    @SerialName("volume_count") val volumeCount: Int = 1,
    @SerialName("volume_paths") val volumePaths: List<String> = emptyList(),
    @SerialName("file_size") val fileSize: Long = 0L,
    @SerialName("vault_unlocked") val vaultUnlocked: Boolean = false,
    @SerialName("vault_bound_key_fingerprint") val vaultBoundKeyFingerprint: String? = null,
    @SerialName("vault_has_saved_password") val vaultHasSavedPassword: Boolean = false,
    @SerialName("can_auto_unlock") val canAutoUnlock: Boolean = false,
)

@Serializable
data class ArchiveEntryItem(
    val index: Int,
    val path: String,
    val name: String,
    @SerialName("is_dir") val isDir: Boolean,
    val size: Long,
    val packed: Long,
    @SerialName("mtime_unix") val mtimeUnix: Long? = null,
    @SerialName("ratio_percent") val ratioPercent: Double = 100.0,
)

@Serializable
data class ArchiveListing(
    val probe: ArchiveProbe,
    val entries: List<ArchiveEntryItem>,
    @SerialName("total_files") val totalFiles: Int,
    @SerialName("total_dirs") val totalDirs: Int,
    @SerialName("total_size") val totalSize: Long,
    @SerialName("total_packed") val totalPacked: Long,
    @SerialName("compression_ratio") val compressionRatio: Double,
    @SerialName("tombstones_count") val tombstonesCount: Int = 0,
    @SerialName("chunk_count") val chunkCount: Int = 0,
    @SerialName("smart_root_dir") val smartRootDir: String? = null,
)

@Serializable
data class ArchiveAuthRequest(
    val path: String,
    val password: String? = null,
    @SerialName("key_fingerprint") val keyFingerprint: String? = null,
)

@Serializable
data class CompressRequest(
    val sources: List<String>,
    @SerialName("output_path") val outputPath: String,
    val format: String = "aura",
    val level: Int = 9,
    val method: String = "hybr",
    val dedup: Boolean = false,
    @SerialName("volume_size_mb") val volumeSizeMb: Long? = null,
    @SerialName("auth_mode") val authMode: String = "none",
    val password: String? = null,
    @SerialName("key_fingerprint") val keyFingerprint: String? = null,
    @SerialName("remember_in_vault") val rememberInVault: Boolean = false,
)

@Serializable
data class CompressResult(
    @SerialName("output_path") val outputPath: String,
    val format: String,
    @SerialName("archive_size") val archiveSize: Long,
    @SerialName("volume_paths") val volumePaths: List<String>,
    @SerialName("archive_uid") val archiveUid: String? = null,
    @SerialName("elapsed_ms") val elapsedMs: Long,
)

@Serializable
data class ExtractRequest(
    val path: String,
    @SerialName("output_dir") val outputDir: String,
    @SerialName("selected_indices") val selectedIndices: List<Int> = emptyList(),
    val flat: Boolean = false,
    val password: String? = null,
    @SerialName("key_fingerprint") val keyFingerprint: String? = null,
    @SerialName("remember_password") val rememberPassword: Boolean = false,
)

@Serializable
data class ExtractResult(
    @SerialName("output_dir") val outputDir: String,
    @SerialName("elapsed_ms") val elapsedMs: Long,
)

@Serializable
data class VerifyResult(
    val path: String,
    val ok: Boolean,
    val message: String,
    @SerialName("chunks_verified") val chunksVerified: Int,
    @SerialName("total_orig_bytes") val totalOrigBytes: Long,
    @SerialName("elapsed_ms") val elapsedMs: Long,
)

@Serializable
data class AppendAuraRequest(
    val path: String,
    @SerialName("add_files") val addFiles: List<String> = emptyList(),
    @SerialName("remove_names") val removeNames: List<String> = emptyList(),
    val level: Int = 9,
    val method: String = "hybr",
    val password: String? = null,
    @SerialName("key_fingerprint") val keyFingerprint: String? = null,
)

@Serializable
data class RenameAuraEntryRequest(
    val path: String,
    @SerialName("old_name") val oldName: String,
    @SerialName("new_name") val newName: String,
    val password: String? = null,
    @SerialName("key_fingerprint") val keyFingerprint: String? = null,
)

@Serializable
data class GcAuraRequest(
    val path: String,
    val level: Int = 9,
    val method: String = "hybr",
    val password: String? = null,
    @SerialName("key_fingerprint") val keyFingerprint: String? = null,
)

@Serializable
data class GcResult(
    val path: String,
    @SerialName("old_size") val oldSize: Long,
    @SerialName("new_size") val newSize: Long,
    @SerialName("saved_bytes") val savedBytes: Long,
    @SerialName("elapsed_ms") val elapsedMs: Long,
)

@Serializable
data class JoinVolumesRequest(
    @SerialName("any_volume_path") val anyVolumePath: String,
    @SerialName("output_path") val outputPath: String,
)

// ---------------------------------------------------------------------------
// ML-KEM-768 Key & Password Vault
// ---------------------------------------------------------------------------

@Serializable
data class VaultStatus(
    val exists: Boolean,
    val unlocked: Boolean,
    val path: String,
    @SerialName("key_count") val keyCount: Int = 0,
    @SerialName("binding_count") val bindingCount: Int = 0,
    @SerialName("password_count") val passwordCount: Int = 0,
    @SerialName("default_fingerprint") val defaultFingerprint: String? = null,
)

@Serializable
data class KeyCard(
    val id: String,
    val label: String,
    val fingerprint: String,
    @SerialName("param_set") val paramSet: String,
    val role: String,
    @SerialName("has_private") val hasPrivate: Boolean,
    @SerialName("created_at") val createdAt: Long,
    @SerialName("last_used_at") val lastUsedAt: Long,
    @SerialName("is_default") val isDefault: Boolean,
    val notes: String = "",
    @SerialName("binding_count") val bindingCount: Int = 0,
    @SerialName("public_key_b64") val publicKeyB64: String,
)

@Serializable
data class ArchiveBindingItem(
    @SerialName("archive_uid") val archiveUid: String,
    @SerialName("last_known_path") val lastKnownPath: String,
    @SerialName("key_fingerprint") val keyFingerprint: String,
    @SerialName("key_label") val keyLabel: String? = null,
    @SerialName("updated_at") val updatedAt: Long,
)

@Serializable
data class SavedPasswordItem(
    val index: Int,
    @SerialName("archive_id") val archiveId: String,
    @SerialName("last_known_path") val lastKnownPath: String,
    @SerialName("updated_at") val updatedAt: Long,
    @SerialName("password_preview_len") val passwordPreviewLen: Int,
)

@Serializable
data class ExportedPublicKey(
    val fingerprint: String,
    val label: String,
    @SerialName("public_key_b64") val publicKeyB64: String,
    @SerialName("output_path") val outputPath: String? = null,
)

@Serializable
data class VaultPathRequest(@SerialName("vault_path") val vaultPath: String)

@Serializable
data class VaultPasswordRequest(
    @SerialName("vault_path") val vaultPath: String,
    @SerialName("master_password") val masterPassword: String,
)

@Serializable
data class ChangeMasterPasswordRequest(@SerialName("new_password") val newPassword: String)

@Serializable
data class GenerateKeypairRequest(
    val label: String,
    val notes: String = "",
    @SerialName("set_default") val setDefault: Boolean = false,
)

@Serializable
data class ImportKeyFileRequest(
    val path: String,
    val label: String,
    @SerialName("set_default") val setDefault: Boolean = false,
)

@Serializable
data class ImportPublicKeyB64Request(
    val label: String,
    @SerialName("public_key_b64") val publicKeyB64: String,
    val notes: String = "",
)

@Serializable
data class FingerprintRequest(val fingerprint: String)

@Serializable
data class ExportKeyRequest(
    val fingerprint: String,
    @SerialName("output_path") val outputPath: String? = null,
)

@Serializable
data class BindArchiveRequest(
    @SerialName("archive_path") val archivePath: String,
    @SerialName("key_fingerprint") val keyFingerprint: String,
)

@Serializable
data class RememberPasswordRequest(
    @SerialName("archive_path") val archivePath: String,
    val password: String,
)

@Serializable
data class RemovePasswordRequest(val index: Int)
