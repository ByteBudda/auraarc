package com.aura.files.ui.i18n

import android.content.Context
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import kotlinx.serialization.builtins.MapSerializer
import kotlinx.serialization.builtins.serializer
import kotlinx.serialization.json.Json
import java.util.Locale
import java.util.concurrent.ConcurrentHashMap

enum class AppLanguage(
    val code: String,
    val nativeName: String,
    val isRtl: Boolean = false,
) {
    System("system", "System"),
    English("en", "English"),
    Russian("ru", "Русский"),
    Ukrainian("uk", "Українська"),
    German("de", "Deutsch"),
    French("fr", "Français"),
    Spanish("es", "Español"),
    Italian("it", "Italiano"),
    Portuguese("pt", "Português"),
    Polish("pl", "Polski"),
    Dutch("nl", "Nederlands"),
    Turkish("tr", "Türkçe"),
    Arabic("ar", "العربية", isRtl = true),
    Hindi("hi", "हिन्दी"),
    Chinese("zh", "中文 (简体)"),
    Japanese("ja", "日本語"),
    Korean("ko", "한국어"),
    Vietnamese("vi", "Tiếng Việt"),
    Indonesian("id", "Bahasa Indonesia");

    companion object {
        val supportedLanguages: List<AppLanguage> = entries.filter { it != System }

        fun fromCode(code: String?): AppLanguage =
            entries.firstOrNull { it.code == code } ?: System
    }
}

@Immutable
interface AuraStrings {
    // Common
    val cancel: String
    val ok: String
    val done: String
    val close: String
    val save: String
    val create: String
    val delete: String
    val rename: String
    val copy: String
    val move: String
    val paste: String
    val open: String
    val share: String
    val search: String
    val sort: String
    val select: String
    val selectAll: String
    val clearSelection: String
    val back: String
    val refresh: String
    val apply: String
    val retry: String
    val choose: String
    val folder: String
    val storage: String
    val itemsShort: (Long) -> String
    val pcsShort: (Int) -> String
    val msShort: (Long) -> String

    // Navigation Tabs
    val tabHome: String
    val tabFiles: String
    val tabVault: String
    val tabSettings: String

    // Categories
    val catArchives: String
    val catDocuments: String
    val catImages: String
    val catVideo: String
    val catAudio: String
    val catApk: String
    val catCode: String
    val catOther: String

    // Home Dashboard
    val internalStorage: String
    val freeOfTotal: (String, String) -> String
    val shortcutDownloads: String
    val shortcutDocuments: String
    val shortcutCamera: String
    val shortcutPhotos: String
    val shortcutMusic: String
    val categoriesHeader: String
    val keyVaultTitle: String
    val vaultUnlockedSummary: (Int, Int) -> String
    val vaultLockedHint: String
    val vaultSetupHint: String
    val recentArchivesHeader: String
    val toggleThemeDesc: String

    // File Browser
    val sortByName: String
    val sortBySize: String
    val sortByDate: String
    val sortByType: String
    val hideDotFiles: String
    val showHiddenFiles: String
    val searchInFolderHint: String
    val emptyFolderTitle: String
    val emptyFolderSubtitle: String
    val newFolder: String
    val newTextFile: String
    val newFileTitle: String
    val folderNameLabel: String
    val fileNameLabel: String
    val createAndOpen: String
    val newNameLabel: String
    val copyActionLabel: (Int) -> String
    val moveActionLabel: (Int) -> String
    val fromArchiveClipboard: (String, Int) -> String
    val openArchiveAction: String
    val quickExtractHereAction: String
    val importKeyToVaultAction: String
    val compressAction: String
    val openAsTextAction: String
    val openWithExternalAction: String
    val analyzeHybrAction: String
    val propertiesBlake3Action: String
    val viewModeDesc: String
    val createMenuDesc: String
    val actionsDesc: String

    // Archive Viewer
    val archiveStatsLine: (String, Int, String, String, Double) -> String
    val extractAll: String
    val blake3Test: String
    val addFiles: String
    val gcShort: (Int) -> String
    val joinVolumesShort: (Int) -> String
    val searchInArchiveHint: String
    val folderInArchive: String
    val folderInArchiveItems: (Int) -> String
    val openFolder: String
    val copyFolder: String
    val copyFile: String
    val extractFolderEllipsis: String
    val extractFileEllipsis: String
    val deleteFromAura: String
    val extractSelectedTitle: (Int) -> String
    val extractAllTitle: String
    val extractNamedTitle: (String) -> String
    val destinationFolderLabel: String
    val flatExtractCheckbox: String
    val extractBtn: String
    val renameEntryTitle: String
    val newArchivePathLabel: String
    val addToAuraDock: (Int) -> String
    val closeArchiveDesc: String
    val encryptedDesc: String

    // Compress Creator
    val createArchiveTitle: String
    val sourcesSubtitle: (Int, String) -> String
    val compressIntoBtn: (String) -> String
    val nameAndLocation: String
    val archiveNameLabel: String
    val saveDirLabel: String
    val sourcesHeader: (Int) -> String
    val addMoreBtn: String
    val archiveFormatHeader: String
    val compressionLevelHeader: String
    val hybrEngineHeader: String
    val methodHybr: String
    val methodAuto: String
    val methodZstd: String
    val methodLzma2: String
    val dedupTitle: String
    val dedupSubtitle: String
    val multiVolumeHeader: String
    val singleFileOption: String
    val encryptionHeader: String
    val noEncryption: String
    val passwordAuraOption: String
    val passwordAesOption: String
    val mlKemSelfOption: String
    val mlKemRecipientOption: String
    val encryptionPasswordLabel: String
    val savePasswordInVault: String
    val unlockVaultToPickKey: String
    val openVaultBtn: String
    val noMatchingKeys: String
    val recipientOnlyWarning: String
    val hybrLevelStore: String
    val hybrLevelFast: String
    val hybrLevelBalanced: String
    val hybrLevelOptimal: String
    val hybrLevelHigh: String
    val hybrLevelUltra: String

    // Vault
    val vaultScreenTitle: String
    val vaultTabKeys: (Int) -> String
    val vaultTabBindings: (Int) -> String
    val vaultTabPasswords: (Int) -> String
    val newKeypairFab: String
    val unlockVaultTitle: String
    val createVaultTitle: String
    val vaultSecurityDesc: String
    val masterPasswordLabel: String
    val repeatMasterPasswordLabel: String
    val unlockVaultBtn: String
    val createVaultBtn: String
    val createKeypairDialogTitle: String
    val keyLabelHint: String
    val notesOptionalLabel: String
    val setDefaultCheckbox: String
    val generateBtn: String
    val importPubKeyTitle: String
    val recipientNameLabel: String
    val pubKeyBase64Label: String
    val notesLabel: String
    val importBtn: String
    val changeMasterPwTitle: String
    val newMasterPwLabel: String
    val repeatNewMasterPwLabel: String
    val changeMasterPwDesc: String
    val importFileDesc: String
    val importPubDesc: String
    val lockVaultDesc: String
    val noKeysTitle: String
    val noKeysSubtitle: String
    val createKeyBtn: String
    val defaultBadge: String
    val keyRolePair: String
    val keyRolePubOnly: String
    val archivesBoundBadge: (Int) -> String
    val makeDefaultBtn: String
    val exportPubBtn: String
    val backupKeyBtn: String
    val noBindingsTitle: String
    val noBindingsSubtitle: String
    val keyPrefix: (String) -> String
    val noPasswordsTitle: String
    val noPasswordsSubtitle: String
    val clearAllBtn: String

    // Settings & HYBR Codec Lab
    val settingsTitle: String
    val engineInitStatus: String
    val appearanceSectionTitle: String
    val darkThemeTitle: String
    val darkThemeSubtitle: String
    val languageTitle: String
    val langSystem: String
    val langRussian: String
    val langEnglish: String
    val defaultFormatTitle: String
    val defaultLevelTitle: (String) -> String
    val codecLabTitle: String
    val codecLabDesc: String
    val deviceFilePathLabel: String
    val deviceFilePathHint: String
    val hybrProfileLabel: (Int) -> String
    val runBenchmarkBtn: String
    val sampleToCompressedLabel: String
    val encodeLabel: (Int) -> String
    val decodeLabel: String
    val fastCdcChunksLabel: String
    val fastCdcChunksValue: (Int, Int, Double) -> String
    val engineSpecTitle: String
    val streamCodecsLabel: String
    val hybrTransformsLabel: String
    val fastCdcWindowLabel: String
    val rsFecLabel: String
    val rsFecValue: (Int) -> String
    val cryptoLabel: String
    val readFormatsLabel: String
    val writeFormatsLabel: String

