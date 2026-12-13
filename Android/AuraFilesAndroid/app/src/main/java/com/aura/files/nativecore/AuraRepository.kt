package com.aura.files.nativecore

import com.aura.files.ui.i18n.AuraI18n
import com.aura.files.ui.i18n.AuraStrings
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.withContext
import kotlinx.serialization.KSerializer
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.builtins.serializer
import kotlinx.serialization.json.Json
import java.util.UUID

data class ActiveOperation(
    val opId: String,
    val title: String,
    val stage: String = "",
    val file: String = "",
    val index: Long = 0L,
    val bytesDone: Long = 0L,
    val fileSize: Long? = null,
    val fileBytesDone: Long = 0L,
    val cancelling: Boolean = false,
)

/**
 * Suspend / Flow repository wrapping [AuraNativeBridge] on [Dispatchers.IO].
 */
class AuraRepository(private val appDataDir: String) {
    @Volatile
    var stringsProvider: () -> AuraStrings = { AuraI18n.resolveCode("system") }

    private val s: AuraStrings
        get() = stringsProvider()

    private val json = Json {
        ignoreUnknownKeys = true
        encodeDefaults = true
        explicitNulls = false
    }

    private val _activeOperation = MutableStateFlow<ActiveOperation?>(null)
    val activeOperation: StateFlow<ActiveOperation?> = _activeOperation.asStateFlow()

    val vaultFilePath: String = "$appDataDir/keystore.vault"

    suspend fun initEngine(): Result<CodecInfo> = withContext(Dispatchers.IO) {
        if (!AuraNativeBridge.ensureLoaded()) {
            return@withContext Result.failure(
                IllegalStateException(AuraNativeBridge.loadError ?: "Native core not loaded")
            )
        }
        decodeResponse(AuraNativeBridge.nativeInit(appDataDir), CodecInfo.serializer())
    }

    fun cancelActiveOperation() {
        val current = _activeOperation.value ?: return
        _activeOperation.value = current.copy(cancelling = true, stage = s.cancellingStage)
        if (AuraNativeBridge.ensureLoaded()) {
            AuraNativeBridge.nativeCancelOperation(current.opId)
        }
    }

    private suspend fun <Req, Res> call(
        command: String,
        request: Req,
        reqSerializer: KSerializer<Req>,
        resSerializer: KSerializer<Res>,
    ): Result<Res> = withContext(Dispatchers.IO) {
        if (!AuraNativeBridge.ensureLoaded()) {
            return@withContext Result.failure(
                IllegalStateException(AuraNativeBridge.loadError ?: "Native library missing")
            )
        }
        val payload = json.encodeToString(reqSerializer, request)
        val raw = AuraNativeBridge.nativeCall(command, payload)
        decodeResponse(raw, resSerializer)
    }

    private suspend fun <Res> callNoArgs(
        command: String,
        resSerializer: KSerializer<Res>,
    ): Result<Res> = withContext(Dispatchers.IO) {
        if (!AuraNativeBridge.ensureLoaded()) {
            return@withContext Result.failure(
                IllegalStateException(AuraNativeBridge.loadError ?: "Native library missing")
            )
        }
        val raw = AuraNativeBridge.nativeCall(command, "{}")
        decodeResponse(raw, resSerializer)
    }