    // Dialogs & Gates
    val deleteConfirmTitle: String
    val deleteConfirmMessage: (Int) -> String
    val archiveKemProtectedTitle: String
    val enterArchivePasswordTitle: String
    val kemVaultLockedMessage: String
    val goToVaultBtn: String
    val noPrivateKeysInVault: String
    val selectPrivateKeyHint: String
    val formatModeLine: (String, String) -> String
    val passwordLabel: String
    val openWithKeyBtn: String
    val detailPath: String
    val detailSize: String
    val detailModified: String
    val detailCategory: String
    val blake3ChecksumLabel: String
    val pubKeyExportTitle: String
    val savedToLine: (String) -> String
    val pubKeyShareHint: String
    val copiedBtn: String
    val copyBase64Btn: String
    val nativeCoreErrorTitle: String
    val nativeCoreErrorHint: String
    val retryLoadBtn: String
    val storagePermissionTitle: String
    val storagePermissionDesc: String
    val grantAccessBtn: String
    val openWithChooser: String
    val noAppToOpenToast: String
    val shareFileChooser: String
    val shareFailedToast: String

    // Progress Overlay
    val preparingStage: String
    val cancellingStage: String
    val filesProgressLine: (Long, String) -> String
    val opCopyFiles: String
    val opMoveFiles: String
    val opCreateArchive: (String) -> String
    val opExtractArchive: String
    val opVerifyBlake3: String
    val opUpdateAura: String
    val opGcAura: String
    val opJoinVolumes: String

    // Built-in Viewers / Editor
    val readOnlyMode: String
    val editingMode: String
    val truncated4Mb: String
    val findInTextHint: String
    val matchesCount: (Int) -> String
    val lineCharStats: (Int, Int) -> String
    val unsavedChangesTitle: String
    val unsavedChangesMsg: (String) -> String
    val dontSaveBtn: String
    val readFileError: String
    val savedToast: (String) -> String
    val saveErrorToast: (String) -> String
    val imageDecodeError: String
    val rotateDesc: String
    val audioPlayerTitle: String
    val trackOfTotal: (Int, Int) -> String
    val audioUnsupportedError: String
    val audioPlayError: String
    val videoUnsupportedError: String
    val openExternalPlayerBtn: String

    // ViewModel Toasts & Errors
    val errEngineInit: String
    val errSearch: String
    val errOpenDir: String
    val toastCopiedSwipe: (Int) -> String
    val toastCutSwipe: (Int) -> String
    val toastCopiedFromArchive: (String, Int) -> String
    val toastPasteTargetHint: String
    val toastProcessedFiles: (Int, Int) -> String
    val errTransfer: String
    val toastExtractedCount: (Int, String, Long) -> String
    val errExtractClipboard: String
    val toastFolderCreated: (String) -> String
    val errCreateFolder: String
    val errFileExists: (String) -> String
    val errCreateFile: String
    val toastRenamed: (String) -> String
    val errRename: String
    val toastDeleted: (Int, Int) -> String
    val errDelete: String
    val errReadDetails: String
    val errOpenArchive: String
    val errWrongAuth: String
    val errReadArchive: String
    val errCheckArchive: String
    val toastQuickExtracted: (String, Long) -> String
    val errExtract: String
    val errPreviewNotFound: String
    val errOpenFromArchive: String
    val errIntegrityPrefix: (String) -> String
    val toastTombstonesMarked: (Int) -> String
    val errDeleteFromAura: String
    val toastAddedToAura: (Int) -> String
    val errAddToAura: String
    val toastEntryRenamed: String
    val errRenameEntry: String
    val toastGcDone: (String) -> String
    val errGc: String
    val toastVolumesJoined: (String) -> String
    val errJoinVolumes: String
    val toastArchiveCreated: (String, Int, Long) -> String
    val errCreateArchive: String
    val toastVaultCreated: String
    val errCreateVault: String
    val toastVaultUnlocked: String
    val errWrongMasterPw: String
    val toastVaultLocked: String
    val toastMasterPwUpdated: String
    val errChangeMasterPw: String
    val toastKeypairSaved: (String) -> String
    val errExportKey: String
    val toastKeypairCreated: (String) -> String
    val errGenerateKey: String
    val toastPubKeyImported: (String) -> String
    val errImportKey: String
    val toastKeyImported: (String) -> String
    val errImportKeyFile: String
    val toastDefaultKeyUpdated: String
    val toastPubKeySaved: (String) -> String
    val errExportPubKey: String
    val toastKeyRemoved: (Int) -> String
    val errRemoveKey: String
    val toastPasswordRemoved: String
    val toastPasswordsCleared: (Int) -> String
    val toastHybrDone: (Double) -> String
    val errHybrProbe: String
    val importedKeyDefaultLabel: String
    val keyDefaultLabel: String
}

object EnglishStrings : AuraStrings {
    override val cancel = "Cancel"
    override val ok = "OK"
    override val done = "Done"
    override val close = "Close"
    override val save = "Save"
    override val create = "Create"
    override val delete = "Delete"
    override val rename = "Rename"
    override val copy = "Copy"
    override val move = "Move"
    override val paste = "Paste"
    override val open = "Open"
    override val share = "Share"
    override val search = "Search"
    override val sort = "Sort"
    override val select = "Select"
    override val selectAll = "Select all"
    override val clearSelection = "Clear selection"
    override val back = "Back"
    override val refresh = "Refresh"
    override val apply = "Apply"
    override val retry = "Retry"
    override val choose = "Browse"
    override val folder = "Folder"
    override val storage = "Storage"
    override val itemsShort: (Long) -> String = { "$it items" }
    override val pcsShort: (Int) -> String = { "$it items" }
    override val msShort: (Long) -> String = { "$it ms" }

    override val tabHome = "Home"
    override val tabFiles = "Files"
    override val tabVault = "Vault"
    override val tabSettings = "Settings"

    override val catArchives = "Archives"
    override val catDocuments = "Documents"
    override val catImages = "Photos"
    override val catVideo = "Video"
    override val catAudio = "Audio"
    override val catApk = "APKs"
    override val catCode = "Code"
    override val catOther = "Other"

    override val internalStorage = "Internal Storage"
    override val freeOfTotal: (String, String) -> String = { free, total -> "$free free of $total" }
    override val shortcutDownloads = "Downloads"
    override val shortcutDocuments = "Documents"
    override val shortcutCamera = "Camera"
    override val shortcutPhotos = "Pictures"
    override val shortcutMusic = "Music"
    override val categoriesHeader = "Categories"
    override val keyVaultTitle = "Key Vault"
    override val vaultUnlockedSummary: (Int, Int) -> String = { k, b -> "Unlocked · Keys: $k, bindings: $b" }
    override val vaultLockedHint = "Locked · Tap to unlock"
    override val vaultSetupHint = "ML-KEM-768 keys & archive passwords"
    override val recentArchivesHeader = "Recent Archives"
    override val toggleThemeDesc = "Switch theme"

    override val sortByName = "Name"
    override val sortBySize = "Size"
    override val sortByDate = "Date"
    override val sortByType = "Type"
    override val hideDotFiles = "Hide dotfiles"
    override val showHiddenFiles = "Show hidden files"
    override val searchInFolderHint = "Search in folder…"
    override val emptyFolderTitle = "Empty folder"
    override val emptyFolderSubtitle = "Create a folder or swipe sideways to switch panels."
    override val newFolder = "New folder"
    override val newTextFile = "New text file"
    override val newFileTitle = "New file"
    override val folderNameLabel = "Folder name"
    override val fileNameLabel = "File name"
    override val createAndOpen = "Create & open"
    override val newNameLabel = "New name"
    override val copyActionLabel: (Int) -> String = { "Copy · $it" }
    override val moveActionLabel: (Int) -> String = { "Move · $it" }
    override val fromArchiveClipboard: (String, Int) -> String = { name, n -> "From $name · $n" }
    override val openArchiveAction = "Open archive"
    override val quickExtractHereAction = "Quick extract here"
    override val importKeyToVaultAction = "Import key to Vault"
    override val compressAction = "Compress (.aura / 7z / zip)"
    override val openAsTextAction = "Open as text / code"
    override val openWithExternalAction = "Open with another app"
    override val analyzeHybrAction = "Analyze in HYBR Codec"
    override val propertiesBlake3Action = "Properties & BLAKE3"
    override val viewModeDesc = "View mode"
    override val createMenuDesc = "Create"
    override val actionsDesc = "Actions"

    override val archiveStatsLine: (String, Int, String, String, Double) -> String = { fmt, files, orig, packed, ratio ->
        ".$fmt · $files files · $orig → $packed ($ratio%)"
    }
    override val extractAll = "Extract all"
    override val blake3Test = "BLAKE3 test"
    override val addFiles = "Add"
    override val gcShort: (Int) -> String = { "GC ($it)" }
    override val joinVolumesShort: (Int) -> String = { "Join $it vols" }
    override val searchInArchiveHint = "Search inside archive…"
    override val folderInArchive = "Archive folder"
    override val folderInArchiveItems: (Int) -> String = { "Archive folder · $it items" }
    override val openFolder = "Open folder"
    override val copyFolder = "Copy folder"
    override val copyFile = "Copy file"
    override val extractFolderEllipsis = "Extract folder…"
    override val extractFileEllipsis = "Extract file…"
    override val deleteFromAura = "Remove from .aura"
    override val extractSelectedTitle: (Int) -> String = { "Extract selected ($it)" }
    override val extractAllTitle = "Extract archive"
    override val extractNamedTitle: (String) -> String = { "Extract \"$it\"" }
    override val destinationFolderLabel = "Destination folder"
    override val flatExtractCheckbox = "Flat extract (no subfolders)"
    override val extractBtn = "Extract"
    override val renameEntryTitle = "Rename archive entry"
    override val newArchivePathLabel = "New path inside archive"
    override val addToAuraDock: (Int) -> String = { "Add to .aura · $it" }
    override val closeArchiveDesc = "Close archive"
    override val encryptedDesc = "Encrypted"