    private suspend fun <Req, Res> callWithProgress(
        title: String,
        command: String,
        request: Req,
        reqSerializer: KSerializer<Req>,
        resSerializer: KSerializer<Res>,
    ): Result<Res> = withContext(Dispatchers.IO) {
        if (!AuraNativeBridge.ensureLoaded()) {
            return@withContext Result.failure(
                IllegalStateException(AuraNativeBridge.loadError ?: "Native library missing")
            )
        }
        val opId = UUID.randomUUID().toString()
        _activeOperation.value = ActiveOperation(opId = opId, title = title, stage = s.preparingStage)
        try {
            val payload = json.encodeToString(reqSerializer, request)
            val callback = ProgressCallback { rawEvt ->
                runCatching {
                    val evt = json.decodeFromString(ProgressEvent.serializer(), rawEvt)
                    val cur = _activeOperation.value
                    if (cur != null && cur.opId == evt.opId) {
                        _activeOperation.value = cur.copy(
                            stage = evt.stage.ifBlank { cur.stage },
                            file = evt.file,
                            index = evt.index,
                            bytesDone = evt.bytesDone,
                            fileSize = evt.fileSize,
                            fileBytesDone = evt.fileBytesDone,
                        )
                    }
                }
            }
            val raw = AuraNativeBridge.nativeCallWithProgress(command, payload, opId, callback)
            decodeResponse(raw, resSerializer)
        } finally {
            _activeOperation.value = null
        }
    }

    private fun <T> decodeResponse(raw: String, serializer: KSerializer<T>): Result<T> {
        return try {
            val env = json.decodeFromString(ApiEnvelope.serializer(serializer), raw)
            if (env.ok && env.data != null) {
                Result.success(env.data)
            } else {
                Result.failure(IllegalStateException(env.error ?: "Unknown AuraCore error"))
            }
        } catch (t: Throwable) {
            Result.failure(IllegalStateException("Core response decode error: ${t.message}", t))
        }
    }

    // ---- Codec / HYBR Lab ----
    suspend fun codecInfo(): Result<CodecInfo> =
        callNoArgs("codec.info", CodecInfo.serializer())

    suspend fun probeFileHybr(path: String, level: Int = 5, maxSampleMb: Int = 4): Result<HybrProbeResult> =
        callWithProgress(
            title = "HYBR Codec Lab",
            command = "codec.probe_file",
            request = HybrProbeRequest(path = path, level = level, maxSampleMb = maxSampleMb),
            reqSerializer = HybrProbeRequest.serializer(),
            resSerializer = HybrProbeResult.serializer(),
        )

    // ---- Filesystem ----
    suspend fun listDir(
        path: String,
        showHidden: Boolean = false,
        sortBy: String = "name",
        descending: Boolean = false,
    ): Result<DirListing> = call(
        "fs.list_dir",
        ListDirRequest(path, showHidden, sortBy, descending),
        ListDirRequest.serializer(),
        DirListing.serializer(),
    )

    suspend fun storageInfo(path: String): Result<StorageInfo> = call(
        "fs.storage_info",
        PathRequest(path),
        PathRequest.serializer(),
        StorageInfo.serializer(),
    )

    suspend fun searchFiles(
        root: String,
        query: String,
        category: String? = null,
        showHidden: Boolean = false,
    ): Result<List<FsEntry>> = call(
        "fs.search",
        SearchFilesRequest(root, query, category, 250, showHidden),
        SearchFilesRequest.serializer(),
        ListSerializer(FsEntry.serializer()),
    )

    suspend fun scanCategories(root: String, maxDepth: Int = 5): Result<CategoryScan> = call(
        "fs.scan_categories",
        CategoryScanRequest(root, maxDepth),
        CategoryScanRequest.serializer(),
        CategoryScan.serializer(),
    )

    suspend fun createDir(path: String): Result<FsEntry> = call(
        "fs.create_dir",
        PathRequest(path),
        PathRequest.serializer(),
        FsEntry.serializer(),
    )

    suspend fun renamePath(from: String, to: String): Result<FsEntry> = call(
        "fs.rename",
        RenameRequest(from, to),
        RenameRequest.serializer(),
        FsEntry.serializer(),
    )

    suspend fun deletePaths(paths: List<String>): Result<BatchOpResult> = call(
        "fs.delete",
        DeletePathsRequest(paths),
        DeletePathsRequest.serializer(),
        BatchOpResult.serializer(),
    )

    suspend fun copyPaths(sources: List<String>, destDir: String, overwrite: Boolean = false): Result<BatchOpResult> =
        callWithProgress(
            title = s.opCopyFiles,
            command = "fs.copy",
            request = TransferPathsRequest(sources, destDir, overwrite),
            reqSerializer = TransferPathsRequest.serializer(),
            resSerializer = BatchOpResult.serializer(),
        )

    suspend fun movePaths(sources: List<String>, destDir: String, overwrite: Boolean = false): Result<BatchOpResult> =
        callWithProgress(
            title = s.opMoveFiles,
            command = "fs.move",
            request = TransferPathsRequest(sources, destDir, overwrite),
            reqSerializer = TransferPathsRequest.serializer(),
            resSerializer = BatchOpResult.serializer(),
        )

    suspend fun fileDetails(path: String, computeBlake3: Boolean = true): Result<FileDetails> = call(
        "fs.details",
        FileDetailsRequest(path, computeBlake3),
        FileDetailsRequest.serializer(),
        FileDetails.serializer(),
    )

    // ---- Archives (AuraArc Core) ----
    suspend fun probeArchive(path: String): Result<ArchiveProbe> = call(
        "archive.probe",
        PathRequest(path),
        PathRequest.serializer(),
        ArchiveProbe.serializer(),
    )

    suspend fun listArchive(
        path: String,
        password: String? = null,
        keyFingerprint: String? = null,
    ): Result<ArchiveListing> = call(
        "archive.list",
        ArchiveAuthRequest(path, password, keyFingerprint),
        ArchiveAuthRequest.serializer(),
        ArchiveListing.serializer(),
    )

    suspend fun compressArchive(request: CompressRequest): Result<CompressResult> = callWithProgress(
        title = s.opCreateArchive(request.format),
        command = "archive.compress",
        request = request,
        reqSerializer = CompressRequest.serializer(),
        resSerializer = CompressResult.serializer(),
    )

    suspend fun extractArchive(request: ExtractRequest): Result<ExtractResult> = callWithProgress(
        title = s.opExtractArchive,
        command = "archive.extract",
        request = request,
        reqSerializer = ExtractRequest.serializer(),
        resSerializer = ExtractResult.serializer(),
    )

    suspend fun testArchive(
        path: String,
        password: String? = null,
        keyFingerprint: String? = null,
    ): Result<VerifyResult> = callWithProgress(
        title = s.opVerifyBlake3,
        command = "archive.test",
        request = ArchiveAuthRequest(path, password, keyFingerprint),
        reqSerializer = ArchiveAuthRequest.serializer(),
        resSerializer = VerifyResult.serializer(),
    )

    suspend fun appendAura(request: AppendAuraRequest): Result<ArchiveListing> = callWithProgress(
        title = s.opUpdateAura,
        command = "archive.append_aura",
        request = request,
        reqSerializer = AppendAuraRequest.serializer(),
        resSerializer = ArchiveListing.serializer(),
    )

    suspend fun renameAuraEntry(request: RenameAuraEntryRequest): Result<ArchiveListing> = call(
        "archive.rename_aura_entry",
        request,
        RenameAuraEntryRequest.serializer(),
        ArchiveListing.serializer(),
    )

    suspend fun gcAura(request: GcAuraRequest): Result<GcResult> = callWithProgress(
        title = s.opGcAura,
        command = "archive.gc_aura",
        request = request,
        reqSerializer = GcAuraRequest.serializer(),
        resSerializer = GcResult.serializer(),
    )

    suspend fun joinAuraVolumes(anyVolumePath: String, outputPath: String): Result<String> = callWithProgress(
        title = s.opJoinVolumes,
        command = "archive.join_volumes",
        request = JoinVolumesRequest(anyVolumePath, outputPath),
        reqSerializer = JoinVolumesRequest.serializer(),
        resSerializer = String.serializer(),
    )

    // ---- ML-KEM-768 Vault ----
    suspend fun vaultStatus(): Result<VaultStatus> = call(
        "vault.status",
        VaultPathRequest(vaultFilePath),
        VaultPathRequest.serializer(),
        VaultStatus.serializer(),
    )