    override val createArchiveTitle = "Create archive"
    override val sourcesSubtitle: (Int, String) -> String = { n, fmt -> "Sources: $n · .$fmt" }
    override val compressIntoBtn: (String) -> String = { "Compress to .$it" }
    override val nameAndLocation = "Name & destination"
    override val archiveNameLabel = "Archive name"
    override val saveDirLabel = "Output directory"
    override val sourcesHeader: (Int) -> String = { "Sources ($it)" }
    override val addMoreBtn = "Add"
    override val archiveFormatHeader = "Archive format"
    override val compressionLevelHeader = "Compression level"
    override val hybrEngineHeader = "Aura Codec (HYBR) Engine"
    override val methodHybr = "HYBR (Split-LZ + BCJ2 + rANS)"
    override val methodAuto = "Auto (best-of Zstd/LZMA2)"
    override val methodZstd = "Zstd (fast)"
    override val methodLzma2 = "LZMA2 (max ratio)"
    override val dedupTitle = "FastCDC + BLAKE3 Deduplication"
    override val dedupSubtitle = "Eliminates duplicate chunks across similar files"
    override val multiVolumeHeader = "Multi-volume .aura split"
    override val singleFileOption = "Single file"
    override val encryptionHeader = "Encryption & Sealing"
    override val noEncryption = "No encryption"
    override val passwordAuraOption = "Password (Argon2id + XChaCha20)"
    override val passwordAesOption = "Password (AES-256)"
    override val mlKemSelfOption = "ML-KEM-768 (my Vault key)"
    override val mlKemRecipientOption = "ML-KEM-768 (recipient public key)"
    override val encryptionPasswordLabel = "Encryption password"
    override val savePasswordInVault = "Save password in encrypted Vault"
    override val unlockVaultToPickKey = "Unlock the ML-KEM Key Vault to select a key."
    override val openVaultBtn = "Open Key Vault"
    override val noMatchingKeys = "No matching ML-KEM-768 keys in Vault."
    override val recipientOnlyWarning = "Note: encrypting with someone else's public key means only the recipient's private key can decrypt this archive."
    override val hybrLevelStore = "Store (no compression)"
    override val hybrLevelFast = "Fast (HYBR L1–L2)"
    override val hybrLevelBalanced = "Balanced (HYBR L3–L4)"
    override val hybrLevelOptimal = "Optimal (HYBR L5–L6)"
    override val hybrLevelHigh = "High (HYBR L7–L8)"
    override val hybrLevelUltra = "Ultra DP-LZ (HYBR L9)"

    override val vaultScreenTitle = "ML-KEM Vault"
    override val vaultTabKeys: (Int) -> String = { "Keys ($it)" }
    override val vaultTabBindings: (Int) -> String = { "Bindings ($it)" }
    override val vaultTabPasswords: (Int) -> String = { "Passwords ($it)" }
    override val newKeypairFab = "New ML-KEM pair"
    override val unlockVaultTitle = "Unlock Key Vault"
    override val createVaultTitle = "Create Key Vault"
    override val vaultSecurityDesc = "Stores post-quantum ML-KEM-768 keys, archive UID bindings, and passwords. Encrypted with Argon2id + ChaCha20-Poly1305 AEAD; secrets are zeroized on lock."
    override val masterPasswordLabel = "Master password"
    override val repeatMasterPasswordLabel = "Confirm master password"
    override val unlockVaultBtn = "Unlock Vault"
    override val createVaultBtn = "Create keystore.vault"
    override val createKeypairDialogTitle = "Generate ML-KEM-768 keypair"
    override val keyLabelHint = "Key label (e.g. Personal Phone)"
    override val notesOptionalLabel = "Notes (optional)"
    override val setDefaultCheckbox = "Set as default key"
    override val generateBtn = "Generate"
    override val importPubKeyTitle = "Import ML-KEM-768 public key"
    override val recipientNameLabel = "Recipient name"
    override val pubKeyBase64Label = "Public key Base64 (1184 bytes)"
    override val notesLabel = "Notes"
    override val importBtn = "Import"
    override val changeMasterPwTitle = "Change master password"
    override val newMasterPwLabel = "New master password"
    override val repeatNewMasterPwLabel = "Confirm new password"
    override val changeMasterPwDesc = "Change master password"
    override val importFileDesc = "Import .key / .pub file"
    override val importPubDesc = "Import .pub Base64"
    override val lockVaultDesc = "Lock Vault"
    override val noKeysTitle = "No keys yet"
    override val noKeysSubtitle = "Generate your first post-quantum ML-KEM-768 keypair to seal .aura archives."
    override val createKeyBtn = "Generate ML-KEM-768 key"
    override val defaultBadge = "Default"
    override val keyRolePair = "Keypair (own)"
    override val keyRolePubOnly = "Public only"
    override val archivesBoundBadge: (Int) -> String = { "Archives: $it" }
    override val makeDefaultBtn = "Set default"
    override val exportPubBtn = "Export .pub"
    override val backupKeyBtn = "Backup .key"
    override val noBindingsTitle = "No archive bindings"
    override val noBindingsSubtitle = "Archives created with ML-KEM-768 are automatically bound by 16-byte UID — moving or renaming the file keeps auto-unlock intact."
    override val keyPrefix: (String) -> String = { "Key: $it" }
    override val noPasswordsTitle = "No saved passwords"
    override val noPasswordsSubtitle = "Archive passwords saved during packing or unlocking are stored here encrypted."
    override val clearAllBtn = "Clear all"

    override val settingsTitle = "Settings"
    override val engineInitStatus = "Initializing engine…"
    override val appearanceSectionTitle = "Appearance & Defaults"
    override val darkThemeTitle = "Dark theme"
    override val darkThemeSubtitle = "Obsidian dark / Crisp paper light"
    override val languageTitle = "Language"
    override val langSystem = "System"
    override val langRussian = "Русский"
    override val langEnglish = "English"
    override val defaultFormatTitle = "Default archive format"
    override val defaultLevelTitle: (String) -> String = { "Default .$it compression level" }
    override val codecLabTitle = "Aura Codec (HYBR) Lab"
    override val codecLabDesc = "Benchmark any file directly with the Rust aura-codec engine: transform detector (BCJ2/Delta), FastCDC dedup, HYBR Split-LZ + rANS roundtrip, and Reed-Solomon FEC."
    override val deviceFilePathLabel = "File path on device"
    override val deviceFilePathHint = "Tap Browse or enter a path"
    override val hybrProfileLabel: (Int) -> String = { "HYBR Profile: L$it" }
    override val runBenchmarkBtn = "Run benchmark"
    override val sampleToCompressedLabel = "Sample → Compressed"
    override val encodeLabel: (Int) -> String = { "HYBR L$it Encode" }
    override val decodeLabel = "HYBR Decode"
    override val fastCdcChunksLabel = "FastCDC Chunks"
    override val fastCdcChunksValue: (Int, Int, Double) -> String = { all, uniq, pct -> "$all total / $uniq unique (saved $pct%)" }
    override val engineSpecTitle = "Native Rust Core Specification"
    override val streamCodecsLabel = "Stream codecs"
    override val hybrTransformsLabel = "HYBR transforms"
    override val fastCdcWindowLabel = "FastCDC window"
    override val rsFecLabel = "Reed-Solomon FEC"
    override val rsFecValue: (Int) -> String = { "up to $it shards" }
    override val cryptoLabel = "Cryptography"
    override val readFormatsLabel = "Read formats"
    override val writeFormatsLabel = "Write formats"

    override val deleteConfirmTitle = "Delete selected items?"
    override val deleteConfirmMessage: (Int) -> String = { "This will permanently delete $it item(s)." }
    override val archiveKemProtectedTitle = "ML-KEM-768 Protected Archive"
    override val enterArchivePasswordTitle = "Enter Archive Password"
    override val kemVaultLockedMessage = "This .aura archive is sealed with a post-quantum ML-KEM-768 key. Unlock your Key Vault to open it automatically by UID."
    override val goToVaultBtn = "Go to Key Vault"
    override val noPrivateKeysInVault = "No private ML-KEM-768 keys found in the unlocked Vault."
    override val selectPrivateKeyHint = "Select a private key for decapsulation:"
    override val formatModeLine: (String, String) -> String = { fmt, mode -> "Format .$fmt ($mode)" }
    override val passwordLabel = "Password"
    override val openWithKeyBtn = "Unlock with key"
    override val detailPath = "Path"
    override val detailSize = "Size"
    override val detailModified = "Modified"
    override val detailCategory = "Category"
    override val blake3ChecksumLabel = "BLAKE3 checksum:"
    override val pubKeyExportTitle = "ML-KEM-768 Public Key"
    override val savedToLine: (String) -> String = { "Saved to: $it" }
    override val pubKeyShareHint = "Share this public key with a contact so they can encrypt .aura archives for you without accessing your private key."
    override val copiedBtn = "Copied"
    override val copyBase64Btn = "Copy Base64"
    override val nativeCoreErrorTitle = "Native Rust core failed to load"
    override val nativeCoreErrorHint = "Run ./scripts/build_rust_android.sh before building the APK to compile libaura_mobile_jni.so."
    override val retryLoadBtn = "Retry"
    override val storagePermissionTitle = "Storage Access Required"
    override val storagePermissionDesc = "AuraFiles uses the native Rust Aura Codec (HYBR) & AuraArc Core engine to manage device files and archives (.aura, 7z, zip, tar, rar). Grant storage access to continue."
    override val grantAccessBtn = "Grant access"
    override val openWithChooser = "Open with"
    override val noAppToOpenToast = "No app found to open this file"
    override val shareFileChooser = "Share file"
    override val shareFailedToast = "Unable to share file"