    suspend fun vaultCreate(masterPassword: String): Result<VaultStatus> = call(
        "vault.create",
        VaultPasswordRequest(vaultFilePath, masterPassword),
        VaultPasswordRequest.serializer(),
        VaultStatus.serializer(),
    )

    suspend fun vaultUnlock(masterPassword: String): Result<VaultStatus> = call(
        "vault.unlock",
        VaultPasswordRequest(vaultFilePath, masterPassword),
        VaultPasswordRequest.serializer(),
        VaultStatus.serializer(),
    )

    suspend fun vaultLock(): Result<Boolean> = callNoArgs("vault.lock", Boolean.serializer())

    suspend fun vaultChangeMasterPassword(newPassword: String): Result<Boolean> = call(
        "vault.change_master_password",
        ChangeMasterPasswordRequest(newPassword),
        ChangeMasterPasswordRequest.serializer(),
        Boolean.serializer(),
    )

    suspend fun vaultListKeys(): Result<List<KeyCard>> =
        callNoArgs("vault.list_keys", ListSerializer(KeyCard.serializer()))

    suspend fun vaultGenerateKeypair(label: String, notes: String = "", setDefault: Boolean = false): Result<KeyCard> =
        call(
            "vault.generate_keypair",
            GenerateKeypairRequest(label, notes, setDefault),
            GenerateKeypairRequest.serializer(),
            KeyCard.serializer(),
        )

    suspend fun vaultImportKeyFile(path: String, label: String, setDefault: Boolean = false): Result<KeyCard> =
        call(
            "vault.import_key_file",
            ImportKeyFileRequest(path, label, setDefault),
            ImportKeyFileRequest.serializer(),
            KeyCard.serializer(),
        )

    suspend fun vaultImportPublicKeyB64(label: String, publicKeyB64: String, notes: String = ""): Result<KeyCard> =
        call(
            "vault.import_public_key_b64",
            ImportPublicKeyB64Request(label, publicKeyB64, notes),
            ImportPublicKeyB64Request.serializer(),
            KeyCard.serializer(),
        )

    suspend fun vaultExportPublicKey(fingerprint: String, outputPath: String? = null): Result<ExportedPublicKey> =
        call(
            "vault.export_public_key",
            ExportKeyRequest(fingerprint, outputPath),
            ExportKeyRequest.serializer(),
            ExportedPublicKey.serializer(),
        )

    suspend fun vaultExportKeypair(fingerprint: String, outputPath: String): Result<String> = call(
        "vault.export_keypair",
        ExportKeyRequest(fingerprint, outputPath),
        ExportKeyRequest.serializer(),
        String.serializer(),
    )

    suspend fun vaultSetDefaultKey(fingerprint: String): Result<Boolean> = call(
        "vault.set_default_key",
        FingerprintRequest(fingerprint),
        FingerprintRequest.serializer(),
        Boolean.serializer(),
    )

    suspend fun vaultRemoveKey(fingerprint: String): Result<Int> = call(
        "vault.remove_key",
        FingerprintRequest(fingerprint),
        FingerprintRequest.serializer(),
        Int.serializer(),
    )

    suspend fun vaultListBindings(): Result<List<ArchiveBindingItem>> =
        callNoArgs("vault.list_bindings", ListSerializer(ArchiveBindingItem.serializer()))

    suspend fun vaultListPasswords(): Result<List<SavedPasswordItem>> =
        callNoArgs("vault.list_passwords", ListSerializer(SavedPasswordItem.serializer()))

    suspend fun vaultRememberPassword(archivePath: String, password: String): Result<Boolean> = call(
        "vault.remember_password",
        RememberPasswordRequest(archivePath, password),
        RememberPasswordRequest.serializer(),
        Boolean.serializer(),
    )

    suspend fun vaultRemovePassword(index: Int): Result<Boolean> = call(
        "vault.remove_password",
        RemovePasswordRequest(index),
        RemovePasswordRequest.serializer(),
        Boolean.serializer(),
    )

    suspend fun vaultClearPasswords(): Result<Int> =
        callNoArgs("vault.clear_passwords", Int.serializer())
}