    override val preparingStage = "Preparing…"
    override val cancellingStage = "Cancelling…"
    override val filesProgressLine: (Long, String) -> String = { idx, bytes -> "Files: $idx · $bytes" }
    override val opCopyFiles = "Copying files"
    override val opMoveFiles = "Moving files"
    override val opCreateArchive: (String) -> String = { "Creating .$it archive" }
    override val opExtractArchive = "Extracting archive"
    override val opVerifyBlake3 = "BLAKE3 integrity check"
    override val opUpdateAura = "Updating .aura archive"
    override val opGcAura = "Compacting .aura (GC)"
    override val opJoinVolumes = "Joining .aura volumes"

    override val readOnlyMode = "Read-only"
    override val editingMode = "Editing"
    override val truncated4Mb = " · showing first 4 MB"
    override val findInTextHint = "Find in text…"
    override val matchesCount: (Int) -> String = { "$it found" }
    override val lineCharStats: (Int, Int) -> String = { lines, chars -> "Lines: $lines  ·  Chars: $chars" }
    override val unsavedChangesTitle = "Unsaved changes"
    override val unsavedChangesMsg: (String) -> String = { "Save changes to \"$it\" before closing?" }
    override val dontSaveBtn = "Discard"
    override val readFileError = "Unable to read file"
    override val savedToast: (String) -> String = { "Saved: $it" }
    override val saveErrorToast: (String) -> String = { "Save error: $it" }
    override val imageDecodeError = "Unable to decode image"
    override val rotateDesc = "Rotate"
    override val audioPlayerTitle = "Audio Player"
    override val trackOfTotal: (Int, Int) -> String = { cur, total -> "Track $cur of $total" }
    override val audioUnsupportedError = "Audio format is not supported by the system decoder"
    override val audioPlayError = "Unable to play audio"
    override val videoUnsupportedError = "Video codec is not supported by the built-in player — try an external player."
    override val openExternalPlayerBtn = "Open in external player"

    override val errEngineInit = "Engine initialization failed"
    override val errSearch = "Search error"
    override val errOpenDir = "Unable to open folder"
    override val toastCopiedSwipe: (Int) -> String = { "Copied: $it. Swipe to the other panel and tap Paste" }
    override val toastCutSwipe: (Int) -> String = { "Cut: $it. Swipe to the other panel and tap Paste" }
    override val toastCopiedFromArchive: (String, Int) -> String = { name, n -> "Copied $n from $name. Swipe to the other panel → Paste" }
    override val toastPasteTargetHint = "Paste is supported into folders or an open .aura archive"
    override val toastProcessedFiles: (Int, Int) -> String = { ok, errs -> "Processed: $ok" + if (errs > 0) " (errors: $errs)" else "" }
    override val errTransfer = "Transfer error"
    override val toastExtractedCount: (Int, String, Long) -> String = { n, dir, ms -> "Extracted $n to \"$dir\" in $ms ms" }
    override val errExtractClipboard = "Clipboard extraction failed"
    override val toastFolderCreated: (String) -> String = { "Folder \"$it\" created" }
    override val errCreateFolder = "Unable to create folder"
    override val errFileExists: (String) -> String = { "File \"$it\" already exists" }
    override val errCreateFile = "Unable to create file"
    override val toastRenamed: (String) -> String = { "Renamed to \"$it\"" }
    override val errRename = "Rename error"
    override val toastDeleted: (Int, Int) -> String = { ok, errs -> "Deleted: $ok" + if (errs > 0) " (errors: $errs)" else "" }
    override val errDelete = "Delete error"
    override val errReadDetails = "Unable to read file details"
    override val errOpenArchive = "Unable to open archive"
    override val errWrongAuth = "Wrong password or key"
    override val errReadArchive = "Unable to read archive"
    override val errCheckArchive = "Unable to inspect archive"
    override val toastQuickExtracted: (String, Long) -> String = { dir, ms -> "Extracted to \"$dir/\" in $ms ms" }
    override val errExtract = "Extraction failed"
    override val errPreviewNotFound = "Extracted preview file not found"
    override val errOpenFromArchive = "Unable to open file from archive"
    override val errIntegrityPrefix: (String) -> String = { "Integrity error: $it" }
    override val toastTombstonesMarked: (Int) -> String = { "Marked as removed (tombstones): $it" }
    override val errDeleteFromAura = "Failed to remove entries from .aura"
    override val toastAddedToAura: (Int) -> String = { "Added to .aura: $it" }
    override val errAddToAura = "Failed to append files to .aura"
    override val toastEntryRenamed = "Archive entry renamed"
    override val errRenameEntry = "Failed to rename entry in .aura"
    override val toastGcDone: (String) -> String = { "GC complete: reclaimed $it" }
    override val errGc = "GC compaction failed"
    override val toastVolumesJoined: (String) -> String = { "Volumes joined: $it" }
    override val errJoinVolumes = "Failed to join volumes"
    override val toastArchiveCreated: (String, Int, Long) -> String = { name, vols, ms ->
        val volTxt = if (vols > 1) " ($vols vols)" else ""
        "Archive created$volTxt: $name in $ms ms"
    }
    override val errCreateArchive = "Archive creation failed"
    override val toastVaultCreated = "Encrypted ML-KEM Vault created"
    override val errCreateVault = "Vault creation failed"
    override val toastVaultUnlocked = "Vault unlocked"
    override val errWrongMasterPw = "Wrong master password"
    override val toastVaultLocked = "Vault locked & cleared from RAM"
    override val toastMasterPwUpdated = "Master password updated"
    override val errChangeMasterPw = "Failed to change master password"
    override val toastKeypairSaved: (String) -> String = { "Keypair backup saved: $it" }
    override val errExportKey = "Failed to export .key"
    override val toastKeypairCreated: (String) -> String = { "ML-KEM-768 keypair \"$it\" created" }
    override val errGenerateKey = "Key generation failed"
    override val toastPubKeyImported: (String) -> String = { "Public key \"$it\" imported" }
    override val errImportKey = "Key import failed"
    override val toastKeyImported: (String) -> String = { "Key \"$it\" imported" }
    override val errImportKeyFile = "Failed to import key file"
    override val toastDefaultKeyUpdated = "Default key updated"
    override val toastPubKeySaved: (String) -> String = { "Public key saved: $it" }
    override val errExportPubKey = "Failed to export public key"
    override val toastKeyRemoved: (Int) -> String = { "Key removed (detached bindings: $it)" }
    override val errRemoveKey = "Failed to remove key"
    override val toastPasswordRemoved = "Password removed from Vault"
    override val toastPasswordsCleared: (Int) -> String = { "Cleared passwords: $it" }
    override val toastHybrDone: (Double) -> String = { "HYBR probe complete: ratio $it%" }
    override val errHybrProbe = "HYBR probe failed"
    override val importedKeyDefaultLabel = "Imported key"
    override val keyDefaultLabel = "Key"
}

@Immutable
class LocalizedAuraStrings(
    private val map: Map<String, String>,
    private val fallback: AuraStrings = EnglishStrings,
) : AuraStrings {
    private fun tr(key: String, defaultValue: String): String = map[key] ?: defaultValue

    private fun fmt(key: String, vararg args: Any?): String {
        var out = map[key] ?: return ""
        args.forEachIndexed { idx, arg ->
            out = out.replace("{$idx}", arg.toString())
        }
        return out
    }

    override val cancel: String get() = tr("cancel", fallback.cancel)
    override val ok: String get() = tr("ok", fallback.ok)
    override val done: String get() = tr("done", fallback.done)
    override val close: String get() = tr("close", fallback.close)
    override val save: String get() = tr("save", fallback.save)
    override val create: String get() = tr("create", fallback.create)
    override val delete: String get() = tr("delete", fallback.delete)
    override val rename: String get() = tr("rename", fallback.rename)
    override val copy: String get() = tr("copy", fallback.copy)
    override val move: String get() = tr("move", fallback.move)
    override val paste: String get() = tr("paste", fallback.paste)
    override val open: String get() = tr("open", fallback.open)
    override val share: String get() = tr("share", fallback.share)
    override val search: String get() = tr("search", fallback.search)
    override val sort: String get() = tr("sort", fallback.sort)
    override val select: String get() = tr("select", fallback.select)
    override val selectAll: String get() = tr("selectAll", fallback.selectAll)
    override val clearSelection: String get() = tr("clearSelection", fallback.clearSelection)
    override val back: String get() = tr("back", fallback.back)
    override val refresh: String get() = tr("refresh", fallback.refresh)
    override val apply: String get() = tr("apply", fallback.apply)
    override val retry: String get() = tr("retry", fallback.retry)
    override val choose: String get() = tr("choose", fallback.choose)
    override val folder: String get() = tr("folder", fallback.folder)
    override val storage: String get() = tr("storage", fallback.storage)
    override val itemsShort: (Long) -> String = { a0 -> fmt("itemsShort", a0) }
    override val pcsShort: (Int) -> String = { a0 -> fmt("pcsShort", a0) }
    override val msShort: (Long) -> String = { a0 -> fmt("msShort", a0) }
    override val tabHome: String get() = tr("tabHome", fallback.tabHome)
    override val tabFiles: String get() = tr("tabFiles", fallback.tabFiles)
    override val tabVault: String get() = tr("tabVault", fallback.tabVault)
    override val tabSettings: String get() = tr("tabSettings", fallback.tabSettings)
    override val catArchives: String get() = tr("catArchives", fallback.catArchives)
    override val catDocuments: String get() = tr("catDocuments", fallback.catDocuments)
    override val catImages: String get() = tr("catImages", fallback.catImages)
    override val catVideo: String get() = tr("catVideo", fallback.catVideo)
    override val catAudio: String get() = tr("catAudio", fallback.catAudio)
    override val catApk: String get() = tr("catApk", fallback.catApk)
    override val catCode: String get() = tr("catCode", fallback.catCode)
    override val catOther: String get() = tr("catOther", fallback.catOther)
    override val internalStorage: String get() = tr("internalStorage", fallback.internalStorage)
    override val freeOfTotal: (String, String) -> String = { a0, a1 -> fmt("freeOfTotal", a0, a1) }
    override val shortcutDownloads: String get() = tr("shortcutDownloads", fallback.shortcutDownloads)
    override val shortcutDocuments: String get() = tr("shortcutDocuments", fallback.shortcutDocuments)
    override val shortcutCamera: String get() = tr("shortcutCamera", fallback.shortcutCamera)
    override val shortcutPhotos: String get() = tr("shortcutPhotos", fallback.shortcutPhotos)
    override val shortcutMusic: String get() = tr("shortcutMusic", fallback.shortcutMusic)
    override val categoriesHeader: String get() = tr("categoriesHeader", fallback.categoriesHeader)
    override val keyVaultTitle: String get() = tr("keyVaultTitle", fallback.keyVaultTitle)
    override val vaultUnlockedSummary: (Int, Int) -> String = { a0, a1 -> fmt("vaultUnlockedSummary", a0, a1) }
    override val vaultLockedHint: String get() = tr("vaultLockedHint", fallback.vaultLockedHint)
    override val vaultSetupHint: String get() = tr("vaultSetupHint", fallback.vaultSetupHint)
    override val recentArchivesHeader: String get() = tr("recentArchivesHeader", fallback.recentArchivesHeader)
    override val toggleThemeDesc: String get() = tr("toggleThemeDesc", fallback.toggleThemeDesc)
    override val sortByName: String get() = tr("sortByName", fallback.sortByName)
    override val sortBySize: String get() = tr("sortBySize", fallback.sortBySize)
    override val sortByDate: String get() = tr("sortByDate", fallback.sortByDate)
    override val sortByType: String get() = tr("sortByType", fallback.sortByType)
    override val hideDotFiles: String get() = tr("hideDotFiles", fallback.hideDotFiles)
    override val showHiddenFiles: String get() = tr("showHiddenFiles", fallback.showHiddenFiles)
    override val searchInFolderHint: String get() = tr("searchInFolderHint", fallback.searchInFolderHint)
    override val emptyFolderTitle: String get() = tr("emptyFolderTitle", fallback.emptyFolderTitle)
    override val emptyFolderSubtitle: String get() = tr("emptyFolderSubtitle", fallback.emptyFolderSubtitle)
    override val newFolder: String get() = tr("newFolder", fallback.newFolder)
    override val newTextFile: String get() = tr("newTextFile", fallback.newTextFile)
    override val newFileTitle: String get() = tr("newFileTitle", fallback.newFileTitle)
    override val folderNameLabel: String get() = tr("folderNameLabel", fallback.folderNameLabel)
    override val fileNameLabel: String get() = tr("fileNameLabel", fallback.fileNameLabel)
    override val createAndOpen: String get() = tr("createAndOpen", fallback.createAndOpen)
    override val newNameLabel: String get() = tr("newNameLabel", fallback.newNameLabel)
    override val copyActionLabel: (Int) -> String = { a0 -> fmt("copyActionLabel", a0) }
    override val moveActionLabel: (Int) -> String = { a0 -> fmt("moveActionLabel", a0) }
    override val fromArchiveClipboard: (String, Int) -> String = { a0, a1 -> fmt("fromArchiveClipboard", a0, a1) }
    override val openArchiveAction: String get() = tr("openArchiveAction", fallback.openArchiveAction)
    override val quickExtractHereAction: String get() = tr("quickExtractHereAction", fallback.quickExtractHereAction)
    override val importKeyToVaultAction: String get() = tr("importKeyToVaultAction", fallback.importKeyToVaultAction)
    override val compressAction: String get() = tr("compressAction", fallback.compressAction)
    override val openAsTextAction: String get() = tr("openAsTextAction", fallback.openAsTextAction)
    override val openWithExternalAction: String get() = tr("openWithExternalAction", fallback.openWithExternalAction)
    override val analyzeHybrAction: String get() = tr("analyzeHybrAction", fallback.analyzeHybrAction)
    override val propertiesBlake3Action: String get() = tr("propertiesBlake3Action", fallback.propertiesBlake3Action)
    override val viewModeDesc: String get() = tr("viewModeDesc", fallback.viewModeDesc)
    override val createMenuDesc: String get() = tr("createMenuDesc", fallback.createMenuDesc)
    override val actionsDesc: String get() = tr("actionsDesc", fallback.actionsDesc)
    override val archiveStatsLine: (String, Int, String, String, Double) -> String = { a0, a1, a2, a3, a4 -> fmt("archiveStatsLine", a0, a1, a2, a3, a4) }
    override val extractAll: String get() = tr("extractAll", fallback.extractAll)
    override val blake3Test: String get() = tr("blake3Test", fallback.blake3Test)
    override val addFiles: String get() = tr("addFiles", fallback.addFiles)
    override val gcShort: (Int) -> String = { a0 -> fmt("gcShort", a0) }
    override val joinVolumesShort: (Int) -> String = { a0 -> fmt("joinVolumesShort", a0) }
    override val searchInArchiveHint: String get() = tr("searchInArchiveHint", fallback.searchInArchiveHint)
    override val folderInArchive: String get() = tr("folderInArchive", fallback.folderInArchive)
    override val folderInArchiveItems: (Int) -> String = { a0 -> fmt("folderInArchiveItems", a0) }
    override val openFolder: String get() = tr("openFolder", fallback.openFolder)
    override val copyFolder: String get() = tr("copyFolder", fallback.copyFolder)
    override val copyFile: String get() = tr("copyFile", fallback.copyFile)
    override val extractFolderEllipsis: String get() = tr("extractFolderEllipsis", fallback.extractFolderEllipsis)
    override val extractFileEllipsis: String get() = tr("extractFileEllipsis", fallback.extractFileEllipsis)
    override val deleteFromAura: String get() = tr("deleteFromAura", fallback.deleteFromAura)
    override val extractSelectedTitle: (Int) -> String = { a0 -> fmt("extractSelectedTitle", a0) }
    override val extractAllTitle: String get() = tr("extractAllTitle", fallback.extractAllTitle)
    override val extractNamedTitle: (String) -> String = { a0 -> fmt("extractNamedTitle", a0) }
    override val destinationFolderLabel: String get() = tr("destinationFolderLabel", fallback.destinationFolderLabel)
    override val flatExtractCheckbox: String get() = tr("flatExtractCheckbox", fallback.flatExtractCheckbox)
    override val extractBtn: String get() = tr("extractBtn", fallback.extractBtn)
    override val renameEntryTitle: String get() = tr("renameEntryTitle", fallback.renameEntryTitle)
    override val newArchivePathLabel: String get() = tr("newArchivePathLabel", fallback.newArchivePathLabel)
    override val addToAuraDock: (Int) -> String = { a0 -> fmt("addToAuraDock", a0) }
    override val closeArchiveDesc: String get() = tr("closeArchiveDesc", fallback.closeArchiveDesc)
    override val encryptedDesc: String get() = tr("encryptedDesc", fallback.encryptedDesc)
    override val createArchiveTitle: String get() = tr("createArchiveTitle", fallback.createArchiveTitle)
    override val sourcesSubtitle: (Int, String) -> String = { a0, a1 -> fmt("sourcesSubtitle", a0, a1) }
    override val compressIntoBtn: (String) -> String = { a0 -> fmt("compressIntoBtn", a0) }
    override val nameAndLocation: String get() = tr("nameAndLocation", fallback.nameAndLocation)
    override val archiveNameLabel: String get() = tr("archiveNameLabel", fallback.archiveNameLabel)
    override val saveDirLabel: String get() = tr("saveDirLabel", fallback.saveDirLabel)
    override val sourcesHeader: (Int) -> String = { a0 -> fmt("sourcesHeader", a0) }
    override val addMoreBtn: String get() = tr("addMoreBtn", fallback.addMoreBtn)
    override val archiveFormatHeader: String get() = tr("archiveFormatHeader", fallback.archiveFormatHeader)
    override val compressionLevelHeader: String get() = tr("compressionLevelHeader", fallback.compressionLevelHeader)
    override val hybrEngineHeader: String get() = tr("hybrEngineHeader", fallback.hybrEngineHeader)
    override val methodHybr: String get() = tr("methodHybr", fallback.methodHybr)
    override val methodAuto: String get() = tr("methodAuto", fallback.methodAuto)
    override val methodZstd: String get() = tr("methodZstd", fallback.methodZstd)
    override val methodLzma2: String get() = tr("methodLzma2", fallback.methodLzma2)
    override val dedupTitle: String get() = tr("dedupTitle", fallback.dedupTitle)
    override val dedupSubtitle: String get() = tr("dedupSubtitle", fallback.dedupSubtitle)
    override val multiVolumeHeader: String get() = tr("multiVolumeHeader", fallback.multiVolumeHeader)
    override val singleFileOption: String get() = tr("singleFileOption", fallback.singleFileOption)
    override val encryptionHeader: String get() = tr("encryptionHeader", fallback.encryptionHeader)
    override val noEncryption: String get() = tr("noEncryption", fallback.noEncryption)
    override val passwordAuraOption: String get() = tr("passwordAuraOption", fallback.passwordAuraOption)
    override val passwordAesOption: String get() = tr("passwordAesOption", fallback.passwordAesOption)
    override val mlKemSelfOption: String get() = tr("mlKemSelfOption", fallback.mlKemSelfOption)
    override val mlKemRecipientOption: String get() = tr("mlKemRecipientOption", fallback.mlKemRecipientOption)
    override val encryptionPasswordLabel: String get() = tr("encryptionPasswordLabel", fallback.encryptionPasswordLabel)
    override val savePasswordInVault: String get() = tr("savePasswordInVault", fallback.savePasswordInVault)
    override val unlockVaultToPickKey: String get() = tr("unlockVaultToPickKey", fallback.unlockVaultToPickKey)
    override val openVaultBtn: String get() = tr("openVaultBtn", fallback.openVaultBtn)
    override val noMatchingKeys: String get() = tr("noMatchingKeys", fallback.noMatchingKeys)
    override val recipientOnlyWarning: String get() = tr("recipientOnlyWarning", fallback.recipientOnlyWarning)
    override val hybrLevelStore: String get() = tr("hybrLevelStore", fallback.hybrLevelStore)
    override val hybrLevelFast: String get() = tr("hybrLevelFast", fallback.hybrLevelFast)
    override val hybrLevelBalanced: String get() = tr("hybrLevelBalanced", fallback.hybrLevelBalanced)
    override val hybrLevelOptimal: String get() = tr("hybrLevelOptimal", fallback.hybrLevelOptimal)
    override val hybrLevelHigh: String get() = tr("hybrLevelHigh", fallback.hybrLevelHigh)
    override val hybrLevelUltra: String get() = tr("hybrLevelUltra", fallback.hybrLevelUltra)
    override val vaultScreenTitle: String get() = tr("vaultScreenTitle", fallback.vaultScreenTitle)
    override val vaultTabKeys: (Int) -> String = { a0 -> fmt("vaultTabKeys", a0) }
    override val vaultTabBindings: (Int) -> String = { a0 -> fmt("vaultTabBindings", a0) }
    override val vaultTabPasswords: (Int) -> String = { a0 -> fmt("vaultTabPasswords", a0) }
    override val newKeypairFab: String get() = tr("newKeypairFab", fallback.newKeypairFab)
    override val unlockVaultTitle: String get() = tr("unlockVaultTitle", fallback.unlockVaultTitle)
    override val createVaultTitle: String get() = tr("createVaultTitle", fallback.createVaultTitle)
    override val vaultSecurityDesc: String get() = tr("vaultSecurityDesc", fallback.vaultSecurityDesc)
    override val masterPasswordLabel: String get() = tr("masterPasswordLabel", fallback.masterPasswordLabel)
    override val repeatMasterPasswordLabel: String get() = tr("repeatMasterPasswordLabel", fallback.repeatMasterPasswordLabel)
    override val unlockVaultBtn: String get() = tr("unlockVaultBtn", fallback.unlockVaultBtn)
    override val createVaultBtn: String get() = tr("createVaultBtn", fallback.createVaultBtn)
    override val createKeypairDialogTitle: String get() = tr("createKeypairDialogTitle", fallback.createKeypairDialogTitle)
    override val keyLabelHint: String get() = tr("keyLabelHint", fallback.keyLabelHint)
    override val notesOptionalLabel: String get() = tr("notesOptionalLabel", fallback.notesOptionalLabel)
    override val setDefaultCheckbox: String get() = tr("setDefaultCheckbox", fallback.setDefaultCheckbox)
    override val generateBtn: String get() = tr("generateBtn", fallback.generateBtn)
    override val importPubKeyTitle: String get() = tr("importPubKeyTitle", fallback.importPubKeyTitle)
    override val recipientNameLabel: String get() = tr("recipientNameLabel", fallback.recipientNameLabel)
    override val pubKeyBase64Label: String get() = tr("pubKeyBase64Label", fallback.pubKeyBase64Label)
    override val notesLabel: String get() = tr("notesLabel", fallback.notesLabel)
    override val importBtn: String get() = tr("importBtn", fallback.importBtn)
    override val changeMasterPwTitle: String get() = tr("changeMasterPwTitle", fallback.changeMasterPwTitle)
    override val newMasterPwLabel: String get() = tr("newMasterPwLabel", fallback.newMasterPwLabel)
    override val repeatNewMasterPwLabel: String get() = tr("repeatNewMasterPwLabel", fallback.repeatNewMasterPwLabel)
    override val changeMasterPwDesc: String get() = tr("changeMasterPwDesc", fallback.changeMasterPwDesc)
    override val importFileDesc: String get() = tr("importFileDesc", fallback.importFileDesc)
    override val importPubDesc: String get() = tr("importPubDesc", fallback.importPubDesc)
    override val lockVaultDesc: String get() = tr("lockVaultDesc", fallback.lockVaultDesc)
    override val noKeysTitle: String get() = tr("noKeysTitle", fallback.noKeysTitle)
    override val noKeysSubtitle: String get() = tr("noKeysSubtitle", fallback.noKeysSubtitle)
    override val createKeyBtn: String get() = tr("createKeyBtn", fallback.createKeyBtn)
    override val defaultBadge: String get() = tr("defaultBadge", fallback.defaultBadge)
    override val keyRolePair: String get() = tr("keyRolePair", fallback.keyRolePair)
    override val keyRolePubOnly: String get() = tr("keyRolePubOnly", fallback.keyRolePubOnly)
    override val archivesBoundBadge: (Int) -> String = { a0 -> fmt("archivesBoundBadge", a0) }
    override val makeDefaultBtn: String get() = tr("makeDefaultBtn", fallback.makeDefaultBtn)
    override val exportPubBtn: String get() = tr("exportPubBtn", fallback.exportPubBtn)
    override val backupKeyBtn: String get() = tr("backupKeyBtn", fallback.backupKeyBtn)
    override val noBindingsTitle: String get() = tr("noBindingsTitle", fallback.noBindingsTitle)
    override val noBindingsSubtitle: String get() = tr("noBindingsSubtitle", fallback.noBindingsSubtitle)
    override val keyPrefix: (String) -> String = { a0 -> fmt("keyPrefix", a0) }
    override val noPasswordsTitle: String get() = tr("noPasswordsTitle", fallback.noPasswordsTitle)
    override val noPasswordsSubtitle: String get() = tr("noPasswordsSubtitle", fallback.noPasswordsSubtitle)
    override val clearAllBtn: String get() = tr("clearAllBtn", fallback.clearAllBtn)
    override val settingsTitle: String get() = tr("settingsTitle", fallback.settingsTitle)
    override val engineInitStatus: String get() = tr("engineInitStatus", fallback.engineInitStatus)
    override val appearanceSectionTitle: String get() = tr("appearanceSectionTitle", fallback.appearanceSectionTitle)
    override val darkThemeTitle: String get() = tr("darkThemeTitle", fallback.darkThemeTitle)
    override val darkThemeSubtitle: String get() = tr("darkThemeSubtitle", fallback.darkThemeSubtitle)
    override val languageTitle: String get() = tr("languageTitle", fallback.languageTitle)
    override val langSystem: String get() = tr("langSystem", fallback.langSystem)
    override val langRussian: String get() = tr("langRussian", fallback.langRussian)
    override val langEnglish: String get() = tr("langEnglish", fallback.langEnglish)
    override val defaultFormatTitle: String get() = tr("defaultFormatTitle", fallback.defaultFormatTitle)
    override val defaultLevelTitle: (String) -> String = { a0 -> fmt("defaultLevelTitle", a0) }
    override val codecLabTitle: String get() = tr("codecLabTitle", fallback.codecLabTitle)
    override val codecLabDesc: String get() = tr("codecLabDesc", fallback.codecLabDesc)
    override val deviceFilePathLabel: String get() = tr("deviceFilePathLabel", fallback.deviceFilePathLabel)
    override val deviceFilePathHint: String get() = tr("deviceFilePathHint", fallback.deviceFilePathHint)
    override val hybrProfileLabel: (Int) -> String = { a0 -> fmt("hybrProfileLabel", a0) }
    override val runBenchmarkBtn: String get() = tr("runBenchmarkBtn", fallback.runBenchmarkBtn)
    override val sampleToCompressedLabel: String get() = tr("sampleToCompressedLabel", fallback.sampleToCompressedLabel)
    override val encodeLabel: (Int) -> String = { a0 -> fmt("encodeLabel", a0) }
    override val decodeLabel: String get() = tr("decodeLabel", fallback.decodeLabel)
    override val fastCdcChunksLabel: String get() = tr("fastCdcChunksLabel", fallback.fastCdcChunksLabel)
    override val fastCdcChunksValue: (Int, Int, Double) -> String = { a0, a1, a2 -> fmt("fastCdcChunksValue", a0, a1, a2) }
    override val engineSpecTitle: String get() = tr("engineSpecTitle", fallback.engineSpecTitle)
    override val streamCodecsLabel: String get() = tr("streamCodecsLabel", fallback.streamCodecsLabel)
    override val hybrTransformsLabel: String get() = tr("hybrTransformsLabel", fallback.hybrTransformsLabel)
    override val fastCdcWindowLabel: String get() = tr("fastCdcWindowLabel", fallback.fastCdcWindowLabel)
    override val rsFecLabel: String get() = tr("rsFecLabel", fallback.rsFecLabel)
    override val rsFecValue: (Int) -> String = { a0 -> fmt("rsFecValue", a0) }
    override val cryptoLabel: String get() = tr("cryptoLabel", fallback.cryptoLabel)
    override val readFormatsLabel: String get() = tr("readFormatsLabel", fallback.readFormatsLabel)
    override val writeFormatsLabel: String get() = tr("writeFormatsLabel", fallback.writeFormatsLabel)
    override val deleteConfirmTitle: String get() = tr("deleteConfirmTitle", fallback.deleteConfirmTitle)
    override val deleteConfirmMessage: (Int) -> String = { a0 -> fmt("deleteConfirmMessage", a0) }
    override val archiveKemProtectedTitle: String get() = tr("archiveKemProtectedTitle", fallback.archiveKemProtectedTitle)
    override val enterArchivePasswordTitle: String get() = tr("enterArchivePasswordTitle", fallback.enterArchivePasswordTitle)
    override val kemVaultLockedMessage: String get() = tr("kemVaultLockedMessage", fallback.kemVaultLockedMessage)
    override val goToVaultBtn: String get() = tr("goToVaultBtn", fallback.goToVaultBtn)
    override val noPrivateKeysInVault: String get() = tr("noPrivateKeysInVault", fallback.noPrivateKeysInVault)
    override val selectPrivateKeyHint: String get() = tr("selectPrivateKeyHint", fallback.selectPrivateKeyHint)
    override val formatModeLine: (String, String) -> String = { a0, a1 -> fmt("formatModeLine", a0, a1) }
    override val passwordLabel: String get() = tr("passwordLabel", fallback.passwordLabel)
    override val openWithKeyBtn: String get() = tr("openWithKeyBtn", fallback.openWithKeyBtn)
    override val detailPath: String get() = tr("detailPath", fallback.detailPath)
    override val detailSize: String get() = tr("detailSize", fallback.detailSize)
    override val detailModified: String get() = tr("detailModified", fallback.detailModified)
    override val detailCategory: String get() = tr("detailCategory", fallback.detailCategory)
    override val blake3ChecksumLabel: String get() = tr("blake3ChecksumLabel", fallback.blake3ChecksumLabel)
    override val pubKeyExportTitle: String get() = tr("pubKeyExportTitle", fallback.pubKeyExportTitle)
    override val savedToLine: (String) -> String = { a0 -> fmt("savedToLine", a0) }
    override val pubKeyShareHint: String get() = tr("pubKeyShareHint", fallback.pubKeyShareHint)
    override val copiedBtn: String get() = tr("copiedBtn", fallback.copiedBtn)
    override val copyBase64Btn: String get() = tr("copyBase64Btn", fallback.copyBase64Btn)
    override val nativeCoreErrorTitle: String get() = tr("nativeCoreErrorTitle", fallback.nativeCoreErrorTitle)
    override val nativeCoreErrorHint: String get() = tr("nativeCoreErrorHint", fallback.nativeCoreErrorHint)
    override val retryLoadBtn: String get() = tr("retryLoadBtn", fallback.retryLoadBtn)
    override val storagePermissionTitle: String get() = tr("storagePermissionTitle", fallback.storagePermissionTitle)
    override val storagePermissionDesc: String get() = tr("storagePermissionDesc", fallback.storagePermissionDesc)
    override val grantAccessBtn: String get() = tr("grantAccessBtn", fallback.grantAccessBtn)
    override val openWithChooser: String get() = tr("openWithChooser", fallback.openWithChooser)
    override val noAppToOpenToast: String get() = tr("noAppToOpenToast", fallback.noAppToOpenToast)
    override val shareFileChooser: String get() = tr("shareFileChooser", fallback.shareFileChooser)
    override val shareFailedToast: String get() = tr("shareFailedToast", fallback.shareFailedToast)
    override val preparingStage: String get() = tr("preparingStage", fallback.preparingStage)
    override val cancellingStage: String get() = tr("cancellingStage", fallback.cancellingStage)
    override val filesProgressLine: (Long, String) -> String = { a0, a1 -> fmt("filesProgressLine", a0, a1) }
    override val opCopyFiles: String get() = tr("opCopyFiles", fallback.opCopyFiles)
    override val opMoveFiles: String get() = tr("opMoveFiles", fallback.opMoveFiles)
    override val opCreateArchive: (String) -> String = { a0 -> fmt("opCreateArchive", a0) }
    override val opExtractArchive: String get() = tr("opExtractArchive", fallback.opExtractArchive)
    override val opVerifyBlake3: String get() = tr("opVerifyBlake3", fallback.opVerifyBlake3)
    override val opUpdateAura: String get() = tr("opUpdateAura", fallback.opUpdateAura)
    override val opGcAura: String get() = tr("opGcAura", fallback.opGcAura)
    override val opJoinVolumes: String get() = tr("opJoinVolumes", fallback.opJoinVolumes)
    override val readOnlyMode: String get() = tr("readOnlyMode", fallback.readOnlyMode)
    override val editingMode: String get() = tr("editingMode", fallback.editingMode)
    override val truncated4Mb: String get() = tr("truncated4Mb", fallback.truncated4Mb)
    override val findInTextHint: String get() = tr("findInTextHint", fallback.findInTextHint)
    override val matchesCount: (Int) -> String = { a0 -> fmt("matchesCount", a0) }
    override val lineCharStats: (Int, Int) -> String = { a0, a1 -> fmt("lineCharStats", a0, a1) }
    override val unsavedChangesTitle: String get() = tr("unsavedChangesTitle", fallback.unsavedChangesTitle)
    override val unsavedChangesMsg: (String) -> String = { a0 -> fmt("unsavedChangesMsg", a0) }
    override val dontSaveBtn: String get() = tr("dontSaveBtn", fallback.dontSaveBtn)
    override val readFileError: String get() = tr("readFileError", fallback.readFileError)
    override val savedToast: (String) -> String = { a0 -> fmt("savedToast", a0) }
    override val saveErrorToast: (String) -> String = { a0 -> fmt("saveErrorToast", a0) }
    override val imageDecodeError: String get() = tr("imageDecodeError", fallback.imageDecodeError)
    override val rotateDesc: String get() = tr("rotateDesc", fallback.rotateDesc)
    override val audioPlayerTitle: String get() = tr("audioPlayerTitle", fallback.audioPlayerTitle)
    override val trackOfTotal: (Int, Int) -> String = { a0, a1 -> fmt("trackOfTotal", a0, a1) }
    override val audioUnsupportedError: String get() = tr("audioUnsupportedError", fallback.audioUnsupportedError)
    override val audioPlayError: String get() = tr("audioPlayError", fallback.audioPlayError)
    override val videoUnsupportedError: String get() = tr("videoUnsupportedError", fallback.videoUnsupportedError)
    override val openExternalPlayerBtn: String get() = tr("openExternalPlayerBtn", fallback.openExternalPlayerBtn)
    override val errEngineInit: String get() = tr("errEngineInit", fallback.errEngineInit)
    override val errSearch: String get() = tr("errSearch", fallback.errSearch)
    override val errOpenDir: String get() = tr("errOpenDir", fallback.errOpenDir)
    override val toastCopiedSwipe: (Int) -> String = { a0 -> fmt("toastCopiedSwipe", a0) }
    override val toastCutSwipe: (Int) -> String = { a0 -> fmt("toastCutSwipe", a0) }
    override val toastCopiedFromArchive: (String, Int) -> String = { a0, a1 -> fmt("toastCopiedFromArchive", a0, a1) }
    override val toastPasteTargetHint: String get() = tr("toastPasteTargetHint", fallback.toastPasteTargetHint)
    override val toastProcessedFiles: (Int, Int) -> String = { ok, errs ->
        if (errs > 0) fmt("toastProcessedFilesWithErrors", ok, errs) else fmt("toastProcessedFiles", ok)
    }
    override val errTransfer: String get() = tr("errTransfer", fallback.errTransfer)
    override val toastExtractedCount: (Int, String, Long) -> String = { a0, a1, a2 -> fmt("toastExtractedCount", a0, a1, a2) }
    override val errExtractClipboard: String get() = tr("errExtractClipboard", fallback.errExtractClipboard)
    override val toastFolderCreated: (String) -> String = { a0 -> fmt("toastFolderCreated", a0) }
    override val errCreateFolder: String get() = tr("errCreateFolder", fallback.errCreateFolder)
    override val errFileExists: (String) -> String = { a0 -> fmt("errFileExists", a0) }
    override val errCreateFile: String get() = tr("errCreateFile", fallback.errCreateFile)
    override val toastRenamed: (String) -> String = { a0 -> fmt("toastRenamed", a0) }
    override val errRename: String get() = tr("errRename", fallback.errRename)
    override val toastDeleted: (Int, Int) -> String = { ok, errs ->
        if (errs > 0) fmt("toastDeletedWithErrors", ok, errs) else fmt("toastDeleted", ok)
    }
    override val errDelete: String get() = tr("errDelete", fallback.errDelete)
    override val errReadDetails: String get() = tr("errReadDetails", fallback.errReadDetails)
    override val errOpenArchive: String get() = tr("errOpenArchive", fallback.errOpenArchive)
    override val errWrongAuth: String get() = tr("errWrongAuth", fallback.errWrongAuth)
    override val errReadArchive: String get() = tr("errReadArchive", fallback.errReadArchive)
    override val errCheckArchive: String get() = tr("errCheckArchive", fallback.errCheckArchive)
    override val toastQuickExtracted: (String, Long) -> String = { a0, a1 -> fmt("toastQuickExtracted", a0, a1) }
    override val errExtract: String get() = tr("errExtract", fallback.errExtract)
    override val errPreviewNotFound: String get() = tr("errPreviewNotFound", fallback.errPreviewNotFound)
    override val errOpenFromArchive: String get() = tr("errOpenFromArchive", fallback.errOpenFromArchive)
    override val errIntegrityPrefix: (String) -> String = { a0 -> fmt("errIntegrityPrefix", a0) }
    override val toastTombstonesMarked: (Int) -> String = { a0 -> fmt("toastTombstonesMarked", a0) }
    override val errDeleteFromAura: String get() = tr("errDeleteFromAura", fallback.errDeleteFromAura)
    override val toastAddedToAura: (Int) -> String = { a0 -> fmt("toastAddedToAura", a0) }
    override val errAddToAura: String get() = tr("errAddToAura", fallback.errAddToAura)
    override val toastEntryRenamed: String get() = tr("toastEntryRenamed", fallback.toastEntryRenamed)
    override val errRenameEntry: String get() = tr("errRenameEntry", fallback.errRenameEntry)
    override val toastGcDone: (String) -> String = { a0 -> fmt("toastGcDone", a0) }
    override val errGc: String get() = tr("errGc", fallback.errGc)
    override val toastVolumesJoined: (String) -> String = { a0 -> fmt("toastVolumesJoined", a0) }
    override val errJoinVolumes: String get() = tr("errJoinVolumes", fallback.errJoinVolumes)
    override val toastArchiveCreated: (String, Int, Long) -> String = { name, vols, ms ->
        if (vols > 1) fmt("toastArchiveCreatedVolumes", name, vols, ms) else fmt("toastArchiveCreated", name, ms)
    }
    override val errCreateArchive: String get() = tr("errCreateArchive", fallback.errCreateArchive)
    override val toastVaultCreated: String get() = tr("toastVaultCreated", fallback.toastVaultCreated)
    override val errCreateVault: String get() = tr("errCreateVault", fallback.errCreateVault)
    override val toastVaultUnlocked: String get() = tr("toastVaultUnlocked", fallback.toastVaultUnlocked)
    override val errWrongMasterPw: String get() = tr("errWrongMasterPw", fallback.errWrongMasterPw)
    override val toastVaultLocked: String get() = tr("toastVaultLocked", fallback.toastVaultLocked)
    override val toastMasterPwUpdated: String get() = tr("toastMasterPwUpdated", fallback.toastMasterPwUpdated)
    override val errChangeMasterPw: String get() = tr("errChangeMasterPw", fallback.errChangeMasterPw)
    override val toastKeypairSaved: (String) -> String = { a0 -> fmt("toastKeypairSaved", a0) }
    override val errExportKey: String get() = tr("errExportKey", fallback.errExportKey)
    override val toastKeypairCreated: (String) -> String = { a0 -> fmt("toastKeypairCreated", a0) }
    override val errGenerateKey: String get() = tr("errGenerateKey", fallback.errGenerateKey)
    override val toastPubKeyImported: (String) -> String = { a0 -> fmt("toastPubKeyImported", a0) }
    override val errImportKey: String get() = tr("errImportKey", fallback.errImportKey)
    override val toastKeyImported: (String) -> String = { a0 -> fmt("toastKeyImported", a0) }
    override val errImportKeyFile: String get() = tr("errImportKeyFile", fallback.errImportKeyFile)
    override val toastDefaultKeyUpdated: String get() = tr("toastDefaultKeyUpdated", fallback.toastDefaultKeyUpdated)
    override val toastPubKeySaved: (String) -> String = { a0 -> fmt("toastPubKeySaved", a0) }
    override val errExportPubKey: String get() = tr("errExportPubKey", fallback.errExportPubKey)
    override val toastKeyRemoved: (Int) -> String = { a0 -> fmt("toastKeyRemoved", a0) }
    override val errRemoveKey: String get() = tr("errRemoveKey", fallback.errRemoveKey)
    override val toastPasswordRemoved: String get() = tr("toastPasswordRemoved", fallback.toastPasswordRemoved)
    override val toastPasswordsCleared: (Int) -> String = { a0 -> fmt("toastPasswordsCleared", a0) }
    override val toastHybrDone: (Double) -> String = { a0 -> fmt("toastHybrDone", a0) }
    override val errHybrProbe: String get() = tr("errHybrProbe", fallback.errHybrProbe)
    override val importedKeyDefaultLabel: String get() = tr("importedKeyDefaultLabel", fallback.importedKeyDefaultLabel)
    override val keyDefaultLabel: String get() = tr("keyDefaultLabel", fallback.keyDefaultLabel)
}

object AuraI18n {
    private val json = Json { ignoreUnknownKeys = true }
    private val mapSerializer = MapSerializer(String.serializer(), String.serializer())
    private val cache = ConcurrentHashMap<String, AuraStrings>()

    @Volatile
    private var appContext: Context? = null

    fun init(context: Context) {
        appContext = context.applicationContext
    }

    fun effectiveLanguage(language: AppLanguage): AppLanguage {
        if (language != AppLanguage.System) return language
        val sys = Locale.getDefault().language.lowercase(Locale.US)
        return when (sys) {
            "ru", "be", "kk" -> AppLanguage.Russian
            "uk" -> AppLanguage.Ukrainian
            "de" -> AppLanguage.German
            "fr" -> AppLanguage.French
            "es" -> AppLanguage.Spanish
            "it" -> AppLanguage.Italian
            "pt" -> AppLanguage.Portuguese
            "pl" -> AppLanguage.Polish
            "nl" -> AppLanguage.Dutch
            "tr" -> AppLanguage.Turkish
            "ar" -> AppLanguage.Arabic
            "hi" -> AppLanguage.Hindi
            "zh" -> AppLanguage.Chinese
            "ja" -> AppLanguage.Japanese
            "ko" -> AppLanguage.Korean
            "vi" -> AppLanguage.Vietnamese
            "id", "in" -> AppLanguage.Indonesian
            else -> AppLanguage.English
        }
    }

    fun isRtl(language: AppLanguage): Boolean = effectiveLanguage(language).isRtl

    fun loadFromJson(jsonText: String): AuraStrings {
        val map = json.decodeFromString(mapSerializer, jsonText)
        return LocalizedAuraStrings(map, EnglishStrings)
    }

    fun resolve(language: AppLanguage): AuraStrings {
        val effective = effectiveLanguage(language)
        if (effective == AppLanguage.English) return EnglishStrings
        return cache.getOrPut(effective.code) {
            val ctx = appContext
            if (ctx != null) {
                runCatching {
                    ctx.assets.open("i18n/${effective.code}.json").bufferedReader(Charsets.UTF_8).use {
                        loadFromJson(it.readText())
                    }
                }.getOrDefault(EnglishStrings)
            } else {
                EnglishStrings
            }
        }
    }

    fun resolveCode(code: String?): AuraStrings = resolve(AppLanguage.fromCode(code))
}

val LocalAuraStrings = staticCompositionLocalOf<AuraStrings> { EnglishStrings }
